//! Native in-client Steam CEF integration (100% Rust).
//!
//! Embeds `maclua.js` and `maclua.css` directly into the binary via `include_str!`,
//! injects them into Steam Store tabs over CDP, drains `window.__MacLuaRPC` calls,
//! synchronizes managed games + the "Lua" collection safely in `SharedJSContext`,
//! and provides anti-loop stale-license remediation with running-game guards.

use std::collections::HashSet;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::engine::{
    agent, appinfo, catalog, ensure, install, license, notproton, queue, sources, updates,
};
use crate::server::auth::get_or_create_token;
use crate::server::cdp::{self, CdpSession};
use crate::storage::db::Database;
use crate::util::atomic::{atomic_write, ensure_private_dir};
use crate::util::paths::{safe_join_relative, MacLuaPaths};

pub const MACLUA_JS: &str = include_str!("../../../assets/steamui/maclua.js");
pub const MACLUA_CSS: &str = include_str!("../../../assets/steamui/maclua.css");

const STALE_RESTART_COOLDOWN_SECS: u64 = 600;
const MAX_STALE_RESTARTS: u32 = 2;
const NOTIFY_COOLDOWN_SECS: u64 = 1800;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ManagedGameSummary {
    pub appid: u32,
    pub name: String,
    pub installed: bool,
    pub cover: String,
}

#[derive(Debug, Default)]
pub struct StaleLicenseState {
    pub last_restart: Option<Instant>,
    pub consecutive_restarts: u32,
    pub last_notify: Option<Instant>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct HookManifest {
    enabled: bool,
    #[serde(default)]
    created_markers: Vec<String>,
    #[serde(default)]
    existed_markers: Vec<String>,
    bridge_agent: Option<String>,
}

/// Enables Steam CEF debugging markers, installs the native Rust `dev.maclua.bridge` LaunchAgent,
/// and records `hook_manifest.json` for 100% clean reversibility.
pub fn enable_hook(paths: &MacLuaPaths) -> Value {
    let _ = ensure_private_dir(paths.maclua_support_dir());
    let mut created_markers = Vec::new();
    let mut existed_markers = Vec::new();

    for marker in paths.cef_marker_candidates() {
        let Some(parent) = marker.parent() else {
            continue;
        };
        if !parent.is_dir() {
            continue;
        }
        if marker.exists() {
            existed_markers.push(marker.to_string_lossy().into_owned());
        } else if fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&marker)
            .is_ok()
        {
            created_markers.push(marker.to_string_lossy().into_owned());
        }
    }

    let agent_res = agent::install_bridge_agent(paths);
    let bridge_agent = agent_res
        .as_ref()
        .ok()
        .map(|p| p.to_string_lossy().into_owned());

    let manifest = HookManifest {
        enabled: true,
        created_markers: created_markers.clone(),
        existed_markers: existed_markers.clone(),
        bridge_agent: bridge_agent.clone(),
    };
    if let Ok(bytes) = serde_json::to_vec_pretty(&manifest) {
        let _ = atomic_write(paths.hook_manifest_path(), &bytes, Some(0o600));
    }

    json!({
        "ok": true,
        "created": created_markers,
        "existed": existed_markers,
        "agent": {
            "ok": agent_res.is_ok(),
            "path": bridge_agent,
        }
    })
}

/// Removes Steam CEF markers created by MacLua and unloads/deletes `dev.maclua.bridge.plist`.
pub fn disable_hook(paths: &MacLuaPaths) -> Value {
    let mut manifest: HookManifest = fs::read_to_string(paths.hook_manifest_path())
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();

    let mut removed = Vec::new();
    for m in &manifest.created_markers {
        let p = PathBuf::from(m);
        if p.exists() && fs::remove_file(&p).is_ok() {
            removed.push(m.clone());
        }
    }

    let agent_removed = agent::remove_bridge_agent(paths);
    manifest.enabled = false;
    manifest.bridge_agent = None;
    if let Ok(bytes) = serde_json::to_vec_pretty(&manifest) {
        let _ = atomic_write(paths.hook_manifest_path(), &bytes, Some(0o600));
    }

    json!({
        "ok": true,
        "removed": removed,
        "agent_removed": agent_removed,
    })
}

/// Checks CEF marker presence, CDP availability, open tabs, and LaunchAgent status.
pub async fn get_status(client: &reqwest::Client, paths: &MacLuaPaths) -> Value {
    let marker = paths.steam_root().join(".cef-enable-remote-debugging");
    let marker_present = marker.exists();
    let mut cdp_available = false;
    let mut tabs_out = Vec::new();

    if cdp::is_cdp_available(Duration::from_millis(200)).await {
        if let Ok(tabs) = cdp::fetch_tabs(client).await {
            cdp_available = true;
            for t in tabs {
                if t.ws_url.is_some() {
                    tabs_out.push(json!({
                        "title": t.title,
                        "url": t.url,
                        "id": t.id,
                    }));
                }
            }
        }
    }

    json!({
        "marker_present": marker_present,
        "cdp_available": cdp_available,
        "tabs_count": tabs_out.len(),
        "tabs": tabs_out,
        "agent_installed": agent::is_bridge_agent_installed(paths),
    })
}

/// Displays a native macOS notification with safe AppleScript escaping.
pub fn notify_macos(title: &str, message: &str) -> bool {
    #[cfg(target_os = "macos")]
    {
        let clean_title = title.replace(['\\', '"', '\n', '\r'], " ");
        let clean_msg = message.replace(['\\', '"', '\n', '\r'], " ");
        let script = format!("display notification \"{clean_msg}\" with title \"{clean_title}\"");
        std::process::Command::new("/usr/bin/osascript")
            .args(["-e", &script])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (title, message);
        false
    }
}

