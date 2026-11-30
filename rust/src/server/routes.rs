//! HTTP REST and SSE route handlers for the MacLua bridge daemon.
//!
//! Zero `.unwrap()` on locks or request parsing; blocking FS/SQLite operations
//! avoid stalling the async runtime.

use std::collections::HashSet;
use std::convert::Infallible;
use std::fs;
use std::sync::Arc;
use std::time::Duration;

use axum::{
    extract::{Path as AxumPath, Query, State},
    http::{header, HeaderValue, StatusCode},
    response::{
        sse::{Event, KeepAlive, Sse},
        IntoResponse, Json,
    },
};
use futures_util::stream::Stream;
use parking_lot::Mutex;
use serde::Deserialize;
use serde_json::{json, Map, Value};
use sha2::Digest;

use crate::engine::{
    appinfo, catalog, collections, depotkeys, ensure, install, lua, notproton,
    queue::DownloadQueue, sources, steamhook, updates,
};
use crate::storage::db::Database;
use crate::util::paths::MacLuaPaths;

pub struct AppState {
    pub db: Arc<Mutex<Database>>,
    pub http_client: reqwest::Client,
    pub paths: MacLuaPaths,
    pub queue: Arc<DownloadQueue>,
    pub token: Arc<String>,
}

#[derive(Debug, Deserialize)]
pub struct SearchQuery {
    #[serde(default)]
    pub q: String,
}

#[derive(Debug, Deserialize)]
pub struct SortQuery {
    #[serde(default = "default_sort")]
    pub sort: String,
}

fn default_sort() -> String {
    "popular".into()
}

#[derive(Debug, Deserialize)]
pub struct AppIdPayload {
    pub appid: Option<u32>,
}

#[derive(Debug, Deserialize)]
pub struct AddGamePayload {
    pub appid: Option<u32>,
    pub source: Option<String>,
    pub name: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct CollectionAddPayload {
    pub id: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct NotProtonConfigurePayload {
    pub appid: Option<u32>,
    pub tool: Option<String>,
    pub prefer_fex: Option<bool>,
    pub install_if_missing: Option<bool>,
}

#[derive(Debug, Deserialize)]
pub struct NotProtonOpenPayload {
    pub target: Option<String>,
}

const ICON_BYTES: &[u8] = include_bytes!("../../../assets/maclua_icon.png");

// GET /health
pub async fn health() -> impl IntoResponse {
    Json(json!({
        "ok": true,
        "version": env!("CARGO_PKG_VERSION"),
    }))
}

// GET /icon (serves raw PNG matching legacy bridge + Steam UI)
pub async fn get_icon() -> impl IntoResponse {
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, HeaderValue::from_static("image/png")),
            (
                header::CACHE_CONTROL,
                HeaderValue::from_static("public, max-age=86400"),
            ),
        ],
        ICON_BYTES,
    )
}

// GET /status
pub async fn status(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let paths = state.paths.clone();
    let (roots, depots_len) = tokio::task::spawn_blocking(move || {
        let roots = ensure::root_games(&paths);
        let (_, depots) = ensure::managed_sets(&paths);
        (roots, depots.len())
    })
    .await
    .unwrap_or_default();

    Json(json!({
        "ok": true,
        "apps": roots,
        "depots": depots_len,
    }))
}

// GET /settings
pub async fn get_settings(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let res = state.db.lock().get_all_settings();
    match res {
        Ok(mut s) => {
            let keys = state.db.lock().resolve_source_keys(&state.paths);
            if let Some(obj) = s.as_object_mut() {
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
                if obj
                    .get("morrenus_base_url")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .is_empty()
                {
                    obj.insert(
                        "morrenus_base_url".into(),
                        Value::String(
                            keys.morrenus_base_url
                                .unwrap_or_else(|| sources::MORRENUS_DEFAULT_BASE.into()),
                        ),
                    );
                }
            }
            Json(s).into_response()
        }
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"error": e.to_string()})),
        )
            .into_response(),
    }
}

