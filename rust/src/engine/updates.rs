//! Tracked in-place update checking, application, and background retry watcher.
//!
//! Compares installed builds/manifests against Steam PICS (`appinfo.vdf`), downloads
//! fresh manifests across Sushi/Ryuu/Hubcap/GitHub mirrors, applies delta chunk updates
//! under per-app `FileLock`, and records honest status (`ok` / `pending` / `updating` / `error`)
//! with 30-minute backoff in SQLite + `updates.json`.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use parking_lot::Mutex;
use serde_json::{json, Map, Value};

use crate::engine::{appinfo, ensure, install, lua, manifest, sources, steamhook};
use crate::storage::db::Database;
use crate::util::atomic::{atomic_write, FileLock};
use crate::util::paths::MacLuaPaths;

pub const RETRY_INTERVAL_SECS: i64 = 1800;

fn unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

pub fn load_all_status(db: &Mutex<Database>) -> Map<String, Value> {
    db.lock().get_all_update_status().unwrap_or_default()
}

pub fn get_status(db: &Mutex<Database>, appid: u32) -> Option<Value> {
    db.lock().get_update_status(appid).ok().flatten()
}

pub fn set_status(db: &Mutex<Database>, paths: &MacLuaPaths, appid: u32, entry: Value) -> Value {
    let all = {
        let guard = db.lock();
        let _ = guard.set_update_status(appid, &entry);
        guard.get_all_update_status().unwrap_or_default()
    };
    if let Ok(bytes) = serde_json::to_vec_pretty(&Value::Object(all)) {
        let _ = atomic_write(paths.updates_json_path(), &bytes, Some(0o600));
    }
    entry
}

pub fn get_installed_buildid(paths: &MacLuaPaths, appid: u32) -> Option<u32> {
    if let Some(st) = install::read_installed_state(&paths.sls_manifests_dir(), appid) {
        if st.buildid > 0 {
            return Some(st.buildid);
        }
    }
    let acf = paths.appmanifest_path(appid);
    let txt = fs::read_to_string(acf).ok()?;
    let kv = crate::engine::keyvalues::KeyValues::parse(&txt).ok()?;
    kv.root
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("AppState"))
        .and_then(|(_, root)| root.get_str("buildid"))
        .and_then(|s| s.parse::<u32>().ok())
}

fn has_newer_staged_manifest(
    paths: &MacLuaPaths,
    appid: u32,
    target_gids: &HashMap<u32, String>,
) -> bool {
    let store_dir = paths.sls_manifests_dir();
    let depotcache_dir = paths.depotcache_dir();

    let installed_map: HashMap<u32, String> = if let Some(st) =
        install::read_installed_state(&store_dir, appid)
    {
        st.depots
            .into_iter()
            .filter_map(|(k, v)| k.parse::<u32>().ok().map(|d| (d, v)))
            .collect()
    } else if let Ok(txt) = fs::read_to_string(paths.appmanifest_path(appid)) {
        install::installed_gids(&txt).into_iter().collect()
    } else {
        return false;
    };

    if installed_map.is_empty() {
        return false;
    }

    for &dep in target_gids.keys() {
        let Some(cur_gid) = installed_map.get(&dep) else {
            continue;
        };
        let Ok(best_path) = install::resolve_manifest(&store_dir, &depotcache_dir, dep, None) else {
            continue;
        };
        let Ok(best_info) = manifest::parse_manifest_file(&best_path) else {
            continue;
        };
        let best_gid = best_info.gid.to_string();
        let best_ct = best_info.creation_time.unwrap_or(0);
        if best_gid == *cur_gid {
            continue;
        }
        let mut cur_ct = 0u32;
        for dir in [&store_dir, &depotcache_dir] {
            let cand = dir.join(format!("{dep}_{cur_gid}.manifest"));
            if cand.is_file() {
                cur_ct = manifest::parse_manifest_file(&cand)
                    .ok()
                    .and_then(|m| m.creation_time)
                    .unwrap_or(0);
                break;
            }
        }
        if cur_ct > 0 && best_ct > cur_ct {
            return true;
        }
    }

    false
}