fn is_steam_running() -> bool {
    #[cfg(target_os = "macos")]
    {
        let checks: &[&[&str]] = &[
            &["-f", "Steam.AppBundle"],
            &["-x", "Steam"],
            &["steam_osx"],
        ];
        checks.iter().any(|args| {
            std::process::Command::new("/usr/bin/pgrep")
                .args(*args)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .map(|s| s.success())
                .unwrap_or(false)
        })
    }
    #[cfg(not(target_os = "macos"))]
    {
        false
    }
}

/// Cleanly quits Steam, reconciles licenses while Steam is stopped (preventing Steam exit overwrite),
/// and relaunches Steam with `-cef-enable-debugging`.
pub async fn restart_steam(paths: &MacLuaPaths, auto_update_apps: bool) -> Value {
    let _ = enable_hook(paths);

    #[cfg(target_os = "macos")]
    {
        let _ = tokio::process::Command::new("/usr/bin/osascript")
            .args(["-e", r#"tell application "Steam" to quit"#])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .await;

        let mut stopped = false;
        for _ in 0..35 {
            if !is_steam_running() {
                stopped = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }

        if !stopped {
            let _ = tokio::process::Command::new("/usr/bin/killall")
                .arg("Steam")
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .await;
            let _ = tokio::process::Command::new("/usr/bin/killall")
                .arg("steam_osx")
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .await;
            for _ in 0..15 {
                if !is_steam_running() {
                    stopped = true;
                    break;
                }
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        }

        if !stopped {
            let _ = tokio::process::Command::new("/usr/bin/killall")
                .args(["-9", "Steam"])
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .await;
            let _ = tokio::process::Command::new("/usr/bin/killall")
                .args(["-9", "steam_osx"])
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .await;
            tokio::time::sleep(Duration::from_millis(500)).await;
        }

        // Reconcile licenses while Steam is fully closed
        let paths_clone = paths.clone();
        let _ = tokio::task::spawn_blocking(move || ensure::ensure(&paths_clone, auto_update_apps))
            .await;

        tokio::time::sleep(Duration::from_millis(500)).await;
        let _ = tokio::process::Command::new("/usr/bin/open")
            .args(["-a", "Steam", "--args", "-cef-enable-debugging"])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn();
    }

    #[cfg(not(target_os = "macos"))]
    {
        let _ = auto_update_apps;
    }

    json!({ "ok": true, "success": true, "restarted": true })
}

/// Detects managed games that currently have a running process on macOS
/// (prevents restarting Steam or overwriting files while gaming).
pub fn running_managed_appids(paths: &MacLuaPaths) -> HashSet<u32> {
    let mut running = HashSet::new();
    #[cfg(target_os = "macos")]
    {
        let steamapps_dir = paths.steamapps_dir();
        let stplug = paths.stplug_in_dir();
        let Ok(entries) = fs::read_dir(&steamapps_dir) else {
            return running;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(fn_str) = name.to_str() else {
                continue;
            };
            let Some(aid) = fn_str
                .strip_prefix("appmanifest_")
                .and_then(|s| s.strip_suffix(".acf"))
                .and_then(|s| s.parse::<u32>().ok())
            else {
                continue;
            };
            if !stplug.join(format!("{aid}.lua")).is_file() {
                continue;
            }
            let Ok(txt) = fs::read_to_string(entry.path()) else {
                continue;
            };
            let Ok(kv) = crate::engine::keyvalues::KeyValues::parse(&txt) else {
                continue;
            };
            let Some(inst) = kv
                .root
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case("AppState"))
                .and_then(|(_, root)| root.get_str("installdir"))
            else {
                continue;
            };
            if safe_join_relative(&steamapps_dir.join("common"), inst).is_err() {
                continue;
            }
            let target = format!("steamapps/common/{inst}");
            // Use regex-escaped pattern via `pgrep -f` (or check exit code conservatively)
            let escaped = regex::escape(&target);
            if let Ok(status) = std::process::Command::new("/usr/bin/pgrep")
                .args(["-f", &escaped])
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
            {
                if status.success() || !matches!(status.code(), Some(0 | 1)) {
                    running.insert(aid);
                }
            }
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = paths;
    }
    running
}

/// Returns managed base games immediately using local `appinfo.vdf` + SQLite cache (zero network I/O).
pub fn get_managed_games(db: &Mutex<Database>, paths: &MacLuaPaths) -> Vec<ManagedGameSummary> {
    let roots = ensure::root_games(paths);
    let steamapps = paths.steamapps_dir();
    roots
        .into_iter()
        .map(|aid| {
            let name = catalog::resolve_name_local(aid, Some(paths), Some(db))
                .unwrap_or_else(|| format!("Game {aid}"));
            let installed = install::is_game_installed(&steamapps, aid);
            ManagedGameSummary {
                appid: aid,
                name,
                installed,
                cover: catalog::cover_url(aid),
            }
        })
        .collect()
}

/// Queries running Steam client (`SharedJSContext`) for app ownership.
pub async fn client_app_licensed(client: &reqwest::Client, appid: u32) -> Option<bool> {
    let tabs = cdp::fetch_tabs(client).await.ok()?;
    let ws_url = tabs
        .into_iter()
        .find(|t| t.title == "SharedJSContext")
        .and_then(|t| t.ws_url)?;
    let mut sess = CdpSession::connect(&ws_url, Duration::from_secs(2))
        .await
        .ok()?;
    let expr = format!(
        "(async () => {{ if (!window.appStore || window.appStore.m_bIsInitialized !== true) return 'none'; return String(await SteamClient.Apps.GetIsSubscribedApp({appid})); }})()"
    );
    let res = sess.evaluate(&expr).await.ok().flatten();
    sess.close().await;
    match res.as_deref() {
        Some("true") => Some(true),
        Some("false") => Some(false),
        _ => None,
    }
}

/// Synchronizes managed games and the `"Lua"` Steam collection in `SharedJSContext` safely
/// using Steam's public MobX observables and collection methods.
pub async fn sync_library_in_steam(
    client: &reqwest::Client,
    db: &Mutex<Database>,
    paths: &MacLuaPaths,
) -> Value {
    let auto_up = db
        .lock()
        .get_setting_bool("auto_update_apps", true)
        .unwrap_or(true);
    let paths_clone = paths.clone();
    let _ = tokio::task::spawn_blocking(move || {
        install::reconcile_installed_appmanifests(&paths_clone, auto_up);
    })
    .await;

    let managed = get_managed_games(db, paths);
    if managed.is_empty() {
        return json!({"ok": true, "count": 0});
    }

    let all_managed: Vec<u32> = managed.iter().map(|g| g.appid).collect();
    let installed_aids: Vec<u32> = managed
        .iter()
        .filter(|g| g.installed)
        .map(|g| g.appid)
        .collect();
    let uninstalled_aids: Vec<u32> = managed
        .iter()
        .filter(|g| !g.installed)
        .map(|g| g.appid)
        .collect();

    let Ok(tabs) = cdp::fetch_tabs(client).await else {
        return json!({"ok": false, "error": "CDP unavailable"});
    };
    let Some(ws_url) = tabs
        .into_iter()
        .find(|t| t.title == "SharedJSContext")
        .and_then(|t| t.ws_url)
    else {
        return json!({"ok": false, "error": "SharedJSContext not available"});
    };

    let Ok(mut sess) = CdpSession::connect(&ws_url, Duration::from_secs(3)).await else {
        return json!({"ok": false, "error": "CDP connect failed"});
    };

    let aids_json = serde_json::to_string(&all_managed).unwrap_or_else(|_| "[]".into());
    let installed_json = serde_json::to_string(&installed_aids).unwrap_or_else(|_| "[]".into());
    let uninstalled_json = serde_json::to_string(&uninstalled_aids).unwrap_or_else(|_| "[]".into());

    let script = format!(
        r#"(() => {{
            const appStore = window.appStore;
            if (!appStore) return JSON.stringify({{ ok: false, error: "Stores not ready" }});
            if (appStore.m_bIsInitialized !== true || !appStore.m_mapApps) {{
                return JSON.stringify({{ ok: false, error: "appStore not yet initialized" }});
            }}
            const csRaw = window.collectionStore ? window.collectionStore.m_mapCollectionsFromStorage : null;
            const collectionsReady = !!(csRaw && typeof csRaw.values === 'function' && csRaw.size > 0);
            const allManaged = {aids_json};
            const installedSet = new Set({installed_json});
            const uninstalled = new Set({uninstalled_json});
            window.__macluaManagedSet = new Set(allManaged);

            try {{
                const sampleApp = appStore.m_mapApps.values().next().value;
                const appProto = sampleApp ? Object.getPrototypeOf(sampleApp) : null;
                if (appProto && typeof appProto.InitFromProto === 'function' && !appProto.InitFromProto.__macluaWrapped) {{
                    const origInitFromProto = appProto.InitFromProto;
                    const wrappedInit = function(proto) {{
                        const res = origInitFromProto.apply(this, arguments);
                        try {{
                            if (window.__macluaManagedSet && window.__macluaManagedSet.has(this.appid)) {{
                                this.visible_in_game_list = true;
                                this.subscribed_to = true;
                                this.is_subscribed = true;
                            }}
                        }} catch (e) {{}}
                        return res;
                    }};
                    wrappedInit.__macluaWrapped = true;
                    appProto.InitFromProto = wrappedInit;
                }}
            }} catch (e) {{}}

            let modifiedCount = 0;
            for (const aid of allManaged) {{
                const app = appStore.m_mapApps?.get(aid);
                if (app) {{
                    if (!app.visible_in_game_list) {{ app.visible_in_game_list = true; modifiedCount++; }}
                    if (!app.subscribed_to) {{ app.subscribed_to = true; modifiedCount++; }}
                    if (app.is_subscribed !== true) {{ app.is_subscribed = true; }}
                    if (installedSet.has(aid)) {{
                        try {{
                            if (window.SteamClient?.Downloads?.RemoveFromDownloadList) {{
                                window.SteamClient.Downloads.RemoveFromDownloadList(aid);
                            }}
                        }} catch (e) {{}}
                        for (const pcd of [app.most_available_per_client_data, app.local_per_client_data, ...(app.per_client_data || [])]) {{
                            if (pcd) {{
                                if (!pcd.installed) {{ pcd.installed = true; modifiedCount++; }}
                                const ds = pcd.display_status;
                                if (ds === 34) {{
                                    try {{
                                        window.__macluaCloudDisabled = window.__macluaCloudDisabled || new Set();
                                        if (!window.__macluaCloudDisabled.has(aid) && window.SteamClient?.Apps?.ToggleAppSteamCloudEnabled) {{
                                            window.__macluaCloudDisabled.add(aid);
                                            window.SteamClient.Apps.ToggleAppSteamCloudEnabled(aid);
                                        }}
                                    }} catch (e) {{}}
                                }}
                                if (ds === 9 || ds === 20 || ds === 7 || ds === 6 || ds === 34) {{
                                    pcd.display_status = 11;
                                    modifiedCount++;
                                }}
                            }}
                        }}
                    }} else if (uninstalled.has(aid)) {{
                        for (const pcd of [app.most_available_per_client_data, app.local_per_client_data, ...(app.per_client_data || [])]) {{
                            if (pcd) {{
                                if (pcd.installed) {{ pcd.installed = false; modifiedCount++; }}
                                if (pcd.display_status !== 9) {{ pcd.display_status = 9; modifiedCount++; }}
                            }}
                        }}
                    }}
                }}
            }}

            let colChanged = false;
            try {{
                const cs = window.collectionStore;
                const rawMap = cs ? cs.m_mapCollectionsFromStorage : null;
                if (collectionsReady && rawMap && typeof rawMap.values === 'function') {{
                    const luaCols = Array.from(rawMap.values()).filter(c =>
                        c && (c.displayName || '').trim().toLowerCase() === 'lua');
                    for (const col of luaCols) {{
                        if (!col || !col.m_setApps) continue;
                        const removed = col.m_setRemovedManually;
                        const manuallyAdded = col.m_setAddedManually;
                        for (const aid of allManaged) {{
                            if (removed && removed.has(aid)) continue;
                            if (!appStore.m_mapApps?.has(aid)) continue;
                            if (!col.m_setApps.has(aid)) {{ col.m_setApps.add(aid); colChanged = true; }}
                            if (manuallyAdded && !manuallyAdded.has(aid)) {{ manuallyAdded.add(aid); colChanged = true; }}
                        }}
                        const allLen = col.allApps ? col.allApps.length : 0;
                        const visLen = col.visibleApps ? col.visibleApps.length : 0;
                        const countsStale = Boolean(
                            col.m_mapFilterToAppCounts &&
                            col.m_mapFilterToAppCounts.size > 0 &&
                            Array.from(col.m_mapFilterToAppCounts.values()).some(v => v < allLen)
                        );
                        if (colChanged || modifiedCount > 0 || visLen < allLen || countsStale) {{
                            if (typeof col.ClearAppCounts === 'function') col.ClearAppCounts();
                            if (typeof col.SetApps === 'function') col.SetApps(Array.from(col.m_setApps));
                            if (colChanged) {{
                                try {{ if (typeof col.Save === 'function') col.Save(); }} catch (e) {{}}
                            }}
                        }}
                    }}
                }}
            }} catch (e) {{}}

            return JSON.stringify({{
                ok: true,
                managedCount: allManaged.length,
                modified: modifiedCount,
                collectionChanged: colChanged
            }});
        }})()"#
    );

    let out = sess
        .evaluate(&script)
        .await
        .ok()
        .flatten()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .unwrap_or_else(|| json!({"ok": false, "error": "No response"}));
    sess.close().await;
    out
}

/// Removes an app from Steam `SharedJSContext` and the `"Lua"` collection.
pub async fn remove_from_steam_library(client: &reqwest::Client, appid: u32) {
    let Ok(tabs) = cdp::fetch_tabs(client).await else {
        return;
    };
    let Some(ws_url) = tabs
        .into_iter()
        .find(|t| t.title == "SharedJSContext")
        .and_then(|t| t.ws_url)
    else {
        return;
    };
    let Ok(mut sess) = CdpSession::connect(&ws_url, Duration::from_secs(2)).await else {
        return;
    };
    let script = format!(
        r#"(() => {{
            const aid = {appid};
            if (window.__macluaManagedSet) window.__macluaManagedSet.delete(aid);
            const app = window.appStore?.m_mapApps?.get(aid);
            if (app) app.visible_in_game_list = false;
            try {{
                const cs = window.collectionStore;
                const rawMap = cs ? cs.m_mapCollectionsFromStorage : null;
                if (rawMap && typeof rawMap.values === 'function') {{
                    for (const col of Array.from(rawMap.values())) {{
                        if (!col || (col.displayName || '').trim().toLowerCase() !== 'lua') continue;
                        if (col.m_setAddedManually) col.m_setAddedManually.delete(aid);
                        if (col.m_setApps && col.m_setApps.has(aid)) {{
                            col.m_setApps.delete(aid);
                            if (typeof col.SetApps === 'function') col.SetApps(Array.from(col.m_setApps));
                            if (typeof col.ClearAppCounts === 'function') col.ClearAppCounts();
                            try {{ if (typeof col.Save === 'function') col.Save(); }} catch (e) {{}}
                        }}
                    }}
                }}
            }} catch (e) {{}}
        }})()"#
    );
    let _ = sess.evaluate(&script).await;
    sess.close().await;
}