// POST /settings
pub async fn update_settings(
    State(state): State<Arc<AppState>>,
    Json(payload): Json<Map<String, Value>>,
) -> impl IntoResponse {
    {
        let db = state.db.lock();
        for (k, v) in &payload {
            if k == "hubcap_key" {
                if let Some(s) = v.as_str() {
                    if s.trim().is_empty() {
                        let _ = db.clear_hubcap_key(&state.paths);
                    } else {
                        let _ = db.save_hubcap_key(&state.paths, s);
                    }
                }
            } else if k == "morrenus_key" {
                if let Some(s) = v.as_str() {
                    if s.trim().is_empty() {
                        let _ = db.clear_morrenus_key(&state.paths);
                    } else {
                        let _ = db.save_morrenus_key(&state.paths, s);
                    }
                }
            } else if k == "morrenus_base_url" {
                if let Some(s) = v.as_str() {
                    let clean =
                        sources::normalize_api_base(Some(s), sources::MORRENUS_DEFAULT_BASE);
                    let _ = db.set_setting_value(k, &Value::String(clean));
                }
            } else {
                let _ = db.set_setting_value(k, v);
            }
        }
    }

    let all = state.db.lock().get_all_settings();
    match all {
        Ok(s) => Json(json!({"ok": true, "settings": s})).into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"error": e.to_string()})),
        )
            .into_response(),
    }
}

// GET /search?q=...
pub async fn search(
    State(state): State<Arc<AppState>>,
    Query(query): Query<SearchQuery>,
) -> impl IntoResponse {
    let q = query.q.trim();
    if q.is_empty() {
        return Json(json!({ "results": [] }));
    }

    match catalog::search_catalog(&state.http_client, q, Some(&state.paths), Some(&state.db)).await
    {
        Ok(hits) => Json(json!({ "results": hits })),
        Err(e) => Json(json!({ "error": e.to_string(), "results": [] })),
    }
}

