//! Axum web application setup and background daemon loops for MacLua.
//!
//! Spawns two cooperative async tasks alongside the localhost HTTP bridge:
//! 1. Tab RPC + Steam UI injector loop (adaptive 150ms when CEF is open, 1s idle backoff).
//! 2. License sentinel + library sync + stale-license guard + periodic update watcher.

use std::fs;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use axum::{
    middleware,
    routing::{get, post},
    Router,
};
use parking_lot::Mutex;
use tokio::net::TcpListener;

use crate::engine::{depotkeys, ensure, license, queue::DownloadQueue, steamhook, updates};
use crate::server::auth::{auth_middleware, cors_layer, get_or_create_token};
use crate::server::cdp;
use crate::server::routes::{self, AppState};
use crate::storage::db::Database;
use crate::util::paths::MacLuaPaths;

pub fn build_app(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/health", get(routes::health))
        .route("/icon", get(routes::get_icon))
        .route("/status", get(routes::status))
        .route(
            "/settings",
            get(routes::get_settings).post(routes::update_settings),
        )
        .route("/search", get(routes::search))
        .route("/library", get(routes::library))
        .route("/update-status", get(routes::update_status))
        .route("/game/:id", get(routes::game_details))
        .route("/depots", get(routes::all_depots))
        .route("/depots/:id", get(routes::depots_for_game))
        .route("/api-list", get(routes::api_list))
        .route("/check-sources/:appid", get(routes::check_sources))
        .route("/collections", get(routes::list_collections))
        .route("/collections/:slug", get(routes::collection_details))
        .route("/collections/add", post(routes::collection_add))
        .route("/add", post(routes::add_game))
        .route("/update", post(routes::trigger_update))
        .route("/update-check", post(routes::check_game_update))
        .route("/install", post(routes::install_enqueue))
        .route("/restart-steam", post(routes::restart_steam))
        .route("/cleanup-manifests", post(routes::cleanup_manifests))
        .route("/queue", get(routes::queue_status))
        .route("/cancel", post(routes::cancel_download))
        .route("/remove", post(routes::remove_game))
        .route("/notproton/status", get(routes::notproton_status))
        .route("/notproton/install", post(routes::notproton_install))
        .route("/notproton/configure", post(routes::notproton_configure))
        .route("/notproton/open", post(routes::notproton_open))
        .route("/events", get(routes::sse_events))
        .layer(middleware::from_fn_with_state(
            Arc::clone(&state),
            auth_middleware,
        ))
        .layer(cors_layer())
        .with_state(state)
}