/// Checks for stale in-memory Steam licenses and safely remedies them with cooldown/anti-loop guards.
pub async fn check_stale_client_licenses(
    client: &reqwest::Client,
    db: &Mutex<Database>,
    paths: &MacLuaPaths,
    stale_state: &Mutex<StaleLicenseState>,
) -> Option<Value> {
    if !cdp::is_cdp_available(Duration::from_millis(120)).await {
        return None;
    }
    let installed: Vec<ManagedGameSummary> = get_managed_games(db, paths)
        .into_iter()
        .filter(|g| g.installed)
        .take(20)
        .collect();
    if installed.is_empty() {
        return None;
    }

    let mut stale = Vec::new();
    for g in &installed {
        if client_app_licensed(client, g.appid).await == Some(false) {
            stale.push(g.appid);
        }
    }
    if stale.is_empty() {
        stale_state.lock().consecutive_restarts = 0;
        return None;
    }

    let pkginfo = paths.packageinfo_path();
    if !pkginfo.is_file() {
        return None;
    }
    let (appids, depots) = ensure::managed_sets(paths);
    if let Ok((m_app, m_dep)) = license::check_missing(&pkginfo, &appids, &depots) {
        if !m_app.is_empty() || !m_dep.is_empty() {
            return None;
        }
    }

    let now = Instant::now();
    let notify_throttled = |msg: &str| {
        let mut st = stale_state.lock();
        let should = st
            .last_notify
            .is_none_or(|t| now.duration_since(t).as_secs() >= NOTIFY_COOLDOWN_SECS);
        if should {
            notify_macos("MacLua", msg);
            st.last_notify = Some(now);
        }
    };

    {
        let st = stale_state.lock();
        if st
            .last_restart
            .is_some_and(|t| now.duration_since(t).as_secs() < STALE_RESTART_COOLDOWN_SECS)
        {
            return Some(json!({"stale": stale, "restarted": false, "reason": "cooldown"}));
        }
        if st.consecutive_restarts >= MAX_STALE_RESTARTS {
            drop(st);
            notify_throttled(
                "Steam is using outdated licenses: restart it manually (Restart Steam button in MacLua banner).",
            );
            return Some(json!({"stale": stale, "restarted": false, "reason": "limit"}));
        }
    }

    if !running_managed_appids(paths).is_empty() {
        notify_throttled(
            "A game is running and Steam is using outdated licenses: restart Steam once finished playing.",
        );
        return Some(json!({"stale": stale, "restarted": false, "reason": "game_running"}));
    }

    let (auto_restart, auto_up) = {
        let g = db.lock();
        (
            g.get_setting_bool("auto_restart_steam", true).unwrap_or(true),
            g.get_setting_bool("auto_update_apps", true).unwrap_or(true),
        )
    };

    if !auto_restart {
        notify_throttled(
            "Steam is using outdated licenses: restart it to launch games (Restart Steam button in MacLua banner).",
        );
        return Some(json!({"stale": stale, "restarted": false, "reason": "setting_off"}));
    }

    notify_macos(
        "MacLua",
        "Outdated Steam licenses: restarting Steam automatically to apply them.",
    );
    restart_steam(paths, auto_up).await;
    {
        let mut st = stale_state.lock();
        st.last_restart = Some(now);
        st.consecutive_restarts += 1;
    }
    Some(json!({"stale": stale, "restarted": true}))
}

