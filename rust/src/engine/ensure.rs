//! Single-flight `ensure` engine protected by kernel `flock` (`ensure.lock`).
//!
//! Guarantees that concurrent invocations (login agent, bridge sentinel, CLI, RPC)
//! never collide while patching `packageinfo.vdf`, `config.vdf`, key caches, or `.acf` files.

use std::collections::HashSet;
use std::fs;
use std::time::Duration;

use crate::engine::{appinfo, depotkeys, install, license, lua, manifest};
use crate::util::atomic::FileLock;
use crate::util::paths::MacLuaPaths;

#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct EnsureReport {
    pub apps: Vec<u32>,
    pub licensed_apps: Vec<u32>,
    pub added_apps: Vec<u32>,
    pub added_depots: Vec<u32>,
    pub removed_apps: Vec<u32>,
    pub removed_depots: Vec<u32>,
    pub staged: Vec<String>,
    pub keys: usize,
    pub depot_keys_synced: usize,
    pub cleaned_manifests: Vec<u32>,
    pub reconciled_manifests: Vec<u32>,
    pub concurrent: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum EnsureError {
    #[error("license sync error: {0}")]
    License(#[from] license::LicenseError),
    #[error("depot key error: {0}")]
    DepotKey(#[from] depotkeys::DepotKeyError),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

/// Returns the sorted list of managed base-game AppIDs from `stplug-in/*.lua` (excluding DLCs).
pub fn root_games(paths: &MacLuaPaths) -> Vec<u32> {
    let stplug = paths.stplug_in_dir();
    let Ok(entries) = fs::read_dir(&stplug) else {
        return Vec::new();
    };
    let reader = appinfo::open_cached(paths.appinfo_path()).ok();

    let mut roots = HashSet::new();
    for entry in entries.flatten() {
        let p = entry.path();
        if p.extension().and_then(|e| e.to_str()) != Some("lua") {
            continue;
        }
        let Some(aid) = p
            .file_stem()
            .and_then(|s| s.to_str())
            .and_then(|s| s.parse::<u32>().ok())
        else {
            continue;
        };
        if let Some(ref r) = reader {
            if let Some(parent) = r.get_parent(aid) {
                if parent != aid {
                    continue;
                }
            }
        }
        roots.insert(aid);
    }

    let mut sorted: Vec<u32> = roots.into_iter().collect();
    sorted.sort_unstable();
    sorted
}

/// Computes `(all_appids, all_depotids)` across `stplug-in/*.lua` plus `appinfo.vdf` depots & DLCs.
pub fn managed_sets(paths: &MacLuaPaths) -> (HashSet<u32>, HashSet<u32>) {
    let stplug = paths.stplug_in_dir();
    let mut appids = HashSet::new();
    let mut depots = HashSet::new();

    let Ok(entries) = fs::read_dir(&stplug) else {
        return (appids, depots);
    };
    let reader = appinfo::open_cached(paths.appinfo_path()).ok();

    for entry in entries.flatten() {
        let p = entry.path();
        if p.extension().and_then(|e| e.to_str()) != Some("lua") {
            continue;
        }
        let Some(appid) = p
            .file_stem()
            .and_then(|s| s.to_str())
            .and_then(|s| s.parse::<u32>().ok())
        else {
            continue;
        };
        appids.insert(appid);

        if let Ok(content) = fs::read_to_string(&p) {
            let parsed = lua::parse_lua(&content);
            for bare in parsed.bare {
                appids.insert(bare);
            }
            for dep in parsed.keys.keys().copied() {
                if dep != appid {
                    depots.insert(dep);
                }
            }
        }

        if let Some(ref r) = reader {
            for d in r.get_depot_ids(appid) {
                depots.insert(d);
            }
            for dlc_id in r.get_dlcs(appid) {
                appids.insert(dlc_id);
                for d in r.get_depot_ids(dlc_id) {
                    depots.insert(d);
                }
            }
        }
    }

    (appids, depots)
}

/// Runs single-flight `ensure` under exclusive `ensure.lock` (`flock`).
pub fn ensure(paths: &MacLuaPaths, auto_update_apps: bool) -> Result<EnsureReport, EnsureError> {
    let lock_opt = FileLock::acquire(paths.ensure_lock_path(), Duration::from_secs(20))?;
    let Some(_guard) = lock_opt else {
        return Ok(EnsureReport {
            concurrent: true,
            ..Default::default()
        });
    };

    ensure_locked(paths, auto_update_apps)
}

fn ensure_locked(paths: &MacLuaPaths, auto_update_apps: bool) -> Result<EnsureReport, EnsureError> {
    let roots = root_games(paths);
    let (appids, depots) = managed_sets(paths);
    let pkginfo = paths.packageinfo_path();

    let mut report = EnsureReport {
        apps: roots,
        licensed_apps: {
            let mut v: Vec<u32> = appids.iter().copied().collect();
            v.sort_unstable();
            v
        },
        ..Default::default()
    };

    if pkginfo.is_file() {
        let sync_rep = license::sync_packageinfo(
            &pkginfo,
            &appids,
            &depots,
            paths.managed_state_path(),
        )?;
        report.added_apps = sync_rep.added_apps;
        report.added_depots = sync_rep.added_depots;
        report.removed_apps = sync_rep.removed_apps;
        report.removed_depots = sync_rep.removed_depots;

        license::forge_packageinfo(&pkginfo, &appids, &depots)?;
    }

    let (staged, _) = manifest::stage_all_manifests(
        paths.sls_manifests_dir(),
        paths.depotcache_dir(),
    );
    report.staged = staged;

    // Write per-depot YAML caches (0600) and sync config.vdf
    let stplug = paths.stplug_in_dir();
    let all_keys = depotkeys::collect_keys(&stplug);
    let cache_dir = paths.sls_cache_dir();
    let mut nkeys = 0usize;
    for (&dep, (aid, keyhex)) in &all_keys {
        if depotkeys::write_cache(&cache_dir, *aid, dep, keyhex).is_ok() {
            nkeys += 1;
        }
    }
    report.keys = nkeys;
    report.depot_keys_synced = depotkeys::sync_config_vdf(paths.config_vdf_path(), &all_keys)?;

    report.cleaned_manifests = install::cleanup_broken_appmanifests(paths.steamapps_dir());
    report.reconciled_manifests =
        install::reconcile_installed_appmanifests(paths, auto_update_apps);

    Ok(report)
}
