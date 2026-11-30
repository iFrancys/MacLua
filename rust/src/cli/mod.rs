//! Complete 100% native Rust CLI for `maclua` using `clap` derive.
//!
//! Implements every MacLua subcommand (`search`, `add`, `update`, `verify`, `remove`,
//! `status`, `install`, `ensure`, `doctor`, `config`, `agent`, `bridge`, `steam-hook`,
//! `collections`, `vault`, `fixes`, `depots`, `queue`) with full `--json` output support.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{self, Read};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use clap::{Parser, Subcommand};
use parking_lot::Mutex;
use serde_json::{json, Value};

use crate::engine::{
    agent, appinfo, catalog, collections, ensure, install, license, lua, manifest, notproton,
    queue::DownloadQueue, sources, steamhook,
};
use crate::server::auth::get_or_create_token;
use crate::server::routes::build_game_depots;
use crate::storage::db::Database;
use crate::util::atomic::atomic_write;
use crate::util::paths::MacLuaPaths;

#[derive(Parser, Debug)]
#[command(
    name = "maclua",
    about = "Native 100% Rust Steam manager for macOS (zero binary patching).",
    version = env!("CARGO_PKG_VERSION")
)]
pub struct Cli {
    #[arg(long, global = true, help = "machine-readable JSON output")]
    pub json: bool,

    #[command(subcommand)]
    pub command: Commands,
}

#[derive(Subcommand, Debug)]
pub enum Commands {
    #[command(about = "search Steam appid by name")]
    Search { name: String },

    #[command(about = "import a .lua (local file or remote source)")]
    Add {
        #[arg(long, required = true)]
        appid: u32,
        #[arg(long)]
        lua: Option<PathBuf>,
        #[arg(long)]
        manifest_dir: Option<PathBuf>,
    },

    #[command(about = "download or delta-update game files in-place without reinstalling")]
    Update {
        appid: u32,
        #[arg(short = 'j', long = "jobs", default_value = "8")]
        jobs: usize,
        #[arg(long = "dry-run")]
        dry_run: bool,
        #[arg(long = "windows", help = "download Windows depots (for NotProton / Wine / Kegworks)")]
        windows: bool,
    },

    #[command(about = "verify installed files against depot manifests (Adler-32)")]
    Verify { appid: u32 },

    #[command(about = "remove a managed game, its keys, and rebuild licenses")]
    Remove { appid: u32 },

    #[command(about = "status of licenses and managed games")]
    Status { appid: Option<u32> },

    #[command(about = "open Steam native Install dialog for appid")]
    Install { appid: u32 },

    #[command(about = "reapply licenses, manifests, and depot keys (single-flight)")]
    Ensure,

    #[command(about = "environment and Steam compatibility diagnostics")]
    Doctor,

    #[command(
        about = "manage Hubcap & Morrenus API keys independently (show, set-key, clear-key, set-hubcap-key, set-morrenus-key, clear-hubcap-key, clear-morrenus-key, set-morrenus-url)"
    )]
    Config {
        action: String,
        value: Option<String>,
        #[arg(long, help = "target provider for set-key / clear-key: hubcap or morrenus")]
        provider: Option<String>,
    },

    #[command(
        about = "NotProton & Windows game compatibility helper (status, install, configure, open)"
    )]
    Notproton {
        action: String,
        #[arg(long)]
        appid: Option<u32>,
        #[arg(long)]
        tool: Option<String>,
        #[arg(long, help = "prefer FEX over Rosetta on Apple Silicon macOS 26+")]
        fex: bool,
        #[arg(long, help = "target name for `open` (app, notproton, crossover, kegworks, whisky, heroic, mythic, kaon, neutron)")]
        target: Option<String>,
    },

    #[command(about = "manage login ensure LaunchAgent (install, remove, status)")]
    Agent { action: String },

    #[command(about = "local HTTP bridge server and token (serve, token)")]
    Bridge {
        action: String,
        #[arg(long, default_value = "6767")]
        port: u16,
    },

    #[command(about = "native Steam CEF integration (enable, disable, status, inject, restart)")]
    SteamHook { action: String },

    #[command(about = "community game collections (list, show, add)")]
    Collections {
        action: String,
        slug: Option<String>,
        #[arg(long, default_value = "popular")]
        sort: String,
    },

    #[command(about = "backup and restore lua file snapshots (list, restore)")]
    Vault {
        action: String,
        appid: Option<u32>,
        timestamp: Option<i64>,
    },

    #[command(about = "applied fixes registry (list)")]
    Fixes {
        action: String,
        appid: Option<u32>,
    },

    #[command(about = "depot and build inspector (LuaTools style)")]
    Depots { appid: u32 },

    #[command(about = "download queue inspection (status, cancel)")]
    Queue {
        action: String,
        appid: Option<u32>,
    },
}

fn build_http_client() -> Result<reqwest::Client, reqwest::Error> {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        .pool_max_idle_per_host(8)
        .build()
}