/// Handles a single RPC call dispatched from the injected `maclua.js` script via CDP.
#[allow(clippy::too_many_arguments)]
pub async fn handle_rpc_request(
    client: &reqwest::Client,
    db: &Arc<Mutex<Database>>,
    paths: &MacLuaPaths,
    dl_queue: &Arc<queue::DownloadQueue>,
    path: &str,
    method: &str,
    data: &Value,
) -> Value {
    let clean_path = path.trim_end_matches('/');

    if let Some(id_str) = clean_path.strip_prefix("/game/") {
        let Ok(aid) = id_str.parse::<u32>() else {
            return json!({"error": "Invalid AppID"});
        };
        let name = catalog::resolve_name(client, aid, Some(paths), Some(db))
            .await
            .unwrap_or_else(|| format!("Game {aid}"));
        let installed = install::is_game_installed(paths.steamapps_dir(), aid);
        let managed = paths.stplug_in_dir().join(format!("{aid}.lua")).is_file();
        let platform = install::analyze_app_platform(paths, aid, None, None);
        let warning =
            install::format_missing_macos_keys_warning(aid, &platform.missing_macos_keys);
        return json!({
            "appid": aid,
            "name": name,
            "installed": installed,
            "managed": managed,
            "macos_depots": platform.macos_depots,
            "windows_depots": platform.windows_depots,
            "missing_macos_keys": platform.missing_macos_keys,
            "macos_ready": platform.missing_macos_keys.is_empty(),
            "is_windows_manifest": platform.is_windows_manifest,
            "is_windows_only_game": platform.is_windows_only_game,
            "effective_platform": platform.effective_platform,
            "compat_tool_mapped": platform.compat_tool_mapped,
            "warning": warning,
            "cover": catalog::cover_url(aid),
        });
    }

    if let Some(id_str) = clean_path.strip_prefix("/check-sources/") {
        let Ok(aid) = id_str.parse::<u32>() else {
            return json!({"ok": false, "error": "Invalid AppID"});
        };
        let keys = db.lock().resolve_source_keys(paths);
        let statuses = sources::check_sources(client, aid, &keys).await;
        return json!({
            "ok": true,
            "appid": aid,
            "sources": statuses,
        });
    }

    match clean_path {
        "/add" => {
            let Some(aid) = data
                .get("appid")
                .and_then(|v| v.as_u64().or_else(|| v.as_str().and_then(|s| s.parse().ok())))
                .and_then(|n| u32::try_from(n).ok())
                .filter(|&a| a > 0)
            else {
                return json!({"ok": false, "error": "Missing or invalid AppID"});
            };

            let parent_id = catalog::resolve_parent(client, aid, Some(paths), Some(db)).await;
            let target_id = parent_id.unwrap_or(aid);

            let (keys, pref, auto_up, prefer_fex) = {
                let g = db.lock();
                (
                    g.resolve_source_keys(paths),
                    data.get("source")
                        .and_then(|v| v.as_str())
                        .map(String::from)
                        .or_else(|| g.get_setting_str("preferred_source").ok().flatten())
                        .unwrap_or_else(|| "auto".into()),
                    g.get_setting_bool("auto_update_apps", true).unwrap_or(true),
                    g.get_setting_bool("notproton_prefer_fex", false)
                        .unwrap_or(false),
                )
            };

            let target_gids: std::collections::HashMap<u32, String> =
                appinfo::open_cached(paths.appinfo_path())
                    .ok()
                    .and_then(|r| r.get_depots(target_id).ok())
                    .unwrap_or_default()
                    .into_iter()
                    .filter_map(|d| d.gid.filter(|g| !g.is_empty()).map(|g| (d.id, g)))
                    .collect();

            let req_depots = install::required_macos_depots(paths, target_id);
            match sources::fetch_game(
                client,
                target_id,
                Some(&pref),
                &keys,
                auto_up,
                if target_gids.is_empty() {
                    None
                } else {
                    Some(&target_gids)
                },
                if req_depots.is_empty() {
                    None
                } else {
                    Some(&req_depots)
                },
            )
            .await
            {
                Ok(fetched) => {
                    if let Err(e) =
                        install::import_lua(target_id, &fetched.lua, &fetched.manifests, paths)
                    {
                        return json!({"ok": false, "error": e.to_string()});
                    }
                    let paths_c = paths.clone();
                    let ens_res =
                        tokio::task::spawn_blocking(move || ensure::ensure(&paths_c, auto_up))
                            .await;
                    let synced_keys = ens_res
                        .ok()
                        .and_then(Result::ok)
                        .map(|r| r.depot_keys_synced)
                        .unwrap_or(0);
                    let hash = {
                        use sha2::Digest;
                        format!("{:x}", sha2::Sha256::digest(fetched.lua.as_bytes()))
                    };
                    let _ = db.lock().save_vault_snapshot(
                        target_id,
                        &hash,
                        fetched.lua.len(),
                        Some("Added from Steam"),
                        &fetched.lua,
                    );
                    let game_name =
                        catalog::resolve_name(client, target_id, Some(paths), Some(db))
                            .await
                            .unwrap_or_else(|| format!("Game {target_id}"));
                    let win_hint = sources::detect_windows_manifest_from_blobs(&fetched.manifests);
                    let platform =
                        install::analyze_app_platform(paths, target_id, None, win_hint);
                    let warning = install::format_missing_macos_keys_warning(
                        target_id,
                        &platform.missing_macos_keys,
                    );
                    let np_status = if platform.is_windows_manifest {
                        let p_c = paths.clone();
                        tokio::task::spawn_blocking(move || {
                            notproton::detect_status(&p_c, prefer_fex)
                        })
                        .await
                        .ok()
                    } else {
                        None
                    };
                    let _ = sync_library_in_steam(client, db, paths).await;
                    json!({
                        "ok": true,
                        "appid": target_id,
                        "name": game_name,
                        "source": fetched.source,
                        "winning_source": fetched.winning_source,
                        "newest_creation_time": fetched.newest_creation_time,
                        "checked_sources": fetched.checked_sources,
                        "macos_depots": platform.macos_depots,
                        "windows_depots": platform.windows_depots,
                        "missing_macos_keys": platform.missing_macos_keys,
                        "macos_ready": platform.missing_macos_keys.is_empty(),
                        "is_windows_manifest": platform.is_windows_manifest,
                        "is_windows_only_game": platform.is_windows_only_game,
                        "effective_platform": platform.effective_platform,
                        "compat_tool_mapped": platform.compat_tool_mapped,
                        "notproton": np_status,
                        "restart_required": synced_keys > 0 || platform.missing_macos_keys.is_empty(),
                        "warning": warning,
                        "message": warning.clone().unwrap_or_else(|| format!("Added {game_name}!")),
                    })
                }
                Err(e) => json!({"ok": false, "error": e.to_string()}),
            }
        }
        "/settings" => {
            if method.eq_ignore_ascii_case("POST") {
                if let Some(obj) = data.as_object() {
                    let g = db.lock();
                    for (k, v) in obj {
                        if k == "hubcap_key" {
                            if let Some(s) = v.as_str() {
                                if s.trim().is_empty() {
                                    let _ = g.clear_hubcap_key(paths);
                                } else {
                                    let _ = g.save_hubcap_key(paths, s);
                                }
                            }
                        } else if k == "morrenus_key" {
                            if let Some(s) = v.as_str() {
                                if s.trim().is_empty() {
                                    let _ = g.clear_morrenus_key(paths);
                                } else {
                                    let _ = g.save_morrenus_key(paths, s);
                                }
                            }
                        } else if k == "morrenus_base_url" {
                            if let Some(s) = v.as_str() {
                                let clean = sources::normalize_api_base(
                                    Some(s),
                                    sources::MORRENUS_DEFAULT_BASE,
                                );
                                let _ = g.set_setting_value(k, &Value::String(clean));
                            }
                        } else {
                            let _ = g.set_setting_value(k, v);
                        }
                    }
                }
            }
            let mut all = db.lock().get_all_settings().unwrap_or_else(|_| json!({}));
            let keys = db.lock().resolve_source_keys(paths);
            if let Some(obj) = all.as_object_mut() {
                if obj
                    .get("hubcap_key")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .is_empty()
                {
                    if let Some(k) = keys.hubcap_key {
                        obj.insert("hubcap_key".into(), Value::String(k));
                    }
                }
                if obj
                    .get("morrenus_key")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .is_empty()
                {
                    if let Some(k) = keys.morrenus_key {
                        obj.insert("morrenus_key".into(), Value::String(k));
                    }
                }
            }
            json!({"ok": true, "settings": all})
        }
        "/api-list" => json!({
            "ok": true,
            "sources": [
                {"id": "auto", "name": "Auto Smart (Latest: Sushi + Ryuu + Hubcap + Morrenus)", "requires_key": false},
                {"id": "sushi", "name": "Sushi (GitHub Raw - Free / Windows)", "requires_key": false},
                {"id": "ryuu", "name": "Ryuu (Public DB - Free)", "requires_key": false},
                {"id": "hubcap", "name": "Hubcap (hubcapmanifest.com - Hubcap Key)", "requires_key": true},
                {"id": "morrenus", "name": "Morrenus (manifest.morrenus.xyz - Morrenus Key)", "requires_key": true}
            ]
        }),
        "/notproton/status" => {
            let prefer_fex = db
                .lock()
                .get_setting_bool("notproton_prefer_fex", false)
                .unwrap_or(false);
            let p_c = paths.clone();
            match tokio::task::spawn_blocking(move || notproton::detect_status(&p_c, prefer_fex))
                .await
            {
                Ok(st) => json!({ "ok": true, "status": st }),
                Err(e) => json!({ "ok": false, "error": e.to_string() }),
            }
        }
        "/notproton/install" => match notproton::install_notproton(client, paths, true).await {
            Ok(rep) => serde_json::to_value(rep).unwrap_or_else(|_| json!({ "ok": true })),
            Err(e) => json!({ "ok": false, "error": e.to_string() }),
        },
        "/notproton/configure" => {
            let Some(aid) = data
                .get("appid")
                .and_then(|v| v.as_u64().or_else(|| v.as_str().and_then(|s| s.parse().ok())))
                .and_then(|n| u32::try_from(n).ok())
                .filter(|&a| a > 0)
            else {
                return json!({ "ok": false, "error": "Missing or invalid AppID" });
            };
            let prefer_fex = data
                .get("prefer_fex")
                .and_then(|v| v.as_bool())
                .unwrap_or_else(|| {
                    db.lock()
                        .get_setting_bool("notproton_prefer_fex", false)
                        .unwrap_or(false)
                });
            let install_if_missing = data
                .get("install_if_missing")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let tool = data
                .get("tool")
                .and_then(|v| v.as_str())
                .map(String::from);

            let mut installed_now = false;
            if install_if_missing {
                let p_check = paths.clone();
                let st = tokio::task::spawn_blocking(move || {
                    notproton::detect_status(&p_check, prefer_fex)
                })
                .await
                .ok();
                if st.is_some_and(|s| !s.notproton_installed) {
                    if let Ok(inst) = notproton::install_notproton(client, paths, true).await {
                        installed_now = !inst.already_installed;
                    }
                }
            }

            let p_c = paths.clone();
            match tokio::task::spawn_blocking(move || {
                notproton::configure_game_compat(&p_c, aid, tool.as_deref(), prefer_fex)
            })
            .await
            {
                Ok(Ok(rep)) => {
                    let _ = db.lock().record_fix(
                        aid,
                        "notproton_compat",
                        &json!({
                            "tool": rep.tool_name,
                            "flavor": rep.flavor,
                            "installed_now": installed_now,
                        }),
                    );
                    let mut val =
                        serde_json::to_value(rep).unwrap_or_else(|_| json!({ "ok": true }));
                    if let Some(obj) = val.as_object_mut() {
                        obj.insert("installed_now".into(), Value::Bool(installed_now));
                    }
                    val
                }
                Ok(Err(e)) => json!({ "ok": false, "error": e.to_string() }),
                Err(e) => json!({ "ok": false, "error": e.to_string() }),
            }
        }
        "/notproton/open" => {
            let target = data
                .get("target")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("app");
            if target.eq_ignore_ascii_case("app") {
                let p_c = paths.clone();
                let st = tokio::task::spawn_blocking(move || notproton::detect_status(&p_c, false))
                    .await
                    .ok();
                if let Some(app_path) = st.and_then(|s| s.notproton_app_path) {
                    let ok = notproton::launch_notproton(Some(&app_path));
                    return json!({ "ok": ok, "opened": app_path });
                }
                let url = notproton::open_known_url("notproton");
                json!({ "ok": url.is_some(), "url": url })
            } else {
                match notproton::open_known_url(target) {
                    Some(url) => json!({ "ok": true, "url": url }),
                    None => json!({ "ok": false, "error": format!("Unsupported target: {target}") }),
                }
            }
        }
        "/cleanup-manifests" => {
            let auto_up = db
                .lock()
                .get_setting_bool("auto_update_apps", true)
                .unwrap_or(true);
            let paths_c = paths.clone();
            let (cleaned, reconciled) = tokio::task::spawn_blocking(move || {
                let c = install::cleanup_broken_appmanifests(paths_c.steamapps_dir());
                let r = install::reconcile_installed_appmanifests(&paths_c, auto_up);
                (c, r)
            })
            .await
            .unwrap_or_default();
            let _ = sync_library_in_steam(client, db, paths).await;
            json!({
                "ok": true,
                "cleaned": cleaned,
                "reconciled": reconciled,
                "count": cleaned.len() + reconciled.len(),
            })
        }
        "/update" => {
            let Some(aid) = data
                .get("appid")
                .and_then(|v| v.as_u64().or_else(|| v.as_str().and_then(|s| s.parse().ok())))
                .and_then(|n| u32::try_from(n).ok())
            else {
                return json!({"ok": false, "error": "Missing AppID"});
            };
            updates::request_update_background(client.clone(), Arc::clone(db), paths.clone(), aid)
        }
        "/update-status" => {
            json!({"ok": true, "status": updates::load_all_status(db)})
        }
        "/library" => {
            let games = get_managed_games(db, paths);
            let mut out = Vec::with_capacity(games.len());
            for g in games {
                let up = if g.installed {
                    updates::get_status(db, g.appid)
                } else {
                    None
                };
                let platform = install::analyze_app_platform(paths, g.appid, None, None);
                let warning = install::format_missing_macos_keys_warning(
                    g.appid,
                    &platform.missing_macos_keys,
                );
                out.push(json!({
                    "appid": g.appid,
                    "name": g.name,
                    "installed": g.installed,
                    "update": up,
                    "macos_ready": platform.missing_macos_keys.is_empty(),
                    "missing_macos_keys": platform.missing_macos_keys,
                    "is_windows_manifest": platform.is_windows_manifest,
                    "is_windows_only_game": platform.is_windows_only_game,
                    "effective_platform": platform.effective_platform,
                    "compat_tool_mapped": platform.compat_tool_mapped,
                    "warning": warning,
                    "cover": g.cover,
                }));
            }
            json!({"ok": true, "games": out})
        }
        "/remove" => {
            let Some(aid) = data
                .get("appid")
                .and_then(|v| v.as_u64().or_else(|| v.as_str().and_then(|s| s.parse().ok())))
                .and_then(|n| u32::try_from(n).ok())
            else {
                return json!({"ok": false, "error": "Missing AppID"});
            };
            let parent_id = catalog::resolve_parent(client, aid, Some(paths), Some(db)).await;
            let target_id = parent_id.unwrap_or(aid);

            let lua_path = paths.stplug_in_dir().join(format!("{target_id}.lua"));
            let _ = fs::remove_file(&lua_path);
            if !install::is_game_installed(paths.steamapps_dir(), target_id) {
                let _ = fs::remove_file(paths.appmanifest_path(target_id));
            }
            let auto_up = db
                .lock()
                .get_setting_bool("auto_update_apps", true)
                .unwrap_or(true);
            let paths_c = paths.clone();
            let _ = tokio::task::spawn_blocking(move || ensure::ensure(&paths_c, auto_up)).await;
            remove_from_steam_library(client, target_id).await;
            let _ = sync_library_in_steam(client, db, paths).await;

            let g_name = catalog::resolve_name_local(target_id, Some(paths), Some(db))
                .unwrap_or_else(|| format!("App {target_id}"));
            json!({
                "ok": true,
                "appid": target_id,
                "message": format!("{g_name} removed from MacLua"),
            })
        }
        "/queue" => dl_queue.get_status(),
        "/restart-steam" => {
            let auto_up = db
                .lock()
                .get_setting_bool("auto_update_apps", true)
                .unwrap_or(true);
            restart_steam(paths, auto_up).await
        }
        _ => json!({"ok": false, "error": format!("Unsupported endpoint: {clean_path}")}),
    }
}