// GET /library
pub async fn library(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let managed = steamhook::get_managed_games(&state.db, &state.paths);
    let mut games = Vec::with_capacity(managed.len());

    for g in managed {
        let mut up_status = if g.installed {
            updates::get_status(&state.db, g.appid)
        } else {
            None
        };
        if g.installed && up_status.is_none() {
            let chk = updates::check_updates(&state.http_client, &state.db, &state.paths, g.appid).await;
            let has_up = chk
                .get("has_update")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs() as i64;
            let entry = json!({
                "status": if has_up { "pending" } else { "ok" },
                "checked_at": now,
                "current_buildid": chk.get("current_buildid").cloned().unwrap_or(Value::Null),
                "latest_buildid": chk.get("latest_buildid").cloned().unwrap_or(Value::Null),
                "has_update": has_up,
                "message": if has_up { "Update available." } else { "Updated to latest version available." },
            });
            up_status = Some(updates::set_status(&state.db, &state.paths, g.appid, entry));
        }

        let platform = install::analyze_app_platform(&state.paths, g.appid, None, None);
        let warning =
            install::format_missing_macos_keys_warning(g.appid, &platform.missing_macos_keys);

        games.push(json!({
            "appid": g.appid,
            "name": g.name,
            "installed": g.installed,
            "update": up_status,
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

    Json(json!({ "games": games }))
}

// GET /update-status
pub async fn update_status(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    Json(json!({
        "ok": true,
        "status": updates::load_all_status(&state.db),
    }))
}

// GET /game/:id
pub async fn game_details(
    State(state): State<Arc<AppState>>,
    AxumPath(appid): AxumPath<u32>,
) -> impl IntoResponse {
    let installed = install::is_game_installed(state.paths.steamapps_dir(), appid);
    let managed = state
        .paths
        .stplug_in_dir()
        .join(format!("{appid}.lua"))
        .is_file();
    let name = catalog::resolve_name(&state.http_client, appid, Some(&state.paths), Some(&state.db))
        .await
        .unwrap_or_else(|| format!("Game {appid}"));

    let (fix_list, snapshots_len) = {
        let db = state.db.lock();
        let fixes = db.get_fixes(Some(appid)).unwrap_or_default();
        let snaps = db.list_vault_snapshots(Some(appid)).unwrap_or_default();
        (fixes, snaps.len())
    };

    let platform = install::analyze_app_platform(&state.paths, appid, None, None);
    let warning =
        install::format_missing_macos_keys_warning(appid, &platform.missing_macos_keys);

    Json(json!({
        "appid": appid,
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
        "fixes": fix_list,
        "vault_snapshots": snapshots_len,
        "cover": catalog::cover_url(appid),
    }))
}

/// Builds a LuaTools-style depot list for an AppID.
pub async fn build_game_depots(
    client: &reqwest::Client,
    db: &Mutex<Database>,
    paths: &MacLuaPaths,
    appid: u32,
) -> Value {
    let lua_path = paths.stplug_in_dir().join(format!("{appid}.lua"));
    let parsed_lua = fs::read_to_string(&lua_path)
        .map(|s| lua::parse_lua(&s))
        .unwrap_or_default();

    let ai_reader = appinfo::open_cached(paths.appinfo_path()).ok();
    let app_oslist = ai_reader
        .as_ref()
        .and_then(|r| r.get_config(appid))
        .and_then(|c| c.oslist);
    let app_depots = ai_reader
        .as_ref()
        .and_then(|r| r.get_depots(appid).ok())
        .unwrap_or_default();
    let by_id: std::collections::HashMap<u32, appinfo::AppDepotInfo> =
        app_depots.into_iter().map(|d| (d.id, d)).collect();

    let mut all_ids: HashSet<u32> = HashSet::new();
    all_ids.extend(parsed_lua.keys.keys().copied());
    all_ids.extend(parsed_lua.manifests.keys().copied());
    all_ids.extend(by_id.keys().copied());
    all_ids.remove(&appid);

    let all_keys = depotkeys::collect_keys(paths.stplug_in_dir());
    let store_dir = paths.sls_manifests_dir();
    let depotcache_dir = paths.depotcache_dir();

    let mut sorted_ids: Vec<u32> = all_ids.into_iter().collect();
    sorted_ids.sort_unstable();

    let mut depot_list = Vec::with_capacity(sorted_ids.len());
    for did in sorted_ids {
        let info = by_id.get(&did);
        let os_target = info
            .and_then(|i| i.oslist.as_deref())
            .filter(|s| !s.is_empty())
            .or_else(|| app_oslist.as_deref().filter(|s| !s.is_empty()))
            .map(String::from)
            .unwrap_or_else(|| {
                if info.is_some_and(|i| i.shared) {
                    "all".into()
                } else {
                    "content".into()
                }
            });
        let gid = parsed_lua
            .manifests
            .get(&did)
            .cloned()
            .or_else(|| info.and_then(|i| i.gid.clone()));
        let size = info.and_then(|i| i.size).unwrap_or(0);
        let has_key = parsed_lua.keys.contains_key(&did) || all_keys.contains_key(&did);
        let has_manifest = gid.as_deref().is_some_and(|g| {
            let fname = format!("{did}_{g}.manifest");
            store_dir.join(&fname).is_file() || depotcache_dir.join(&fname).is_file()
        });
        let name = catalog::resolve_name_local(did, Some(paths), Some(db))
            .unwrap_or_else(|| format!("Depot {did}"));
        let is_dlc = appinfo::open_cached(paths.appinfo_path())
            .ok()
            .and_then(|r| r.get_parent(did))
            .is_some_and(|p| p == appid);

        let size_str = if size > 0 {
            format!("{:.1} MB", (size as f64) / 1e6)
        } else {
            "-".into()
        };

        depot_list.push(json!({
            "depot_id": did,
            "name": name,
            "os": os_target,
            "gid": gid.unwrap_or_else(|| "-".into()),
            "size": size,
            "size_str": size_str,
            "has_key": has_key,
            "has_manifest": has_manifest,
            "is_dlc": is_dlc,
        }));
    }

    let app_name = catalog::resolve_name(client, appid, Some(paths), Some(db))
        .await
        .unwrap_or_else(|| format!("Game {appid}"));

    json!({
        "appid": appid,
        "name": app_name,
        "depots_count": depot_list.len(),
        "depots": depot_list,
    })
}

// GET /depots/:id
pub async fn depots_for_game(
    State(state): State<Arc<AppState>>,
    AxumPath(appid): AxumPath<u32>,
) -> impl IntoResponse {
    Json(build_game_depots(&state.http_client, &state.db, &state.paths, appid).await)
}

// GET /depots
pub async fn all_depots(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let roots = ensure::root_games(&state.paths);
    let mut res = Vec::with_capacity(roots.len());
    for aid in roots {
        res.push(build_game_depots(&state.http_client, &state.db, &state.paths, aid).await);
    }
    Json(json!({ "games_depots": res }))
}

// GET /queue
pub async fn queue_status(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    Json(state.queue.get_status())
}

// POST /install
pub async fn install_enqueue(
    State(state): State<Arc<AppState>>,
    Json(payload): Json<AppIdPayload>,
) -> impl IntoResponse {
    let Some(aid) = payload.appid.filter(|&a| a > 0) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "Missing appid"})),
        )
            .into_response();
    };
    let name = catalog::resolve_name(&state.http_client, aid, Some(&state.paths), Some(&state.db))
        .await;
    let added = state.queue.enqueue(aid, name);
    Json(json!({ "ok": added, "appid": aid })).into_response()
}