fn manifest_present(store_dir: &Path, depotcache_dir: &Path, dep: u32, gid: &str) -> bool {
    let fname = format!("{dep}_{gid}.manifest");
    store_dir.join(&fname).is_file() || depotcache_dir.join(&fname).is_file()
}

/// Checks if a game update or new DLCs are available for `appid`.
pub async fn check_updates(
    client: &reqwest::Client,
    db: &Mutex<Database>,
    paths: &MacLuaPaths,
    appid: u32,
) -> Value {
    let store_dir = paths.sls_manifests_dir();
    let depotcache_dir = paths.depotcache_dir();

    let current_b = get_installed_buildid(paths, appid);
    let ai_reader = appinfo::open_cached(paths.appinfo_path()).ok();
    let public_b = ai_reader.as_ref().and_then(|r| r.get_public_buildid(appid));

    let mut has_game_update = matches!((current_b, public_b), (Some(c), Some(p)) if p > c);

    let mut depot_status = json!({"installed": {}, "live": {}, "available": false});
    let mut manifest_ready = true;
    let mut missing_gids: HashMap<u32, String> = HashMap::new();

    if let Ok(acf_txt) = fs::read_to_string(paths.appmanifest_path(appid)) {
        let app_depots = ai_reader
            .as_ref()
            .and_then(|r| r.get_depots(appid).ok())
            .unwrap_or_default();
        let chk = install::update_check(&acf_txt, &app_depots, Some(&store_dir), Some(appid));
        if chk.available {
            has_game_update = true;
        }
        for (&dep, live_gid) in &chk.live {
            if chk.installed.contains_key(&dep)
                && !manifest_present(&store_dir, &depotcache_dir, dep, live_gid)
            {
                manifest_ready = false;
                missing_gids.insert(dep, live_gid.clone());
            }
        }
        depot_status = serde_json::to_value(&chk).unwrap_or(depot_status);
    }

    if has_game_update && !manifest_ready && !missing_gids.is_empty() {
        let (keys, pref) = {
            let guard = db.lock();
            (
                guard.resolve_source_keys(paths),
                guard
                    .get_setting_str("preferred_source")
                    .ok()
                    .flatten()
                    .unwrap_or_else(|| "auto".into()),
            )
        };
        let req_depots = install::required_macos_depots(paths, appid);
        if let Ok(fetched) = sources::fetch_game(
            client,
            appid,
            Some(&pref),
            &keys,
            true,
            Some(&missing_gids),
            if req_depots.is_empty() {
                None
            } else {
                Some(&req_depots)
            },
        )
        .await
        {
            if !fetched.manifests.is_empty() {
                let _ = install::import_lua(appid, &fetched.lua, &fetched.manifests, paths);
            }
            manifest_ready = missing_gids
                .iter()
                .all(|(&dep, gid)| manifest_present(&store_dir, &depotcache_dir, dep, gid))
                || has_newer_staged_manifest(paths, appid, &missing_gids);
        }
    }

    // Check for newly published DLCs not yet referenced in <appid>.lua
    let mut new_dlcs = Vec::new();
    let lua_path = paths.stplug_in_dir().join(format!("{appid}.lua"));
    if let (Ok(lua_txt), Some(ref reader)) = (fs::read_to_string(&lua_path), ai_reader) {
        let parsed = lua::parse_lua(&lua_txt);
        for dlc_id in reader.get_dlcs(appid) {
            if !parsed.bare.contains(&dlc_id) && !parsed.keys.contains_key(&dlc_id) {
                new_dlcs.push(dlc_id);
            }
        }
    }

    json!({
        "appid": appid,
        "current_buildid": current_b,
        "latest_buildid": public_b,
        "has_update": has_game_update || !new_dlcs.is_empty(),
        "game_update": has_game_update,
        "manifest_ready": manifest_ready,
        "depots": depot_status,
        "new_dlcs": new_dlcs,
    })
}