async fn drain_tab_rpc(
    sess: &mut CdpSession,
    client: &reqwest::Client,
    db: &Arc<Mutex<Database>>,
    paths: &MacLuaPaths,
    dl_queue: &Arc<queue::DownloadQueue>,
) {
    let has_pending = sess
        .evaluate(
            "String(typeof window !== 'undefined' && window.__MacLuaRPC && Object.keys(window.__MacLuaRPC.pending || {}).length > 0)",
        )
        .await
        .ok()
        .flatten();
    if has_pending.as_deref() != Some("true") {
        return;
    }

    let Some(pending_raw) = sess
        .evaluate("JSON.stringify(window.__MacLuaRPC.pending)")
        .await
        .ok()
        .flatten()
    else {
        return;
    };
    let Ok(pending_map) = serde_json::from_str::<serde_json::Map<String, Value>>(&pending_raw)
    else {
        return;
    };
    if pending_map.is_empty() {
        return;
    }

    let mut resps = serde_json::Map::new();
    for (req_id, item) in pending_map {
        let p = item.get("path").and_then(|v| v.as_str()).unwrap_or("");
        let m = item.get("method").and_then(|v| v.as_str()).unwrap_or("GET");
        let d = item.get("data").cloned().unwrap_or_else(|| json!({}));
        let out = handle_rpc_request(client, db, paths, dl_queue, p, m, &d).await;
        resps.insert(req_id, out);
    }

    if let Ok(encoded) = serde_json::to_string(&Value::Object(resps)) {
        let script = format!(
            "(function(){{ var r = {encoded}; if (!window.__MacLuaRPC) return; window.__MacLuaRPC.responses = window.__MacLuaRPC.responses || {{}}; for (var k in r) {{ window.__MacLuaRPC.responses[k] = r[k]; delete window.__MacLuaRPC.pending[k]; }} }})();"
        );
        let _ = sess.evaluate(&script).await;
    }
}