// POST /cancel
pub async fn cancel_download(
    State(state): State<Arc<AppState>>,
    Json(payload): Json<AppIdPayload>,
) -> impl IntoResponse {
    let Some(aid) = payload.appid.filter(|&a| a > 0) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "Missing appid"})),
        )
            .into_response();
    };
    state.queue.cancel(aid);
    Json(json!({ "ok": true, "appid": aid, "cancelled": aid })).into_response()
}

// POST /remove
pub async fn remove_game(
    State(state): State<Arc<AppState>>,
    Json(payload): Json<AppIdPayload>,
) -> impl IntoResponse {
    let Some(aid) = payload.appid.filter(|&a| a > 0) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "Missing appid"})),
        )
            .into_response();
    };

    let parent_id =
        catalog::resolve_parent(&state.http_client, aid, Some(&state.paths), Some(&state.db))
            .await;
    let target_id = parent_id.unwrap_or(aid);

    let lua_file = state.paths.stplug_in_dir().join(format!("{target_id}.lua"));
    let _ = fs::remove_file(&lua_file);

    if !install::is_game_installed(state.paths.steamapps_dir(), target_id) {
        let _ = fs::remove_file(state.paths.appmanifest_path(target_id));
    }

    let auto_up = state
        .db
        .lock()
        .get_setting_bool("auto_update_apps", true)
        .unwrap_or(true);
    let paths_c = state.paths.clone();
    let _ = tokio::task::spawn_blocking(move || ensure::ensure(&paths_c, auto_up)).await;

    steamhook::remove_from_steam_library(&state.http_client, target_id).await;
    let _ = steamhook::sync_library_in_steam(&state.http_client, &state.db, &state.paths).await;

    let name = catalog::resolve_name_local(target_id, Some(&state.paths), Some(&state.db))
        .unwrap_or_else(|| format!("App {target_id}"));
    Json(json!({
        "ok": true,
        "appid": target_id,
        "message": format!("{name} removed from MacLua"),
    }))
    .into_response()
}

// GET /events (Server-Sent Events backed by DownloadQueue broadcast + periodic snapshot)
pub async fn sse_events(
    State(state): State<Arc<AppState>>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let rx = state.queue.subscribe();
    let q = Arc::clone(&state.queue);

    let stream = futures_util::stream::unfold(
        (true, tokio::time::interval(Duration::from_secs(1))),
        move |(first, mut tick)| {
            let q = Arc::clone(&q);
            let mut rx_opt = None;
            if !first {
                rx_opt = Some(rx.resubscribe());
            }
            async move {
                if first {
                    let snap = q.get_status();
                    return Some((
                        Ok(Event::default().data(snap.to_string())),
                        (false, tick),
                    ));
                }
                let data = if let Some(mut sub) = rx_opt {
                    tokio::select! {
                        Ok(v) = sub.recv() => v,
                        _ = tick.tick() => q.get_status(),
                    }
                } else {
                    tick.tick().await;
                    q.get_status()
                };
                Some((Ok(Event::default().data(data.to_string())), (false, tick)))
            }
        },
    );

    Sse::new(stream).keep_alive(KeepAlive::default())
}