pub async fn run_cli(cli: Cli) -> Result<(), Box<dyn std::error::Error>> {
    let is_json = cli.json;
    let paths = MacLuaPaths::from_env()?;

    match cli.command {
        Commands::Search { name } => {
            let client = build_http_client()?;
            let db = Mutex::new(Database::open_for_paths(&paths)?);
            let hits = catalog::search_catalog(&client, &name, Some(&paths), Some(&db)).await?;
            if is_json {
                println!("{}", serde_json::to_string(&hits)?);
            } else {
                for h in hits {
                    println!("{}\t{}", h.appid, h.name);
                }
            }
        }

        Commands::Add {
            appid,
            lua: lua_file,
            manifest_dir,
        } => {
            let client = build_http_client()?;
            let db = Mutex::new(Database::open_for_paths(&paths)?);
            let mut target_appid = appid;
            let mut is_dlc = false;
            let mut parent_id = None;

            let (lua_text, manifests, source_name, winning_source, checked_sources) = if let Some(lua_path) = lua_file {
                let text = fs::read_to_string(&lua_path)?;
                let mut mfs = HashMap::new();
                if let Some(mdir) = manifest_dir {
                    for entry in fs::read_dir(&mdir)?.flatten() {
                        let p = entry.path();
                        let fname = entry.file_name().to_string_lossy().into_owned();
                        if manifest::valid_manifest_name(&fname) && p.is_file() {
                            if let Ok(blob) = fs::read(&p) {
                                mfs.insert(fname, blob);
                            }
                        }
                    }
                }
                (text, mfs, "local".to_string(), "local".to_string(), Vec::new())
            } else {
                let (keys, pref, auto_up) = {
                    let g = db.lock();
                    (
                        g.resolve_source_keys(&paths),
                        g.get_setting_str("preferred_source")
                            .ok()
                            .flatten()
                            .unwrap_or_else(|| "auto".into()),
                        g.get_setting_bool("auto_update_apps", true).unwrap_or(true),
                    )
                };

                parent_id = catalog::resolve_parent(&client, appid, Some(&paths), Some(&db)).await;
                if let Some(pid) = parent_id {
                    if pid != appid {
                        is_dlc = true;
                        let parent_lua = paths.stplug_in_dir().join(format!("{pid}.lua"));
                        if parent_lua.is_file() {
                            let req_depots = install::required_macos_depots(&paths, pid);
                            if let Ok(fetched) = sources::fetch_game(
                                &client,
                                pid,
                                Some(&pref),
                                &keys,
                                auto_up,
                                None,
                                if req_depots.is_empty() {
                                    None
                                } else {
                                    Some(&req_depots)
                                },
                            )
                            .await
                            {
                                let _ = install::import_lua(
                                    pid,
                                    &fetched.lua,
                                    &fetched.manifests,
                                    &paths,
                                );
                            }
                            let ens = ensure::ensure(&paths, auto_up)?;
                            let msg = format!("Base game {pid} synced with all included DLCs.");
                            if is_json {
                                println!(
                                    "{}",
                                    serde_json::to_string(&json!({
                                        "appid": appid,
                                        "parent_appid": pid,
                                        "dlc": true,
                                        "already_managed": true,
                                        "apps": ens.apps,
                                        "staged": ens.staged,
                                        "keys": ens.keys,
                                        "message": msg,
                                    }))?
                                );
                            } else {
                                println!("{msg}");
                            }
                            return Ok(());
                        }
                        target_appid = pid;
                    }
                }

                if !is_json {
                    if is_dlc {
                        println!(
                            "AppID {appid} is a DLC of {target_appid}: downloading base game and associated DLCs..."
                        );
                    } else {
                        println!("Checking all configured sources for latest version of {target_appid}...");
                    }
                }

                let target_gids: HashMap<u32, String> = appinfo::open_cached(paths.appinfo_path())
                    .ok()
                    .and_then(|r| r.get_depots(target_appid).ok())
                    .unwrap_or_default()
                    .into_iter()
                    .filter_map(|d| d.gid.filter(|g| !g.is_empty()).map(|g| (d.id, g)))
                    .collect();

                let req_depots = install::required_macos_depots(&paths, target_appid);
                let fetched = sources::fetch_game(
                    &client,
                    target_appid,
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
                .await?;
                if !is_json {
                    println!(
                        "lua ok + {} manifests (selected: {}, merged: {})",
                        fetched.manifests.len(),
                        fetched.winning_source,
                        fetched.source
                    );
                }
                (
                    fetched.lua,
                    fetched.manifests,
                    fetched.source,
                    fetched.winning_source,
                    fetched.checked_sources,
                )
            };

            let rep = install::import_lua(target_appid, &lua_text, &manifests, &paths)?;
            let auto_up = db
                .lock()
                .get_setting_bool("auto_update_apps", true)
                .unwrap_or(true);
            let ens = ensure::ensure(&paths, auto_up)?;

            {
                use sha2::Digest;
                let hash = format!("{:x}", sha2::Sha256::digest(lua_text.as_bytes()));
                let _ = db.lock().save_vault_snapshot(
                    target_appid,
                    &hash,
                    lua_text.len(),
                    Some(&format!("CLI add ({source_name})")),
                    &lua_text,
                );
            }

            let win_hint = sources::detect_windows_manifest_from_blobs(&manifests);
            let platform = install::analyze_app_platform(&paths, target_appid, None, win_hint);
            let warning = install::format_missing_macos_keys_warning(
                target_appid,
                &platform.missing_macos_keys,
            );
            let np_status = if platform.is_windows_manifest {
                let pf = db
                    .lock()
                    .get_setting_bool("notproton_prefer_fex", false)
                    .unwrap_or(false);
                Some(notproton::detect_status(&paths, pf))
            } else {
                None
            };

            let msg = if is_dlc {
                format!("Added base game {target_appid} with all included DLCs.")
            } else {
                format!("Imported {target_appid}.")
            };

            if is_json {
                println!(
                    "{}",
                    serde_json::to_string(&json!({
                        "appid": appid,
                        "target_appid": target_appid,
                        "parent_appid": if is_dlc { parent_id } else { None },
                        "dlc": is_dlc,
                        "source": source_name,
                        "winning_source": winning_source,
                        "checked_sources": checked_sources,
                        "lua": rep.lua,
                        "manifests": rep.manifests,
                        "apps": ens.apps,
                        "staged": ens.staged,
                        "keys": ens.keys,
                        "macos_depots": platform.macos_depots,
                        "windows_depots": platform.windows_depots,
                        "missing_macos_keys": platform.missing_macos_keys,
                        "macos_ready": platform.missing_macos_keys.is_empty(),
                        "is_windows_manifest": platform.is_windows_manifest,
                        "effective_platform": platform.effective_platform,
                        "notproton": np_status,
                        "warning": warning,
                        "message": msg,
                    }))?
                );
            } else {
                println!("imported {} + {} manifests", rep.lua, rep.manifests.len());
                println!(
                    "add {target_appid}: licenses ok, {} manifests staged, {} keys",
                    ens.staged.len(),
                    ens.keys
                );
                if platform.is_windows_manifest {
                    eprintln!("AVVISO: stai installando un manifest WINDOWS per app {target_appid}.");
                    if let Some(ref np) = np_status {
                        if np.crossover.installed {
                            eprintln!(
                                "  CrossOver rilevato ({}). Esegui `maclua notproton configure --appid {target_appid}` per configurare NotProton automaticamente ({}).",
                                np.crossover.version.as_deref().unwrap_or("installato"),
                                np.recommended_flavor
                            );
                        } else {
                            eprintln!(
                                "  CrossOver non rilevato (richiesto da NotProton). Alternative gratuite su macOS: Kegworks/Sikarugir, Whisky, Heroic, Mythic (oppure Kaon/Neutron citati in NotProton)."
                            );
                        }
                    }
                }
                if let Some(warn) = warning {
                    eprintln!("WARNING: {warn}");
                } else {
                    println!("Restart Steam (`maclua steam-hook restart`) so Steam loads the new decryption keys, then click Install.");
                }
            }
        }

        Commands::Update {
            appid,
            jobs,
            dry_run,
            windows,
        } => {
            let client = build_http_client()?;
            let db = Mutex::new(Database::open_for_paths(&paths)?);
            let (keys, pref, auto_up) = {
                let g = db.lock();
                (
                    g.resolve_source_keys(&paths),
                    g.get_setting_str("preferred_source")
                        .ok()
                        .flatten()
                        .unwrap_or_else(|| "auto".into()),
                    g.get_setting_bool("auto_update_apps", true).unwrap_or(true),
                )
            };

            let target_gids: HashMap<u32, String> = appinfo::open_cached(paths.appinfo_path())
                .ok()
                .and_then(|r| r.get_depots(appid).ok())
                .unwrap_or_default()
                .into_iter()
                .filter_map(|d| d.gid.filter(|g| !g.is_empty()).map(|g| (d.id, g)))
                .collect();

            let req_depots = if windows {
                Vec::new()
            } else {
                install::required_macos_depots(&paths, appid)
            };
            if let Ok(fetched) = sources::fetch_game(
                &client,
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
            {
                let _ = install::import_lua(appid, &fetched.lua, &fetched.manifests, &paths);
            }

            let _ = ensure::ensure(&paths, auto_up);

            let bytes_acc = Arc::new(AtomicU64::new(0));
            let total_acc = Arc::new(AtomicU64::new(0));
            let last_print = Arc::new(Mutex::new((Instant::now(), 0u64)));

            let total_hook = {
                let total_ref = Arc::clone(&total_acc);
                Arc::new(move |tot: u64| {
                    total_ref.store(tot, Ordering::Relaxed);
                })
            };

            let progress_cb = if dry_run {
                None
            } else {
                let b_ref = Arc::clone(&bytes_acc);
                let t_ref = Arc::clone(&total_acc);
                let lp_ref = Arc::clone(&last_print);
                Some(Arc::new(move |delta: u64| {
                    let cur = b_ref.fetch_add(delta, Ordering::Relaxed) + delta;
                    let mut lp = lp_ref.lock();
                    if lp.0.elapsed() < Duration::from_millis(100)
                        && cur.saturating_sub(lp.1) < 512 * 1024
                    {
                        return;
                    }
                    lp.0 = Instant::now();
                    lp.1 = cur;
                    let tot = t_ref.load(Ordering::Relaxed);
                    let cur_mb = ((cur as f64) / 1e6 * 10.0).round() / 10.0;
                    let tot_mb = if tot > 0 {
                        ((tot as f64) / 1e6 * 10.0).round() / 10.0
                    } else {
                        0.0
                    };
                    if is_json {
                        let pct = if tot > 0 {
                            Some(((100.0 * cur as f64) / tot as f64).round().clamp(0.0, 100.0)
                                as u32)
                        } else {
                            None
                        };
                        println!("{}", json!({"mb": cur_mb, "total": tot_mb, "pct": pct}));
                    } else {
                        use std::io::Write;
                        print!("\r  {cur_mb:.1} / {tot_mb:.1} MB");
                        let _ = io::stdout().flush();
                    }
                }) as crate::engine::fetch::ProgressCallback)
            };

            let platform = if windows {
                install::TargetPlatform::Windows
            } else {
                install::TargetPlatform::Auto
            };
            let out = install::fetch_app_for_platform(
                &client,
                appid,
                &paths,
                platform,
                jobs,
                dry_run,
                None,
                progress_cb,
                Some(total_hook),
            )
            .await?;

            if !dry_run {
                install::reconcile_installed_appmanifests(&paths, auto_up);
                if crate::server::cdp::is_cdp_available(Duration::from_millis(120)).await {
                    let _ = steamhook::sync_library_in_steam(&client, &db, &paths).await;
                }
            }

            if is_json {
                println!(
                    "{}",
                    serde_json::to_string(&json!({
                        "appid": appid,
                        "depots": out.depots,
                        "files": out.files,
                        "bytes": out.bytes,
                        "out": out.out,
                    }))?
                );
            } else {
                println!(
                    "\nupdate {appid}: {} depots, {} files, {:.1} MB -> {}",
                    out.depots.len(),
                    out.files,
                    (out.bytes as f64) / 1e6,
                    out.out
                );
                if !dry_run {
                    println!("Restart Steam (or verify file integrity) and click Play.");
                }
            }
        }

        Commands::Verify { appid } => {
            let bad = install::verify_app(appid, &paths)?;
            if is_json {
                println!(
                    "{}",
                    serde_json::to_string(&json!({ "appid": appid, "bad": bad }))?
                );
            } else if bad.is_empty() {
                println!("verify {appid}: all files verified");
            } else {
                println!("{} mismatched or missing files:", bad.len());
                for rel in bad.iter().take(20) {
                    println!("  {rel}");
                }
                std::process::exit(1);
            }
        }

        Commands::Remove { appid } => {
            let lua_path = paths.stplug_in_dir().join(format!("{appid}.lua"));
            let depots_of_app: HashSet<u32> = fs::read_to_string(&lua_path)
                .map(|s| lua::parse_lua(&s).keys.keys().copied().collect())
                .unwrap_or_default();

            if lua_path.exists() {
                let _ = fs::remove_file(&lua_path);
            }
            if !install::is_game_installed(paths.steamapps_dir(), appid) {
                let _ = fs::remove_file(paths.appmanifest_path(appid));
            }

            // Clean per-depot YAML key cache and manifests for this app
            if let Ok(entries) = fs::read_dir(paths.sls_cache_dir()) {
                for entry in entries.flatten() {
                    let name = entry.file_name().to_string_lossy().into_owned();
                    if let Some(dep) = name
                        .strip_prefix("depotkey_")
                        .and_then(|s| s.strip_suffix(".yaml"))
                        .and_then(|s| s.parse::<u32>().ok())
                    {
                        if depots_of_app.contains(&dep) {
                            let _ = fs::remove_file(entry.path());
                        }
                    }
                }
            }

            for dir in [paths.sls_manifests_dir(), paths.depotcache_dir()] {
                if let Ok(entries) = fs::read_dir(&dir) {
                    for entry in entries.flatten() {
                        let name = entry.file_name().to_string_lossy().into_owned();
                        if manifest::valid_manifest_name(&name) {
                            if let Some(dep) = name
                                .split('_')
                                .next()
                                .and_then(|s| s.parse::<u32>().ok())
                            {
                                if depots_of_app.contains(&dep) {
                                    let _ = fs::remove_file(entry.path());
                                }
                            }
                        }
                    }
                }
            }

            let db = Database::open_for_paths(&paths)?;
            let auto_up = db.get_setting_bool("auto_update_apps", true).unwrap_or(true);
            let _ = ensure::ensure(&paths, auto_up)?;

            if is_json {
                println!(
                    "{}",
                    serde_json::to_string(&json!({ "ok": true, "appid": appid, "removed": true }))?
                );
            } else {
                println!("remove {appid}: licenses rebuilt without app");
            }
        }

        Commands::Status { appid } => {
            if let Some(aid) = appid {
                let (appids, _) = ensure::managed_sets(&paths);
                let managed = appids.contains(&aid);
                let acf_path = paths.appmanifest_path(aid);
                let has_appmanifest = acf_path.is_file();

                let app_depots = appinfo::open_cached(paths.appinfo_path())
                    .ok()
                    .and_then(|r| r.get_depots(aid).ok())
                    .unwrap_or_default();

                let versions = if has_appmanifest {
                    fs::read_to_string(&acf_path).ok().map(|txt| {
                        install::update_check(
                            &txt,
                            &app_depots,
                            Some(&paths.sls_manifests_dir()),
                            Some(aid),
                        )
                    })
                } else {
                    None
                };

                let key_status = install::check_macos_keys(&paths, aid, None);
                let warning =
                    install::format_missing_macos_keys_warning(aid, &key_status.missing_keys);

                let resp = json!({
                    "appid": aid,
                    "managed": managed,
                    "appinfo_depots": app_depots.len(),
                    "has_appmanifest": has_appmanifest,
                    "macos_depots": key_status.macos_depots,
                    "missing_macos_keys": key_status.missing_keys,
                    "macos_ready": key_status.ready,
                    "warning": warning,
                    "versions": versions,
                });

                if is_json {
                    println!("{}", serde_json::to_string(&resp)?);
                } else if !managed {
                    println!("{aid}: not managed (missing {aid}.lua)");
                    std::process::exit(1);
                } else {
                    println!(
                        "{aid}: managed, {} depots in appinfo, appmanifest: {}, macos_keys: {}",
                        app_depots.len(),
                        if has_appmanifest {
                            "present"
                        } else {
                            "missing (click Install)"
                        },
                        if key_status.ready {
                            "ok".to_string()
                        } else {
                            format!("MISSING {:?}", key_status.missing_keys)
                        }
                    );
                    if let Some(w) = warning {
                        eprintln!("WARNING: {w}");
                    }
                }
            } else {
                let roots = ensure::root_games(&paths);
                let (appids, depots) = ensure::managed_sets(&paths);
                let pkginfo = paths.packageinfo_path();

                match license::check_missing(&pkginfo, &appids, &depots) {
                    Ok((m_app, m_dep)) => {
                        let mut ma: Vec<u32> = m_app.into_iter().collect();
                        let mut md: Vec<u32> = m_dep.into_iter().collect();
                        ma.sort_unstable();
                        md.sort_unstable();
                        let ok = ma.is_empty() && md.is_empty();
                        if is_json {
                            println!(
                                "{}",
                                serde_json::to_string(&json!({
                                    "ok": ok,
                                    "apps": roots,
                                    "depots": depots.len(),
                                    "missing": { "appids": ma, "depots": md },
                                    "error": Value::Null,
                                }))?
                            );
                        } else {
                            println!("{} managed apps, {} depots", roots.len(), depots.len());
                            if !ok {
                                println!("missing in package0: app={ma:?} depot={md:?}");
                                std::process::exit(1);
                            } else {
                                println!("licenses ok");
                            }
                        }
                    }
                    Err(e) => {
                        if is_json {
                            println!(
                                "{}",
                                serde_json::to_string(&json!({
                                    "ok": false,
                                    "apps": roots,
                                    "depots": depots.len(),
                                    "missing": { "appids": [], "depots": [] },
                                    "error": e.to_string(),
                                }))?
                            );
                        } else {
                            eprintln!("unreadable packageinfo: {e}");
                            std::process::exit(1);
                        }
                    }
                }
            }
        }

        Commands::Install { appid } => {
            install::cleanup_broken_appmanifests(paths.steamapps_dir());
            let url = format!("steam://install/{appid}");
            if is_json {
                println!(
                    "{}",
                    serde_json::to_string(&json!({ "ok": true, "appid": appid, "url": url }))?
                );
            } else {
                println!("Opening {url} (Steam Install dialog)");
                #[cfg(target_os = "macos")]
                {
                    let _ = std::process::Command::new("/usr/bin/open")
                        .arg(&url)
                        .status();
                }
            }
        }

        Commands::Ensure => {
            let db = Database::open_for_paths(&paths)?;
            let auto_up = db.get_setting_bool("auto_update_apps", true).unwrap_or(true);
            let rep = ensure::ensure(&paths, auto_up)?;

            if is_json {
                println!(
                    "{}",
                    serde_json::to_string(&json!({
                        "ok": true,
                        "apps": rep.apps,
                        "staged": rep.staged,
                        "keys": rep.keys,
                        "depot_keys_synced": rep.depot_keys_synced,
                        "added": { "appids": rep.added_apps, "depots": rep.added_depots },
                        "removed": { "appids": rep.removed_apps, "depots": rep.removed_depots },
                        "concurrent": rep.concurrent,
                    }))?
                );
            } else if rep.concurrent {
                println!("ensure already in progress in another MacLua process.");
            } else {
                println!(
                    "ensure: {} apps, {} manifests staged, {} keys ({} synced to config.vdf); added=({:?}, {:?}) removed=({:?}, {:?})",
                    rep.apps.len(),
                    rep.staged.len(),
                    rep.keys,
                    rep.depot_keys_synced,
                    rep.added_apps,
                    rep.added_depots,
                    rep.removed_apps,
                    rep.removed_depots,
                );
            }
        }

        Commands::Doctor => {
            let pkg_path = paths.packageinfo_path();
            let pkg_check = fs::read(&pkg_path)
                .map_err(|e| e.to_string())
                .and_then(|d| license::load_groups(&d).map_err(|e| e.to_string()));

            let appinfo_path = paths.appinfo_path();
            let ai_check = appinfo::open_cached(&appinfo_path)
                .map(|r| format!("readable ({} apps)", r.app_count()))
                .map_err(|e| e.to_string());

            let db_check = Database::open_for_paths(&paths)
                .map(|_| paths.db_path().display().to_string())
                .map_err(|e| e.to_string());

            let missing_macos: Vec<String> = ensure::root_games(&paths)
                .into_iter()
                .filter_map(|aid| {
                    let st = install::check_macos_keys(&paths, aid, None);
                    if st.ready {
                        None
                    } else {
                        Some(format!("app {aid} missing macOS depot key(s) {:?}", st.missing_keys))
                    }
                })
                .collect();

            let np_st = notproton::detect_status(&paths, false);
            let checks = vec![
                json!({ "name": "backend", "ok": true, "detail": format!("maclua 100% native rust {}", env!("CARGO_PKG_VERSION")) }),
                json!({ "name": "steam", "ok": paths.steam_root().is_dir(), "detail": paths.steam_root().display().to_string() }),
                json!({ "name": "steamapps", "ok": paths.steamapps_dir().is_dir(), "detail": paths.steamapps_dir().display().to_string() }),
                json!({ "name": "appcache", "ok": paths.appcache_dir().is_dir(), "detail": paths.appcache_dir().display().to_string() }),
                json!({ "name": "stplug-in", "ok": paths.stplug_in_dir().is_dir(), "detail": paths.stplug_in_dir().display().to_string() }),
                json!({ "name": "packageinfo", "ok": pkg_check.is_ok(), "detail": pkg_check.as_ref().map(|_| "readable").unwrap_or_else(|e| e.as_str()) }),
                json!({ "name": "appinfo", "ok": ai_check.is_ok(), "detail": ai_check.as_ref().map(String::as_str).unwrap_or_else(|e| e.as_str()) }),
                json!({ "name": "database", "ok": db_check.is_ok(), "detail": db_check.as_ref().map(String::as_str).unwrap_or_else(|e| e.as_str()) }),
                json!({
                    "name": "macos-keys",
                    "ok": missing_macos.is_empty(),
                    "detail": if missing_macos.is_empty() {
                        "all managed games have macOS decryption keys".to_string()
                    } else {
                        missing_macos.join("; ")
                    }
                }),
                json!({
                    "name": "windows-compat",
                    "ok": true,
                    "detail": format!(
                        "{} ({} GB, macOS {}) | CrossOver: {} | NotProton: {} | Free alts: {}",
                        np_st.hardware.chip,
                        np_st.hardware.ram_gb,
                        np_st.hardware.macos_version,
                        if np_st.crossover.installed {
                            np_st.crossover.version.as_deref().unwrap_or("installed")
                        } else {
                            "not installed"
                        },
                        if np_st.notproton_deployed {
                            "deployed"
                        } else if np_st.notproton_installed {
                            "installed (run NotProton.app)"
                        } else {
                            "not installed"
                        },
                        if np_st.detected_free_alternatives.is_empty() {
                            "none".to_string()
                        } else {
                            np_st.detected_free_alternatives.join(", ")
                        }
                    )
                }),
            ];

            let ok = checks
                .iter()
                .all(|c| c["ok"].as_bool().unwrap_or(false));
            if is_json {
                println!(
                    "{}",
                    serde_json::to_string(&json!({ "ok": ok, "checks": checks }))?
                );
            } else {
                for c in &checks {
                    println!(
                        "{}: {} {}",
                        c["name"].as_str().unwrap_or(""),
                        if c["ok"].as_bool().unwrap_or(false) {
                            "ok"
                        } else {
                            "MISSING"
                        },
                        c["detail"].as_str().unwrap_or("")
                    );
                }
                if !ok {
                    std::process::exit(1);
                }
            }
        }

        Commands::Config {
            action,
            value,
            provider,
        } => {
            let db = Database::open_for_paths(&paths)?;
            let read_secret = |val: Option<&str>, prompt_label: &str| -> Result<String, Box<dyn std::error::Error>> {
                let s = match val {
                    Some("-") => {
                        let mut buf = String::new();
                        io::stdin().read_to_string(&mut buf)?;
                        buf.trim().to_string()
                    }
                    Some(v) => v.trim().to_string(),
                    None => {
                        use std::io::Write;
                        eprint!("{prompt_label} API key: ");
                        let _ = io::stderr().flush();
                        let mut line = String::new();
                        io::stdin().read_line(&mut line)?;
                        line.trim().to_string()
                    }
                };
                if s.is_empty() {
                    return Err("empty key".into());
                }
                Ok(s)
            };

            let mask_key = |k: &str| -> String {
                let prefix: String = k.chars().take(3).collect();
                let suffix: String = k
                    .chars()
                    .rev()
                    .take(2)
                    .collect::<String>()
                    .chars()
                    .rev()
                    .collect();
                format!("{prefix}...{suffix}")
            };

            let prov = provider
                .as_deref()
                .map(|s| s.trim().to_ascii_lowercase())
                .unwrap_or_else(|| "hubcap".into());

            match action.as_str() {
                "show" => {
                    let hc = db.resolve_hubcap_key(&paths);
                    let mr = db.resolve_morrenus_key(&paths);
                    let mr_url = db
                        .resolve_morrenus_base_url(&paths)
                        .unwrap_or_else(|| sources::MORRENUS_DEFAULT_BASE.into());
                    let has_any = hc.is_some() || mr.is_some();
                    if is_json {
                        println!(
                            "{}",
                            serde_json::to_string(&json!({
                                "has_key": has_any,
                                "hubcap": {
                                    "has_key": hc.is_some(),
                                    "source": hc.as_ref().map(|(_, s)| *s),
                                },
                                "morrenus": {
                                    "has_key": mr.is_some(),
                                    "source": mr.as_ref().map(|(_, s)| *s),
                                    "base_url": mr_url,
                                },
                            }))?
                        );
                    } else {
                        match hc {
                            Some((ref k, src)) => {
                                println!("hubcap_key:   {} (from {src})", mask_key(k));
                            }
                            None => println!("hubcap_key:   not configured"),
                        }
                        match mr {
                            Some((ref k, src)) => {
                                println!("morrenus_key: {} (from {src}, url: {mr_url})", mask_key(k));
                            }
                            None => println!("morrenus_key: not configured (url: {mr_url})"),
                        }
                        if !has_any {
                            std::process::exit(1);
                        }
                    }
                }
                "set-key" | "set-hubcap-key" | "set-morrenus-key" => {
                    let is_morrenus = action == "set-morrenus-key"
                        || (action == "set-key" && prov == "morrenus");
                    let label = if is_morrenus { "morrenus" } else { "hubcap" };
                    let key_str = read_secret(value.as_deref(), label)?;
                    if is_morrenus {
                        db.save_morrenus_key(&paths, &key_str)?;
                    } else {
                        db.save_hubcap_key(&paths, &key_str)?;
                    }
                    if is_json {
                        println!(
                            "{}",
                            serde_json::to_string(&json!({
                                "provider": label,
                                "has_key": true,
                                "source": "file"
                            }))?
                        );
                    } else {
                        println!("{label} key saved (0600 permissions, never logged)");
                    }
                }
                "clear-key" | "clear-hubcap-key" | "clear-morrenus-key" => {
                    let is_morrenus = action == "clear-morrenus-key"
                        || (action == "clear-key" && prov == "morrenus");
                    let label = if is_morrenus { "morrenus" } else { "hubcap" };
                    let removed = if is_morrenus {
                        db.clear_morrenus_key(&paths)?
                    } else {
                        db.clear_hubcap_key(&paths)?
                    };
                    if is_json {
                        println!(
                            "{}",
                            serde_json::to_string(&json!({
                                "provider": label,
                                "has_key": false,
                                "removed": removed
                            }))?
                        );
                    } else if removed {
                        println!("{label} key removed");
                    } else {
                        println!("no {label} key saved");
                    }
                }
                "set-morrenus-url" => {
                    let raw = value.as_deref().ok_or("missing URL for set-morrenus-url")?;
                    let clean =
                        sources::normalize_api_base(Some(raw), sources::MORRENUS_DEFAULT_BASE);
                    db.set_setting_value("morrenus_base_url", &Value::String(clean.clone()))?;
                    if is_json {
                        println!(
                            "{}",
                            serde_json::to_string(&json!({ "ok": true, "morrenus_base_url": clean }))?
                        );
                    } else {
                        println!("morrenus_base_url set to {clean}");
                    }
                }
                other => return Err(format!("unknown config action: {other}").into()),
            }
        }

        Commands::Notproton {
            action,
            appid,
            tool,
            fex,
            target,
        } => {
            let client = build_http_client()?;
            let db = Database::open_for_paths(&paths)?;
            let prefer_fex =
                fex || db.get_setting_bool("notproton_prefer_fex", false).unwrap_or(false);

            match action.as_str() {
                "status" => {
                    let st = notproton::detect_status(&paths, prefer_fex);
                    if is_json {
                        println!("{}", serde_json::to_string(&st)?);
                    } else {
                        println!(
                            "Hardware:    {} ({}, {} GB RAM, macOS {})",
                            st.hardware.chip,
                            st.hardware.arch,
                            st.hardware.ram_gb,
                            st.hardware.macos_version
                        );
                        println!(
                            "CrossOver:   {}",
                            if st.crossover.installed {
                                format!(
                                    "{} (supported: {}, FEX build: {})",
                                    st.crossover.version.as_deref().unwrap_or("installed"),
                                    st.crossover.notproton_supported,
                                    st.crossover.is_fex_build
                                )
                            } else {
                                "not installed".into()
                            }
                        );
                        println!(
                            "NotProton:   {} (deployed: {})",
                            st.notproton_app_path
                                .as_deref()
                                .unwrap_or("not installed"),
                            st.notproton_deployed
                        );
                        println!(
                            "Recommended: {} ({}) - {}",
                            st.recommended_tool.as_deref().unwrap_or("none"),
                            st.recommended_flavor,
                            st.recommended_reason
                        );
                        if !st.detected_free_alternatives.is_empty() {
                            println!(
                                "Free alts:   {}",
                                st.detected_free_alternatives.join(", ")
                            );
                        } else if !st.crossover.installed {
                            println!("Free alts:   none detected (see Kegworks/Sikarugir, Whisky, Heroic, Mythic, Kaon, Neutron)");
                        }
                        println!("License:     {}", st.license_notice);
                    }
                }
                "install" => {
                    let rep = notproton::install_notproton(&client, &paths, true).await?;
                    if is_json {
                        println!("{}", serde_json::to_string(&rep)?);
                    } else {
                        println!("{} ({})", rep.message, rep.app_path);
                    }
                }
                "configure" => {
                    let aid = appid.ok_or("missing --appid for `maclua notproton configure`")?;
                    let rep = notproton::configure_game_compat(
                        &paths,
                        aid,
                        tool.as_deref(),
                        prefer_fex,
                    )?;
                    let _ = db.record_fix(
                        aid,
                        "notproton_compat",
                        &json!({ "tool": rep.tool_name, "flavor": rep.flavor }),
                    );
                    if is_json {
                        println!("{}", serde_json::to_string(&rep)?);
                    } else {
                        println!("{}", rep.message);
                    }
                }
                "open" => {
                    let tgt = target.as_deref().unwrap_or("app");
                    if tgt.eq_ignore_ascii_case("app") {
                        let st = notproton::detect_status(&paths, prefer_fex);
                        let ok = notproton::launch_notproton(st.notproton_app_path.as_deref());
                        if is_json {
                            println!("{}", serde_json::to_string(&json!({ "ok": ok }))?);
                        } else if ok {
                            println!("Opened NotProton.app");
                        } else {
                            println!("NotProton.app not found. Run `maclua notproton install` or `brew install --cask notprotonnot/notproton/notproton`.");
                        }
                    } else if let Some(url) = notproton::open_known_url(tgt) {
                        if is_json {
                            println!("{}", serde_json::to_string(&json!({ "ok": true, "url": url }))?);
                        } else {
                            println!("Opened {url}");
                        }
                    } else {
                        return Err(format!("unknown target: {tgt}").into());
                    }
                }
                other => return Err(format!("unknown notproton action: {other}").into()),
            }
        }

        Commands::Agent { action } => match action.as_str() {
            "install" => {
                let p = agent::install_ensure_agent(&paths)?;
                if is_json {
                    println!(
                        "{}",
                        serde_json::to_string(&json!({
                            "installed": true,
                            "path": p.display().to_string(),
                        }))?
                    );
                } else {
                    println!("agent installed: {}", p.display());
                    println!("Will be loaded on next login.");
                }
            }
            "remove" => {
                let removed = agent::remove_ensure_agent(&paths);
                if is_json {
                    println!(
                        "{}",
                        serde_json::to_string(&json!({ "installed": false, "removed": removed }))?
                    );
                } else if removed {
                    println!("agent removed");
                } else {
                    println!("agent not present");
                }
            }
            "status" => {
                let on = agent::is_ensure_agent_installed(&paths);
                if is_json {
                    println!("{}", serde_json::to_string(&json!({ "installed": on }))?);
                } else {
                    println!("agent: {}", if on { "active" } else { "not installed" });
                }
            }
            other => return Err(format!("unknown agent action: {other}").into()),
        },

        Commands::Bridge { action, port } => match action.as_str() {
            "token" => {
                let token = get_or_create_token(&paths)?;
                if is_json {
                    println!("{}", serde_json::to_string(&json!({ "token": token }))?);
                } else {
                    println!("{token}");
                }
            }
            "serve" => {
                crate::server::app::run_server(port).await?;
            }
            other => return Err(format!("unknown bridge action: {other}").into()),
        },

        Commands::SteamHook { action } => {
            let client = build_http_client()?;
            match action.as_str() {
                "enable" => {
                    let rep = steamhook::enable_hook(&paths);
                    if is_json {
                        println!("{}", serde_json::to_string(&rep)?);
                    } else {
                        println!("Steam hook enabled (.cef-enable-remote-debugging created & LaunchAgent installed).");
                    }
                }
                "disable" => {
                    let rep = steamhook::disable_hook(&paths);
                    if is_json {
                        println!("{}", serde_json::to_string(&rep)?);
                    } else {
                        println!("Steam hook disabled and cleaned up.");
                    }
                }
                "status" => {
                    let rep = steamhook::get_status(&client, &paths).await;
                    if is_json {
                        println!("{}", serde_json::to_string(&rep)?);
                    } else {
                        println!("Marker present: {}", rep["marker_present"]);
                        println!("CDP active: {}", rep["cdp_available"]);
                        println!("Tabs found: {}", rep["tabs_count"]);
                        println!("Bridge LaunchAgent: {}", rep["agent_installed"]);
                    }
                }
                "inject" => {
                    let db = Arc::new(Mutex::new(Database::open_for_paths(&paths)?));
                    let q = DownloadQueue::new(Arc::clone(&db), paths.clone(), client.clone());
                    let rep = steamhook::inject_and_drain_tabs(&client, &db, &paths, &q, true).await;
                    if is_json {
                        println!("{}", serde_json::to_string(&rep)?);
                    } else {
                        println!(
                            "Injection completed. Tabs updated: {}",
                            rep["injected_count"]
                        );
                    }
                }
                "restart" => {
                    let db = Database::open_for_paths(&paths)?;
                    let auto_up = db.get_setting_bool("auto_update_apps", true).unwrap_or(true);
                    let rep = steamhook::restart_steam(&paths, auto_up).await;
                    if is_json {
                        println!("{}", serde_json::to_string(&rep)?);
                    } else {
                        println!("Steam restarted with CEF debug port enabled.");
                    }
                }
                other => return Err(format!("unknown steam-hook action: {other}").into()),
            }
        }

        Commands::Collections { action, slug, sort } => {
            let client = build_http_client()?;
            match action.as_str() {
                "list" => {
                    let rep = collections::fetch_collections(&client, &paths, &sort).await;
                    if is_json {
                        println!("{}", serde_json::to_string(&rep)?);
                    } else {
                        for c in &rep.collections {
                            println!("[{}] {} ({} games) - {}", c.id, c.title, c.app_count, c.author);
                        }
                    }
                }
                "show" | "details" => {
                    let s = slug.ok_or("missing collection slug")?;
                    let rep = collections::fetch_collection_details(&client, &paths, &s).await;
                    if is_json {
                        println!("{}", serde_json::to_string(&rep)?);
                    } else {
                        println!("Collection: {} ({} games)", rep.title, rep.apps.len());
                        for a in rep.apps {
                            println!(" - {a}");
                        }
                    }
                }
                "add" => {
                    let s = slug.ok_or("missing collection slug")?;
                    let rep = collections::fetch_collection_details(&client, &paths, &s).await;
                    if is_json {
                        println!(
                            "{}",
                            serde_json::to_string(&json!({
                                "ok": true,
                                "collection": s,
                                "enqueued": rep.apps,
                            }))?
                        );
                    } else {
                        println!("Collection {s}: {} apps ready", rep.apps.len());
                    }
                }
                other => return Err(format!("unknown collections action: {other}").into()),
            }
        }

        Commands::Vault {
            action,
            appid,
            timestamp,
        } => {
            let db = Database::open_for_paths(&paths)?;
            match action.as_str() {
                "list" => {
                    let list = db.list_vault_snapshots(appid)?;
                    if is_json {
                        println!("{}", serde_json::to_string(&json!({ "snapshots": list }))?);
                    } else {
                        for s in list {
                            println!(
                                "AppID {} - {} - {} ({} bytes) - {}",
                                s["appid"],
                                s["timestamp"],
                                s["hash"],
                                s["bytes"],
                                s["note"].as_str().unwrap_or("")
                            );
                        }
                    }
                }
                "restore" => {
                    let aid = appid.ok_or("missing appid for vault restore")?;
                    let ts = timestamp.ok_or("missing timestamp for vault restore")?;
                    let lua_content = db
                        .get_vault_snapshot(aid, ts)?
                        .ok_or("snapshot not found")?;
                    let dst = paths.stplug_in_dir().join(format!("{aid}.lua"));
                    atomic_write(&dst, lua_content.as_bytes(), Some(0o600))?;
                    let auto_up = db.get_setting_bool("auto_update_apps", true).unwrap_or(true);
                    let _ = ensure::ensure(&paths, auto_up)?;
                    if is_json {
                        println!(
                            "{}",
                            serde_json::to_string(&json!({ "ok": true, "appid": aid, "restored": ts }))?
                        );
                    } else {
                        println!("Restored snapshot {ts} for {aid}");
                    }
                }
                other => return Err(format!("unknown vault action: {other}").into()),
            }
        }

        Commands::Fixes { action: _, appid } => {
            let db = Database::open_for_paths(&paths)?;
            let fixes = db.get_fixes(appid)?;
            if is_json {
                println!("{}", serde_json::to_string(&json!({ "fixes": fixes }))?);
            } else {
                println!("{}", serde_json::to_string_pretty(&fixes)?);
            }
        }

        Commands::Depots { appid } => {
            let client = build_http_client()?;
            let db = Mutex::new(Database::open_for_paths(&paths)?);
            let result = build_game_depots(&client, &db, &paths, appid).await;
            if is_json {
                println!("{}", serde_json::to_string(&result)?);
            } else {
                println!("{}", serde_json::to_string_pretty(&result)?);
            }
        }

        Commands::Queue { action, appid } => {
            let token = get_or_create_token(&paths)?;
            let client = build_http_client()?;
            match action.as_str() {
                "status" => {
                    let status_val = match client
                        .get("http://127.0.0.1:6767/queue")
                        .header("X-MacLua-Token", &token)
                        .timeout(Duration::from_secs(2))
                        .send()
                        .await
                    {
                        Ok(r) if r.status().is_success() => r.json::<Value>().await.unwrap_or_else(|_| {
                            json!({"active": null, "queued": [], "history": []})
                        }),
                        _ => {
                            let db = Database::open_for_paths(&paths)?;
                            let hist = db.list_queue_history(10)?;
                            json!({"active": null, "queued": [], "history": hist})
                        }
                    };
                    if is_json {
                        println!("{}", serde_json::to_string(&status_val)?);
                    } else {
                        println!("{}", serde_json::to_string_pretty(&status_val)?);
                    }
                }
                "cancel" => {
                    let aid = appid.ok_or("missing appid for queue cancel")?;
                    let _ = client
                        .post("http://127.0.0.1:6767/cancel")
                        .header("X-MacLua-Token", &token)
                        .json(&json!({"appid": aid}))
                        .timeout(Duration::from_secs(2))
                        .send()
                        .await;
                    if is_json {
                        println!(
                            "{}",
                            serde_json::to_string(&json!({ "ok": true, "cancelled": aid }))?
                        );
                    } else {
                        println!("Cancelled download of {aid}");
                    }
                }
                other => return Err(format!("unknown queue action: {other}").into()),
            }
        }
    }

    Ok(())
}