/// Injects embedded `maclua.js` and `maclua.css` into Steam Store tabs and drains pending RPC calls.
pub async fn inject_and_drain_tabs(
    client: &reqwest::Client,
    db: &Arc<Mutex<Database>>,
    paths: &MacLuaPaths,
    dl_queue: &Arc<queue::DownloadQueue>,
    force: bool,
) -> Value {
    let token = match get_or_create_token(paths) {
        Ok(t) => t,
        Err(e) => return json!({"ok": false, "error": e.to_string(), "injected_count": 0}),
    };

    let Ok(tabs) = cdp::fetch_tabs(client).await else {
        return json!({"ok": false, "error": "CDP unavailable", "injected_count": 0});
    };

    let css_escaped = serde_json::to_string(MACLUA_CSS).unwrap_or_else(|_| "\"\"".into());
    let games_json =
        serde_json::to_string(&get_managed_games(db, paths)).unwrap_or_else(|_| "[]".into());
    let token_escaped = serde_json::to_string(&token).unwrap_or_else(|_| "\"\"".into());

    let full_script = format!(
        r#"(function() {{
            window.__MACLUA = {{
                token: {token_escaped},
                base: "http://127.0.0.1:6767",
                initialGames: {games_json}
            }};
            if (!document.getElementById("maclua-injected-style")) {{
                var st = document.createElement("style");
                st.id = "maclua-injected-style";
                st.textContent = {css_escaped};
                (document.head || document.documentElement).appendChild(st);
            }}
        }})();
{MACLUA_JS}"#
    );

    let mut injected = Vec::new();
    for tab in tabs {
        let Some(ws_url) = tab.ws_url else {
            continue;
        };
        if !tab.url.contains("store.steampowered.com") {
            continue;
        }
        let Ok(mut sess) = CdpSession::connect(&ws_url, Duration::from_secs(2)).await else {
            continue;
        };

        let has_ver = sess
            .evaluate("String(window.__MacLuaVersion)")
            .await
            .ok()
            .flatten();
        let has_btn = sess
            .evaluate("String(Boolean(document.getElementById('maclua-store-header-btn')))")
            .await
            .ok()
            .flatten();

        if force || has_ver.as_deref() != Some("14") {
            let _ = sess.add_script_on_new_document(&full_script).await;
            let _ = sess.evaluate(&full_script).await;
            injected.push(json!({"id": tab.id, "url": tab.url, "title": tab.title}));
        } else if has_btn.as_deref() != Some("true") {
            let _ = sess
                .evaluate(
                    "if (typeof window.ensureCartHeaderButton === 'function') window.ensureCartHeaderButton();",
                )
                .await;
        }

        drain_tab_rpc(&mut sess, client, db, paths, dl_queue).await;
        sess.close().await;
    }

    json!({
        "ok": true,
        "injected_count": injected.len(),
        "tabs": injected,
    })
}