// GET /api-list
pub async fn api_list() -> impl IntoResponse {
    Json(json!({
        "ok": true,
        "success": true,
        "sources": [
            { "id": "auto", "name": "Auto Smart (Versione più recente: Sushi + Ryuu + Hubcap + Morrenus)", "requires_key": false },
            { "id": "sushi", "name": "Sushi (GitHub Raw - Gratuito / Windows)", "requires_key": false },
            { "id": "ryuu", "name": "Ryuu (Database Pubblico - Gratuito)", "requires_key": false },
            { "id": "hubcap", "name": "Hubcap (hubcapmanifest.com - Chiave Hubcap)", "requires_key": true },
            { "id": "morrenus", "name": "Morrenus (manifest.morrenus.xyz - Chiave Morrenus)", "requires_key": true }
        ],
        "apis": [
            { "name": "auto", "display_name": "Auto Smart (Versione più recente - Consigliato)", "needs_key": false },
            { "name": "sushi", "display_name": "Sushi (GitHub / Gratuito)", "needs_key": false },
            { "name": "ryuu", "display_name": "Ryuu (Manifest DB / Gratuito)", "needs_key": false },
            { "name": "hubcap", "display_name": "Hubcap (Richiede API Key Hubcap)", "needs_key": true },
            { "name": "morrenus", "display_name": "Morrenus (Richiede API Key Morrenus)", "needs_key": true }
        ]
    }))
}

// GET /check-sources/:appid
pub async fn check_sources(
    State(state): State<Arc<AppState>>,
    AxumPath(appid): AxumPath<u32>,
) -> impl IntoResponse {
    let keys = state.db.lock().resolve_source_keys(&state.paths);
    let statuses = sources::check_sources(&state.http_client, appid, &keys).await;
    Json(json!({
        "ok": true,
        "success": true,
        "appid": appid,
        "sources": statuses,
    }))
}

// POST /add
pub async fn add_game(
    State(state): State<Arc<AppState>>,
    Json(payload): Json<AddGamePayload>,
) -> impl IntoResponse {
    let Some(aid) = payload.appid.filter(|&a| a > 0) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "error": "AppID non valido"})),
        )
            .into_response();
    };

    let parent_id =
        catalog::resolve_parent(&state.http_client, aid, Some(&state.paths), Some(&state.db))
            .await;
    let target_id = parent_id.unwrap_or(aid);

    let (keys, preferred_source, auto_update, prefer_fex) = {
        let db = state.db.lock();
        let keys = db.resolve_source_keys(&state.paths);
        let src = payload.source.or_else(|| {
            db.get_setting_str("preferred_source")
                .ok()
                .flatten()
                .or_else(|| db.get_setting_str("manifest_source").ok().flatten())
        });
        let au = db.get_setting_bool("auto_update_apps", true).unwrap_or(true);
        let pf = db
            .get_setting_bool("notproton_prefer_fex", false)
            .unwrap_or(false);
        (keys, src, au, pf)
    };

    let target_gids: std::collections::HashMap<u32, String> =
        appinfo::open_cached(state.paths.appinfo_path())
            .ok()
            .and_then(|r| r.get_depots(target_id).ok())
            .unwrap_or_default()
            .into_iter()
            .filter_map(|d| d.gid.filter(|g| !g.is_empty()).map(|g| (d.id, g)))
            .collect();

    let req_depots = install::required_macos_depots(&state.paths, target_id);
    match sources::fetch_game(
        &state.http_client,
        target_id,
        preferred_source.as_deref(),
        &keys,
        auto_update,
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
        Ok(extracted) => {
            if let Err(e) =
                install::import_lua(target_id, &extracted.lua, &extracted.manifests, &state.paths)
            {
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!({"ok": false, "error": format!("Importazione fallita: {e}")})),
                )
                    .into_response();
            }

            let paths_c = state.paths.clone();
            let ensure_res =
                tokio::task::spawn_blocking(move || ensure::ensure(&paths_c, auto_update)).await;
            let synced_keys = match ensure_res {
                Ok(Ok(rep)) => rep.depot_keys_synced,
                Ok(Err(e)) => {
                    return (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        Json(json!({"ok": false, "error": format!("Sincronizzazione licenze fallita: {e}")})),
                    )
                        .into_response();
                }
                Err(_) => 0,
            };

            let hash = format!("{:x}", sha2::Sha256::digest(extracted.lua.as_bytes()));
            let _ = state.db.lock().save_vault_snapshot(
                target_id,
                &hash,
                extracted.lua.len(),
                Some("Aggiunto via Steam UI / API"),
                &extracted.lua,
            );

            let win_hint = sources::detect_windows_manifest_from_blobs(&extracted.manifests);
            let platform = install::analyze_app_platform(&state.paths, target_id, None, win_hint);
            let warning = install::format_missing_macos_keys_warning(
                target_id,
                &platform.missing_macos_keys,
            );

            let np_status = if platform.is_windows_manifest {
                let p_c = state.paths.clone();
                tokio::task::spawn_blocking(move || notproton::detect_status(&p_c, prefer_fex))
                    .await
                    .ok()
            } else {
                None
            };

            let game_name = payload.name.unwrap_or_else(|| {
                catalog::resolve_name_local(target_id, Some(&state.paths), Some(&state.db))
                    .unwrap_or_else(|| format!("Game {target_id}"))
            });

            let _ = steamhook::sync_library_in_steam(&state.http_client, &state.db, &state.paths)
                .await;

            Json(json!({
                "ok": true,
                "success": true,
                "appid": target_id,
                "name": game_name,
                "dlc_resolved": parent_id.is_some_and(|p| p != aid),
                "source": extracted.source,
                "winning_source": extracted.winning_source,
                "newest_creation_time": extracted.newest_creation_time,
                "checked_sources": extracted.checked_sources,
                "manifests_count": extracted.manifests.len(),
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
                "message": warning.clone().unwrap_or_else(|| format!("Added {} ({}) with all DLCs included.", target_id, extracted.source)),
            }))
            .into_response()
        }
        Err(e) => (
            StatusCode::NOT_FOUND,
            Json(json!({
                "ok": false,
                "error": format!("Impossibile reperire i file per {target_id}: {e}"),
            })),
        )
            .into_response(),
    }
}