fn spawn_background_daemons(state: Arc<AppState>) {
    // 1. Adaptive Tab RPC + UI Injector task
    let rpc_state = Arc::clone(&state);
    tokio::spawn(async move {
        loop {
            if cdp::is_cdp_available(Duration::from_millis(100)).await {
                let _ = steamhook::inject_and_drain_tabs(
                    &rpc_state.http_client,
                    &rpc_state.db,
                    &rpc_state.paths,
                    &rpc_state.queue,
                    false,
                )
                .await;
                tokio::time::sleep(Duration::from_millis(150)).await;
            } else {
                // Save CPU/battery when Steam CEF is not open
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
        }
    });

    // 2. License sentinel + library sync + stale license guard + update watcher
    let sent_state = Arc::clone(&state);
    tokio::spawn(async move {
        let initial_auto_up = sent_state
            .db
            .lock()
            .get_setting_bool("auto_update_apps", true)
            .unwrap_or(true);
        let init_paths = sent_state.paths.clone();
        let _ = tokio::task::spawn_blocking(move || ensure::ensure(&init_paths, initial_auto_up))
            .await;

        let stale_state = Mutex::new(steamhook::StaleLicenseState::default());
        let mut tick: u64 = 0;
        let mut last_pkginfo_mtime: Option<SystemTime> = None;
        let mut last_config_vdf_mtime: Option<SystemTime> = None;
        let mut last_library_sync: Option<Instant> = None;
        let pkginfo = sent_state.paths.packageinfo_path();
        let config_vdf = sent_state.paths.config_vdf_path();

        loop {
            let now = Instant::now();

            // 2a. License + config.vdf decryption key sentinel:
            // monitor BOTH packageinfo.vdf and config.vdf so if Steam strips
            // licenses or depot decryption keys on exit/update, MacLua heals them immediately.
            let cur_pkg_mtime = fs::metadata(&pkginfo).and_then(|m| m.modified()).ok();
            let cur_cfg_mtime = fs::metadata(&config_vdf).and_then(|m| m.modified()).ok();
            let files_changed =
                cur_pkg_mtime != last_pkginfo_mtime || cur_cfg_mtime != last_config_vdf_mtime;

            if (cur_pkg_mtime.is_some() || cur_cfg_mtime.is_some())
                && (files_changed || tick.is_multiple_of(20))
            {
                last_pkginfo_mtime = cur_pkg_mtime;
                last_config_vdf_mtime = cur_cfg_mtime;
                let paths_c = sent_state.paths.clone();
                let auto_up = sent_state
                    .db
                    .lock()
                    .get_setting_bool("auto_update_apps", true)
                    .unwrap_or(true);
                let healed = tokio::task::spawn_blocking(move || {
                    let (appids, depots) = ensure::managed_sets(&paths_c);
                    let pkg = paths_c.packageinfo_path();
                    let needs_pkg_heal = if pkg.is_file() {
                        match license::check_missing(&pkg, &appids, &depots) {
                            Ok((m_app, m_dep)) => !m_app.is_empty() || !m_dep.is_empty(),
                            Err(_) => false,
                        }
                    } else {
                        false
                    };
                    let missing_forge =
                        pkg.is_file() && !appids.is_empty() && !license::has_forged_package(&pkg);

                    // Check if Steam dropped any managed depot decryption key from config.vdf
                    let cfg = paths_c.config_vdf_path();
                    let missing_cfg_key = if cfg.is_file() {
                        let wanted_keys = depotkeys::collect_keys(paths_c.stplug_in_dir());
                        let have_keys = depotkeys::read_config_vdf_keys(&cfg);
                        wanted_keys
                            .iter()
                            .any(|(dep, (_, hex_key))| {
                                have_keys.get(dep).map(String::as_str) != Some(hex_key.as_str())
                            })
                    } else {
                        false
                    };

                    if needs_pkg_heal || missing_forge || missing_cfg_key {
                        let _ = ensure::ensure(&paths_c, auto_up);
                        true
                    } else {
                        false
                    }
                })
                .await
                .unwrap_or(false);

                if healed {
                    last_pkginfo_mtime = fs::metadata(&pkginfo).and_then(|m| m.modified()).ok();
                    last_config_vdf_mtime =
                        fs::metadata(&config_vdf).and_then(|m| m.modified()).ok();
                    if cdp::is_cdp_available(Duration::from_millis(100)).await {
                        let _ = steamhook::sync_library_in_steam(
                            &sent_state.http_client,
                            &sent_state.db,
                            &sent_state.paths,
                        )
                        .await;
                    }
                }
            }

            // 2b. SharedJSContext library sync (every 10s when CDP is ready)
            let due_sync = tick < 10
                || last_library_sync.is_none_or(|t| now.duration_since(t).as_secs() >= 10);
            if due_sync && cdp::is_cdp_available(Duration::from_millis(100)).await {
                let res = steamhook::sync_library_in_steam(
                    &sent_state.http_client,
                    &sent_state.db,
                    &sent_state.paths,
                )
                .await;
                if res.get("ok").and_then(|v| v.as_bool()) == Some(true) {
                    last_library_sync = Some(now);
                }
            }

            // 2c. Stale license check every 5 minutes (600 ticks * 500ms)
            if tick > 0 && tick.is_multiple_of(600) {
                let _ = steamhook::check_stale_client_licenses(
                    &sent_state.http_client,
                    &sent_state.db,
                    &sent_state.paths,
                    &stale_state,
                )
                .await;
            }

            // 2d. Update watcher every 10 minutes (1200 ticks * 500ms)
            if tick.is_multiple_of(1200) {
                updates::background_tick(&sent_state.http_client, &sent_state.db, &sent_state.paths)
                    .await;
            }

            tick = tick.wrapping_add(1);
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    });
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };

    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut sig) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            sig.recv().await;
        }
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
    tracing::info!("MacLua bridge shutting down cleanly");
}

pub async fn run_server(port: u16) -> Result<(), Box<dyn std::error::Error>> {
    let paths = MacLuaPaths::from_env()?;
    let db = Arc::new(Mutex::new(Database::open_for_paths(&paths)?));
    let token = Arc::new(get_or_create_token(&paths)?);
    let http_client = reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        .pool_max_idle_per_host(8)
        .build()?;
    let queue = DownloadQueue::new(Arc::clone(&db), paths.clone(), http_client.clone());

    let state = Arc::new(AppState {
        db,
        http_client,
        paths,
        queue,
        token,
    });

    spawn_background_daemons(Arc::clone(&state));

    let app = build_app(state);
    let addr = format!("127.0.0.1:{port}");
    let listener = TcpListener::bind(&addr).await?;
    tracing::info!("MacLua native Rust daemon listening on http://{addr}");
    println!("MacLua daemon listening on http://{addr}");

    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await?;
    Ok(())
}