/// Downloads latest manifests and applies in-place delta update for `appid`.
pub async fn apply_update(
    client: &reqwest::Client,
    db: &Mutex<Database>,
    paths: &MacLuaPaths,
    appid: u32,
    workers: usize,
) -> Value {
    let (keys, pref, auto_up) = {
        let guard = db.lock();
        (
            guard.resolve_source_keys(paths),
            guard
                .get_setting_str("preferred_source")
                .ok()
                .flatten()
                .unwrap_or_else(|| "auto".into()),
            guard.get_setting_bool("auto_update_apps", true).unwrap_or(true),
        )
    };

    let ai_reader = appinfo::open_cached(paths.appinfo_path()).ok();
    let app_depots = ai_reader
        .as_ref()
        .and_then(|r| r.get_depots(appid).ok())
        .unwrap_or_default();

    let lua_path = paths.stplug_in_dir().join(format!("{appid}.lua"));
    let keyed: Option<HashSet<u32>> = fs::read_to_string(&lua_path)
        .ok()
        .map(|txt| lua::parse_lua(&txt).keys.keys().copied().collect());

    let target_gids: HashMap<u32, String> = if let Some(ref kset) = keyed {
        if !kset.is_empty() && !app_depots.is_empty() {
            let (wanted, _) = install::select_depots(appid, kset, &app_depots);
            let wanted_set: HashSet<u32> = wanted.into_iter().collect();
            app_depots
                .iter()
                .filter(|d| wanted_set.contains(&d.id))
                .filter_map(|d| d.gid.clone().filter(|g| !g.is_empty()).map(|g| (d.id, g)))
                .collect()
        } else {
            HashMap::new()
        }
    } else {
        app_depots
            .iter()
            .filter(|d| {
                !d.shared
                    && matches!(
                        d.oslist.as_deref().unwrap_or("").to_ascii_lowercase().as_str(),
                        "" | "macos" | "osx" | "mac" | "macosx"
                    )
            })
            .filter_map(|d| d.gid.clone().filter(|g| !g.is_empty()).map(|g| (d.id, g)))
            .collect()
    };

    let req_depots = install::required_macos_depots(paths, appid);
    let fetched = sources::fetch_game(
        client,
        appid,
        Some(&pref),
        &keys,
        true,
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
    .ok();

    if let Some(ref f) = fetched {
        if !f.manifests.is_empty() {
            let _ = install::import_lua(appid, &f.lua, &f.manifests, paths);
        }
    }

    let store_dir = paths.sls_manifests_dir();
    let depotcache_dir = paths.depotcache_dir();
    let missing_targets: Vec<u32> = target_gids
        .iter()
        .filter(|(&dep, gid)| {
            let fname = format!("{dep}_{gid}.manifest");
            !manifest_present(&store_dir, &depotcache_dir, dep, gid)
                && !fetched
                    .as_ref()
                    .is_some_and(|f| f.manifests.contains_key(&fname))
        })
        .map(|(&dep, _)| dep)
        .collect();

    if !missing_targets.is_empty() && !has_newer_staged_manifest(paths, appid, &target_gids) {
        let pub_b = ai_reader.as_ref().and_then(|r| r.get_public_buildid(appid));
        let cur_b = get_installed_buildid(paths, appid);
        return json!({
            "ok": false,
            "error": format!(
                "Update to build {:?} is not yet available on public sources (awaiting publication on Sushi/Hubcap). Current game files (build {:?}) are intact and functional.",
                pub_b, cur_b
            ),
            "current_buildid": cur_b,
            "target_buildid": pub_b,
            "manifest_missing": true,
        });
    }

    let _ = ensure::ensure(paths, auto_up);

    match install::fetch_app(client, appid, paths, workers, false, None, None, None).await {
        Ok(report) => {
            install::reconcile_installed_appmanifests(paths, auto_up);
            serde_json::to_value(report).unwrap_or_else(|_| json!({"ok": true}))
        }
        Err(e) => json!({
            "ok": false,
            "error": e.to_string(),
        }),
    }
}

/// Executes an update under per-app `FileLock` and records the outcome persistently.
pub async fn apply_locked(
    client: &reqwest::Client,
    db: &Mutex<Database>,
    paths: &MacLuaPaths,
    appid: u32,
    prev: Option<Value>,
) -> Value {
    let lock_path = paths.update_lock_path(appid);
    let lock = match FileLock::acquire(&lock_path, Duration::from_millis(500)) {
        Ok(Some(l)) => l,
        _ => return json!({"ok": false, "busy": true, "error": "Update already in progress"}),
    };

    let now = unix_secs();
    let prev_val = prev.unwrap_or_else(|| json!({}));
    set_status(
        db,
        paths,
        appid,
        json!({
            "status": "updating",
            "checked_at": now,
            "current_buildid": prev_val.get("current_buildid").cloned().unwrap_or(Value::Null),
            "latest_buildid": prev_val.get("latest_buildid").cloned().unwrap_or(Value::Null),
            "message": "Update in progress...",
        }),
    );

    let res = apply_update(client, db, paths, appid, 8).await;

    if res.get("ok").and_then(|v| v.as_bool()) == Some(false) {
        let attempts = prev_val
            .get("attempts")
            .and_then(|v| v.as_i64())
            .unwrap_or(0)
            + 1;
        let status = if res.get("manifest_missing").and_then(|v| v.as_bool()) == Some(true) {
            "pending"
        } else {
            "error"
        };
        let entry = json!({
            "status": status,
            "checked_at": now,
            "current_buildid": res.get("current_buildid").cloned().unwrap_or(Value::Null),
            "latest_buildid": res.get("target_buildid").cloned().unwrap_or(Value::Null),
            "attempts": attempts,
            "next_try_at": now + RETRY_INTERVAL_SECS,
            "message": res.get("error").and_then(|v| v.as_str()).unwrap_or("Update failed"),
        });
        set_status(db, paths, appid, entry.clone());
        drop(lock);
        return json!({"ok": false, "status": status, "entry": entry});
    }

    let pub_b = appinfo::open_cached(paths.appinfo_path())
        .ok()
        .and_then(|r| r.get_public_buildid(appid));
    set_status(
        db,
        paths,
        appid,
        json!({
            "status": "ok",
            "checked_at": now,
            "updated_at": now,
            "current_buildid": pub_b,
            "latest_buildid": pub_b,
            "has_update": false,
            "message": "Updated to latest available version.",
        }),
    );

    if crate::server::cdp::is_cdp_available(Duration::from_millis(150)).await {
        let _ = steamhook::sync_library_in_steam(client, db, paths).await;
    }

    drop(lock);
    json!({"ok": true, "status": "ok", "result": res})
}

/// Spawns a background update task for `appid` and immediately returns `{ok: true, updating: true}`.
pub fn request_update_background(
    client: reqwest::Client,
    db: Arc<Mutex<Database>>,
    paths: MacLuaPaths,
    appid: u32,
) -> Value {
    let prev = get_status(&db, appid);
    tokio::spawn(async move {
        let _ = apply_locked(&client, &db, &paths, appid, prev).await;
    });
    json!({"ok": true, "appid": appid, "updating": true})
}

async fn sync_uninstalled_game(
    client: &reqwest::Client,
    db: &Mutex<Database>,
    paths: &MacLuaPaths,
    appid: u32,
    now: i64,
) {
    if let Some(st) = get_status(db, appid) {
        if st
            .get("next_try_at")
            .and_then(|v| v.as_i64())
            .is_some_and(|next| next > now)
        {
            return;
        }
    }

    let store_dir = paths.sls_manifests_dir();
    let depotcache_dir = paths.depotcache_dir();
    let Ok(reader) = appinfo::open_cached(paths.appinfo_path()) else {
        return;
    };
    let Ok(depots) = reader.get_depots(appid) else {
        return;
    };

    let mut missing_gids = HashMap::new();
    for d in depots {
        if d.shared {
            continue;
        }
        let os = d.oslist.as_deref().unwrap_or("").to_ascii_lowercase();
        if !matches!(os.as_str(), "" | "macos" | "osx" | "mac" | "macosx") {
            continue;
        }
        if let Some(gid) = d.gid.filter(|g| !g.is_empty()) {
            if !manifest_present(&store_dir, &depotcache_dir, d.id, &gid) {
                missing_gids.insert(d.id, gid);
            }
        }
    }

    if missing_gids.is_empty() {
        return;
    }

    let (keys, pref) = {
        let guard = db.lock();
        (
            guard.resolve_source_keys(paths),
            guard
                .get_setting_str("preferred_source")
                .ok()
                .flatten()
                .unwrap_or_else(|| "auto".into()),
        )
    };

    let req_depots = install::required_macos_depots(paths, appid);
    if let Ok(fetched) = sources::fetch_game(
        client,
        appid,
        Some(&pref),
        &keys,
        true,
        Some(&missing_gids),
        if req_depots.is_empty() {
            None
        } else {
            Some(&req_depots)
        },
    )
    .await
    {
        if !fetched.manifests.is_empty() {
            let _ = install::import_lua(appid, &fetched.lua, &fetched.manifests, paths);
            let _ = manifest::stage_all_manifests(&store_dir, &depotcache_dir);
        }
    }

    set_status(
        db,
        paths,
        appid,
        json!({
            "status": "pending",
            "checked_at": now,
            "next_try_at": now + RETRY_INTERVAL_SECS,
        }),
    );
}

/// Periodic background watcher tick: checks all managed games, updates ready ones if not running,
/// and backs off 30 minutes when manifests are not yet published.
pub async fn background_tick(
    client: &reqwest::Client,
    db: &Mutex<Database>,
    paths: &MacLuaPaths,
) {
    let auto_up = db
        .lock()
        .get_setting_bool("auto_update_apps", true)
        .unwrap_or(true);
    if !auto_up {
        return;
    }

    let now = unix_secs();
    let games = steamhook::get_managed_games(db, paths);
    for g in games {
        let aid = g.appid;
        if !g.installed {
            sync_uninstalled_game(client, db, paths, aid, now).await;
            continue;
        }

        let st = get_status(db, aid).unwrap_or_else(|| json!({}));
        if st
            .get("next_try_at")
            .and_then(|v| v.as_i64())
            .is_some_and(|next| next > now)
        {
            continue;
        }

        let info = check_updates(client, db, paths, aid).await;
        if info.get("has_update").and_then(|v| v.as_bool()) != Some(true) {
            set_status(
                db,
                paths,
                aid,
                json!({
                    "status": "ok",
                    "checked_at": now,
                    "current_buildid": info.get("current_buildid").cloned().unwrap_or(Value::Null),
                    "latest_buildid": info.get("latest_buildid").cloned().unwrap_or(Value::Null),
                    "has_update": false,
                    "message": "Updated to latest available version.",
                }),
            );
            continue;
        }

        if info.get("manifest_ready").and_then(|v| v.as_bool()) != Some(true) {
            let attempts = st.get("attempts").and_then(|v| v.as_i64()).unwrap_or(0) + 1;
            let latest = info
                .get("latest_buildid")
                .and_then(|v| v.as_u64())
                .map(|b| b.to_string())
                .unwrap_or_else(|| "latest".into());
            set_status(
                db,
                paths,
                aid,
                json!({
                    "status": "pending",
                    "checked_at": now,
                    "current_buildid": info.get("current_buildid").cloned().unwrap_or(Value::Null),
                    "latest_buildid": info.get("latest_buildid").cloned().unwrap_or(Value::Null),
                    "has_update": true,
                    "attempts": attempts,
                    "next_try_at": now + RETRY_INTERVAL_SECS,
                    "message": format!("Update to build {latest} is not yet available on sources: MacLua will retry automatically."),
                }),
            );
            continue;
        }

        let running = steamhook::running_managed_appids(paths);
        if running.contains(&aid) {
            set_status(
                db,
                paths,
                aid,
                json!({
                    "status": "pending",
                    "checked_at": now,
                    "current_buildid": info.get("current_buildid").cloned().unwrap_or(Value::Null),
                    "latest_buildid": info.get("latest_buildid").cloned().unwrap_or(Value::Null),
                    "has_update": true,
                    "next_try_at": now + RETRY_INTERVAL_SECS,
                    "message": "Game is currently running: update deferred.",
                }),
            );
            continue;
        }

        let _ = apply_locked(client, db, paths, aid, Some(st)).await;
    }
}