// POST /update
pub async fn trigger_update(
    State(state): State<Arc<AppState>>,
    Json(payload): Json<AppIdPayload>,
) -> impl IntoResponse {
    let Some(aid) = payload.appid.filter(|&a| a > 0) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "Missing appid"})),
        )
            .into_response();
    };
    let resp = updates::request_update_background(
        state.http_client.clone(),
        Arc::clone(&state.db),
        state.paths.clone(),
        aid,
    );
    Json(resp).into_response()
}

// POST /update-check
pub async fn check_game_update(
    State(state): State<Arc<AppState>>,
    Json(payload): Json<AppIdPayload>,
) -> impl IntoResponse {
    let Some(aid) = payload.appid.filter(|&a| a > 0) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "Missing appid"})),
        )
            .into_response();
    };
    let info =
        updates::check_updates(&state.http_client, &state.db, &state.paths, aid).await;
    Json(info).into_response()
}

// POST /restart-steam
pub async fn restart_steam(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let auto_up = state
        .db
        .lock()
        .get_setting_bool("auto_update_apps", true)
        .unwrap_or(true);
    Json(steamhook::restart_steam(&state.paths, auto_up).await)
}

// POST /cleanup-manifests
pub async fn cleanup_manifests(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let auto_up = state
        .db
        .lock()
        .get_setting_bool("auto_update_apps", true)
        .unwrap_or(true);
    let paths_c = state.paths.clone();
    let (cleaned, reconciled) = tokio::task::spawn_blocking(move || {
        let c = install::cleanup_broken_appmanifests(paths_c.steamapps_dir());
        let r = install::reconcile_installed_appmanifests(&paths_c, auto_up);
        (c, r)
    })
    .await
    .unwrap_or_default();

    let _ = steamhook::sync_library_in_steam(&state.http_client, &state.db, &state.paths).await;
    Json(json!({
        "ok": true,
        "success": true,
        "cleaned": cleaned,
        "cleaned_appids": cleaned,
        "reconciled": reconciled,
        "count": cleaned.len() + reconciled.len(),
    }))
}

// GET /collections
pub async fn list_collections(
    State(state): State<Arc<AppState>>,
    Query(query): Query<SortQuery>,
) -> impl IntoResponse {
    Json(collections::fetch_collections(&state.http_client, &state.paths, &query.sort).await)
}

// GET /collections/:slug
pub async fn collection_details(
    State(state): State<Arc<AppState>>,
    AxumPath(slug): AxumPath<String>,
) -> impl IntoResponse {
    Json(collections::fetch_collection_details(&state.http_client, &state.paths, &slug).await)
}

// POST /collections/add
pub async fn collection_add(
    State(state): State<Arc<AppState>>,
    Json(payload): Json<CollectionAddPayload>,
) -> impl IntoResponse {
    let Some(slug) = payload.id.filter(|s| !s.trim().is_empty()) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "Collection id required"})),
        )
            .into_response();
    };
    let details =
        collections::fetch_collection_details(&state.http_client, &state.paths, &slug).await;
    let mut enqueued = Vec::new();
    for a in details.apps {
        let target = catalog::resolve_parent(
            &state.http_client,
            a,
            Some(&state.paths),
            Some(&state.db),
        )
        .await
        .unwrap_or(a);
        let name =
            catalog::resolve_name(&state.http_client, target, Some(&state.paths), Some(&state.db))
                .await;
        if state.queue.enqueue(target, name) {
            enqueued.push(target);
        }
    }
    Json(json!({
        "ok": true,
        "collection": slug,
        "enqueued": enqueued,
    }))
    .into_response()
}

// GET /notproton/status
pub async fn notproton_status(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let prefer_fex = state
        .db
        .lock()
        .get_setting_bool("notproton_prefer_fex", false)
        .unwrap_or(false);
    let paths_c = state.paths.clone();
    match tokio::task::spawn_blocking(move || notproton::detect_status(&paths_c, prefer_fex)).await
    {
        Ok(st) => Json(json!({ "ok": true, "status": st })).into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": e.to_string() })),
        )
            .into_response(),
    }
}

// POST /notproton/install
pub async fn notproton_install(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    match notproton::install_notproton(&state.http_client, &state.paths, true).await {
        Ok(rep) => Json(serde_json::to_value(rep).unwrap_or_else(|_| json!({"ok": true})))
            .into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": e.to_string() })),
        )
            .into_response(),
    }
}

// POST /notproton/configure
pub async fn notproton_configure(
    State(state): State<Arc<AppState>>,
    Json(payload): Json<NotProtonConfigurePayload>,
) -> impl IntoResponse {
    let Some(aid) = payload.appid.filter(|&a| a > 0) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": "AppID non valido" })),
        )
            .into_response();
    };

    let prefer_fex = payload.prefer_fex.unwrap_or_else(|| {
        state
            .db
            .lock()
            .get_setting_bool("notproton_prefer_fex", false)
            .unwrap_or(false)
    });

    let mut installed_now = false;
    if payload.install_if_missing.unwrap_or(false) {
        let p_check = state.paths.clone();
        let st =
            tokio::task::spawn_blocking(move || notproton::detect_status(&p_check, prefer_fex))
                .await
                .ok();
        if st.is_some_and(|s| !s.notproton_installed) {
            if let Ok(inst) =
                notproton::install_notproton(&state.http_client, &state.paths, true).await
            {
                installed_now = !inst.already_installed;
            }
        }
    }

    let paths_c = state.paths.clone();
    let tool = payload.tool.clone();
    let res = tokio::task::spawn_blocking(move || {
        notproton::configure_game_compat(&paths_c, aid, tool.as_deref(), prefer_fex)
    })
    .await;

    match res {
        Ok(Ok(rep)) => {
            let _ = state.db.lock().record_fix(
                aid,
                "notproton_compat",
                &json!({
                    "tool": rep.tool_name,
                    "flavor": rep.flavor,
                    "installed_now": installed_now,
                }),
            );
            let mut val = serde_json::to_value(rep).unwrap_or_else(|_| json!({"ok": true}));
            if let Some(obj) = val.as_object_mut() {
                obj.insert("installed_now".into(), Value::Bool(installed_now));
            }
            Json(val).into_response()
        }
        Ok(Err(e)) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": e.to_string() })),
        )
            .into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": e.to_string() })),
        )
            .into_response(),
    }
}

// POST /notproton/open
pub async fn notproton_open(
    State(state): State<Arc<AppState>>,
    Json(payload): Json<NotProtonOpenPayload>,
) -> impl IntoResponse {
    let target = payload
        .target
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("app");

    if target.eq_ignore_ascii_case("app") {
        let p_c = state.paths.clone();
        let st = tokio::task::spawn_blocking(move || notproton::detect_status(&p_c, false))
            .await
            .ok();
        if let Some(app_path) = st.and_then(|s| s.notproton_app_path) {
            let ok = notproton::launch_notproton(Some(&app_path));
            return Json(json!({ "ok": ok, "opened": app_path })).into_response();
        }
        let opened = notproton::open_known_url("notproton");
        return Json(json!({ "ok": opened.is_some(), "url": opened })).into_response();
    }

    match notproton::open_known_url(target) {
        Some(url) => Json(json!({ "ok": true, "url": url })).into_response(),
        None => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": format!("Target non supportato: {target}") })),
        )
            .into_response(),
    }
}
