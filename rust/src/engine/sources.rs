//! Multi-database manifest sources provider (Sushi, Ryuu, Hubcap, Morrenus, GitHub manifest mirror).
//!
//! Hardened against ZIP bombs, path traversal, symlinks, malformed manifests,
//! and mismatched Lua appids. Evaluates configured sources concurrently in smart
//! `"auto"` mode, ranking candidates by native macOS key coverage, live `appinfo.vdf`
//! target GID matches, manifest `creation_time` freshness, and depot completeness,
//! then merges keys and freshest manifests cleanly.

use std::collections::HashMap;
use std::io::{Cursor, Read};
use std::sync::OnceLock;
use std::time::Duration;

use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::engine::lua::{merge_lua, parse_lua};
use crate::engine::manifest::{parse_manifest_bytes, valid_manifest_name};
use crate::storage::db::SourceKeys;

pub const SUSHI_PRIMARY: &str =
    "https://raw.githubusercontent.com/sushi-dev55/sushitools-games-repo/main";
pub const SUSHI_ALT: &str =
    "https://raw.githubusercontent.com/sushi-dev55-alt/sushitools-games-repo-alt/refs/heads/main";
pub const GITHUB_MANIFEST_MIRROR: &str =
    "https://raw.githubusercontent.com/qwe213312/k25FCdfEOoEJ42S6/main";
pub const RYUU_BASE: &str = "http://167.235.229.108";
pub const HUBCAP_BASE: &str = "https://hubcapmanifest.com";
pub const MORRENUS_DEFAULT_BASE: &str = "https://manifest.morrenus.xyz";

pub const MAX_ZIP_BYTES: usize = 256 * 1024 * 1024;
pub const MAX_ENTRIES: usize = 10_000;
pub const MAX_EXPANDED_BYTES: u64 = 1024 * 1024 * 1024;
pub const MAX_LUA_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_MANIFEST_BYTES: usize = 64 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SourceStatus {
    pub name: String,
    pub display_name: String,
    pub available: bool,
    pub needs_key: bool,
    pub configured: bool,
    pub description: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SourceCandidateSummary {
    pub source: String,
    pub newest_creation_time: u32,
    pub target_gid_matches: usize,
    pub macos_key_matches: usize,
    pub total_keys: usize,
    pub manifests_count: usize,
}

#[derive(Debug, Clone)]
pub struct ExtractedGame {
    pub appid: u32,
    pub lua: String,
    pub manifests: HashMap<String, Vec<u8>>,
    pub source: String,
    pub winning_source: String,
    pub newest_creation_time: Option<u32>,
    pub checked_sources: Vec<SourceCandidateSummary>,
}

#[derive(Debug, thiserror::Error)]
pub enum SourceError {
    #[error("richiesta di rete fallita: {0}")]
    Network(#[from] reqwest::Error),
    #[error("archivio zip non valido o corrotto: {0}")]
    Zip(#[from] zip::result::ZipError),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("nessun database disponibile per questo appid: {0}")]
    NotFound(u32),
    #[error("chiave API richiesta per la sorgente {0}")]
    ApiKeyRequired(&'static str),
    #[error("payload remoto oltre il limite di sicurezza ({0} byte)")]
    PayloadTooLarge(usize),
    #[error("errore durante l'estrazione sicura: {0}")]
    Extraction(String),
}

fn re_manifest_pin() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)^(\s*)(setManifestid\s*\()")
            .unwrap_or_else(|_| unreachable!("static regex"))
    })
}

/// Validates and normalizes an optional custom API base URL (`https://` or `http://`,
/// no credentials or control characters). Falls back to `default` if empty or invalid.
pub fn normalize_api_base(custom: Option<&str>, default: &str) -> String {
    let Some(raw) = custom.map(str::trim).filter(|s| !s.is_empty()) else {
        return default.trim_end_matches('/').to_string();
    };
    let lower = raw.to_ascii_lowercase();
    if !(lower.starts_with("https://") || lower.starts_with("http://")) {
        return default.trim_end_matches('/').to_string();
    }
    if raw.contains('@')
        || raw.contains('?')
        || raw.contains('#')
        || raw.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return default.trim_end_matches('/').to_string();
    }
    raw.trim_end_matches('/').to_string()
}

async fn download_bounded(
    client: &reqwest::Client,
    url: &str,
    user_agent: &str,
    api_key: Option<&str>,
    timeout: Duration,
    max_bytes: usize,
) -> Result<Vec<u8>, SourceError> {
    let mut req = client
        .get(url)
        .header("User-Agent", user_agent)
        .timeout(timeout);

    if let Some(key) = api_key.map(str::trim).filter(|k| !k.is_empty()) {
        req = req
            .header("Authorization", format!("Bearer {key}"))
            .header("X-API-Key", key);
    }

    let mut res = req.send().await?;

    if !res.status().is_success() {
        return Err(SourceError::Extraction(format!("HTTP {}", res.status())));
    }

    if let Some(len) = res.content_length() {
        if len as usize > max_bytes {
            return Err(SourceError::PayloadTooLarge(len as usize));
        }
    }

    let mut buf = Vec::new();
    while let Some(chunk) = res.chunk().await? {
        if buf.len().saturating_add(chunk.len()) > max_bytes {
            return Err(SourceError::PayloadTooLarge(
                buf.len().saturating_add(chunk.len()),
            ));
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(buf)
}

async fn check_manifest_api_status(
    client: &reqwest::Client,
    base_url: &str,
    appid: u32,
    api_key: Option<&str>,
) -> bool {
    let Some(key) = api_key.map(str::trim).filter(|k| !k.is_empty()) else {
        return false;
    };
    let status_url = format!("{base_url}/api/v1/status/{appid}");
    let Ok(res) = client
        .get(&status_url)
        .header("User-Agent", "MacLua/1.0")
        .header("Authorization", format!("Bearer {key}"))
        .header("X-API-Key", key)
        .timeout(Duration::from_secs(5))
        .send()
        .await
    else {
        return false;
    };
    if !res.status().is_success() {
        return false;
    }
    let Ok(bytes) = res.bytes().await else {
        return true;
    };
    if let Ok(v) = serde_json::from_slice::<serde_json::Value>(&bytes) {
        if let Some(avail) = v.get("available").and_then(|x| x.as_bool()) {
            return avail;
        }
        if let Some(found) = v.get("found").and_then(|x| x.as_bool()) {
            return found;
        }
        if let Some(status) = v.get("status").and_then(|x| x.as_str()) {
            return !matches!(
                status.to_ascii_lowercase().as_str(),
                "missing" | "not_found" | "unavailable" | "error"
            );
        }
    }
    true
}

/// Checks availability of game manifests across Sushi, Ryuu, Hubcap, and Morrenus concurrently.
pub async fn check_sources(
    client: &reqwest::Client,
    appid: u32,
    keys: &SourceKeys,
) -> Vec<SourceStatus> {
    let sushi_fut = async {
        let primary = format!("{SUSHI_PRIMARY}/{appid}.zip");
        if let Ok(res) = client
            .head(&primary)
            .timeout(Duration::from_secs(5))
            .send()
            .await
        {
            if res.status().is_success() {
                return true;
            }
        }
        let alt = format!("{SUSHI_ALT}/{appid}.zip");
        client
            .head(&alt)
            .timeout(Duration::from_secs(5))
            .send()
            .await
            .map(|r| r.status().is_success())
            .unwrap_or(false)
    };

    let ryuu_fut = check_ryuu(client, appid);

    let hubcap_key = keys
        .hubcap_key
        .as_deref()
        .map(str::trim)
        .filter(|k| !k.is_empty());
    let morrenus_key = keys
        .morrenus_key
        .as_deref()
        .map(str::trim)
        .filter(|k| !k.is_empty());
    let morrenus_base =
        normalize_api_base(keys.morrenus_base_url.as_deref(), MORRENUS_DEFAULT_BASE);

    let hubcap_fut = check_manifest_api_status(client, HUBCAP_BASE, appid, hubcap_key);
    let morrenus_fut = check_manifest_api_status(client, &morrenus_base, appid, morrenus_key);

    let (sushi_available, ryuu_available, hubcap_available, morrenus_available) =
        tokio::join!(sushi_fut, ryuu_fut, hubcap_fut, morrenus_fut);

    vec![
        SourceStatus {
            name: "sushi".to_string(),
            display_name: "Sushi".to_string(),
            available: sushi_available,
            needs_key: false,
            configured: true,
            description:
                "Database gratuito GitHub (principalmente manifest Windows, nessuna chiave richiesta)"
                    .to_string(),
        },
        SourceStatus {
            name: "ryuu".to_string(),
            display_name: "Ryuu".to_string(),
            available: ryuu_available,
            needs_key: false,
            configured: true,
            description: "Database pubblico di manifest (nessuna chiave richiesta)".to_string(),
        },
        SourceStatus {
            name: "hubcap".to_string(),
            display_name: "Hubcap".to_string(),
            available: hubcap_available,
            needs_key: true,
            configured: hubcap_key.is_some(),
            description: "Database HubcapManifest (hubcapmanifest.com - richiede chiave Hubcap)"
                .to_string(),
        },
        SourceStatus {
            name: "morrenus".to_string(),
            display_name: "Morrenus".to_string(),
            available: morrenus_available,
            needs_key: true,
            configured: morrenus_key.is_some(),
            description: format!("Database Morrenus ({morrenus_base} - richiede chiave Morrenus)"),
        },
    ]
}

/// Checks if `appid` is genuinely downloadable on Ryuu (not just Luie).
pub async fn check_ryuu(client: &reqwest::Client, appid: u32) -> bool {
    let url = format!("{RYUU_BASE}/check_apis?appid={appid}");
    let Ok(bytes) = download_bounded(
        client,
        &url,
        "secretgoonpoon",
        None,
        Duration::from_secs(5),
        1024 * 1024,
    )
    .await
    else {
        return false;
    };
    let Ok(v) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
        return false;
    };
    v.get("Ryuu").and_then(|x| x.as_str()) == Some("available")
}

/// Downloads a single `<depot_id>_<manifest_id>.manifest` from the free GitHub mirror,
/// Hubcap, or Morrenus.
pub async fn fetch_depot_manifest(
    client: &reqwest::Client,
    depot_id: u32,
    manifest_id: &str,
    keys: &SourceKeys,
) -> Option<Vec<u8>> {
    let gid = manifest_id.trim();
    if gid.is_empty() || !gid.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }

    let mut targets: Vec<(String, Option<&str>)> = vec![(
        format!("{GITHUB_MANIFEST_MIRROR}/{depot_id}_{gid}.manifest"),
        None,
    )];

    if let Some(key) = keys
        .hubcap_key
        .as_deref()
        .map(str::trim)
        .filter(|k| !k.is_empty())
    {
        targets.push((
            format!("{HUBCAP_BASE}/api/v1/generate/manifest?depot_id={depot_id}&manifest_id={gid}"),
            Some(key),
        ));
    }

    if let Some(key) = keys
        .morrenus_key
        .as_deref()
        .map(str::trim)
        .filter(|k| !k.is_empty())
    {
        let base = normalize_api_base(keys.morrenus_base_url.as_deref(), MORRENUS_DEFAULT_BASE);
        targets.push((
            format!("{base}/api/v1/generate/manifest?depot_id={depot_id}&manifest_id={gid}"),
            Some(key),
        ));
    }

    for (url, key) in targets {
        if let Ok(blob) = download_bounded(
            client,
            &url,
            "MacLua/1.0",
            key,
            Duration::from_secs(12),
            MAX_MANIFEST_BYTES,
        )
        .await
        {
            if let Ok(parsed) = parse_manifest_bytes(&blob) {
                if parsed.gid.to_string() == gid {
                    return Some(blob);
                }
            }
        }
    }
    None
}

async fn fetch_from_sushi_candidates(client: &reqwest::Client, appid: u32) -> Vec<ExtractedGame> {
    let primary_url = format!("{SUSHI_PRIMARY}/{appid}.zip");
    let alt_url = format!("{SUSHI_ALT}/{appid}.zip");

    let primary_fut = async {
        let bytes = download_bounded(
            client,
            &primary_url,
            "MacLua/1.0",
            None,
            Duration::from_secs(15),
            MAX_ZIP_BYTES,
        )
        .await
        .ok()?;
        extract_zip_payload(appid, &bytes, "Sushi").ok()
    };

    let alt_fut = async {
        let bytes = download_bounded(
            client,
            &alt_url,
            "MacLua/1.0",
            None,
            Duration::from_secs(15),
            MAX_ZIP_BYTES,
        )
        .await
        .ok()?;
        extract_zip_payload(appid, &bytes, "Sushi-Alt").ok()
    };

    let (p, a) = tokio::join!(primary_fut, alt_fut);
    let mut out = Vec::new();
    if let Some(g) = p {
        out.push(g);
    }
    if let Some(g) = a {
        out.push(g);
    }
    out
}

async fn fetch_from_ryuu(
    client: &reqwest::Client,
    appid: u32,
) -> Result<ExtractedGame, SourceError> {
    let url = format!("{RYUU_BASE}/{appid}");
    let bytes = download_bounded(
        client,
        &url,
        "secretgoonpoon",
        None,
        Duration::from_secs(20),
        MAX_ZIP_BYTES,
    )
    .await?;
    extract_zip_payload(appid, &bytes, "Ryuu")
}

async fn fetch_from_manifest_api(
    client: &reqwest::Client,
    base_url: &str,
    appid: u32,
    key: &str,
    label: &str,
) -> Result<ExtractedGame, SourceError> {
    let url = format!("{base_url}/api/v1/manifest/{appid}");
    let bytes = download_bounded(
        client,
        &url,
        "MacLua/1.0",
        Some(key),
        Duration::from_secs(25),
        MAX_ZIP_BYTES,
    )
    .await?;
    extract_zip_payload(appid, &bytes, label)
}

fn missing_required_keys(lua_text: &str, required_depots: Option<&[u32]>) -> Vec<u32> {
    let Some(req) = required_depots else {
        return Vec::new();
    };
    if req.is_empty() {
        return Vec::new();
    }
    let parsed = parse_lua(lua_text);
    req.iter()
        .copied()
        .filter(|dep| !parsed.keys.contains_key(dep))
        .collect()
}

fn missing_target_gids(
    manifests: &HashMap<String, Vec<u8>>,
    target_gids: Option<&HashMap<u32, String>>,
) -> HashMap<u32, String> {
    let Some(targets) = target_gids else {
        return HashMap::new();
    };
    let mut missing = HashMap::new();
    for (&dep, gid) in targets {
        if !gid.is_empty() && !manifests.contains_key(&format!("{dep}_{gid}.manifest")) {
            missing.insert(dep, gid.clone());
        }
    }
    missing
}

fn manifest_creation_time(blob: &[u8]) -> u32 {
    parse_manifest_bytes(blob)
        .ok()
        .and_then(|m| m.creation_time)
        .unwrap_or(0)
}

fn score_candidate(
    cand: &ExtractedGame,
    required_depots: Option<&[u32]>,
    target_gids: Option<&HashMap<u32, String>>,
) -> SourceCandidateSummary {
    let parsed = parse_lua(&cand.lua);
    let macos_key_matches = required_depots
        .map(|req| {
            req.iter()
                .filter(|dep| parsed.keys.contains_key(dep))
                .count()
        })
        .unwrap_or(0);

    let target_gid_matches = target_gids
        .map(|targets| {
            targets
                .iter()
                .filter(|(dep, gid)| {
                    !gid.is_empty() && cand.manifests.contains_key(&format!("{dep}_{gid}.manifest"))
                })
                .count()
        })
        .unwrap_or(0);

    let newest_creation_time = cand
        .manifests
        .values()
        .map(|blob| manifest_creation_time(blob))
        .max()
        .unwrap_or(0);

    SourceCandidateSummary {
        source: cand.source.clone(),
        newest_creation_time,
        target_gid_matches,
        macos_key_matches,
        total_keys: parsed.keys.len(),
        manifests_count: cand.manifests.len(),
    }
}

fn rank_key(s: &SourceCandidateSummary) -> (usize, usize, u32, usize, usize) {
    (
        s.macos_key_matches,
        s.target_gid_matches,
        s.newest_creation_time,
        s.total_keys,
        s.manifests_count,
    )
}

/// Ranks multiple source candidates by freshness and completeness, then merges their keys
/// and manifests so the newest build wins while preserving any extra depot/DLC keys.
pub fn merge_ranked_candidates(
    candidates: Vec<ExtractedGame>,
    required_depots: Option<&[u32]>,
    target_gids: Option<&HashMap<u32, String>>,
) -> Option<ExtractedGame> {
    if candidates.is_empty() {
        return None;
    }

    let mut scored: Vec<(SourceCandidateSummary, ExtractedGame)> = candidates
        .into_iter()
        .map(|c| (score_candidate(&c, required_depots, target_gids), c))
        .collect();

    scored.sort_by_key(|(a, _)| std::cmp::Reverse(rank_key(a)));

    let summaries: Vec<SourceCandidateSummary> = scored.iter().map(|(s, _)| s.clone()).collect();
    let mut iter = scored.into_iter();
    let (best_summary, mut winner) = iter.next()?;
    let winning_source = best_summary.source.clone();

    let mut merged_lua = winner.lua.clone();
    let mut merged_manifests = winner.manifests;
    let mut best_ct = best_summary.newest_creation_time;
    let mut contributors = vec![winning_source.clone()];

    // Track best known creation_time per depot so we notice when another source brings a newer manifest
    let mut best_depot_ct: HashMap<u32, u32> = HashMap::new();
    for (fname, blob) in &merged_manifests {
        if let Some(dep) = fname.split('_').next().and_then(|s| s.parse::<u32>().ok()) {
            let ct = manifest_creation_time(blob);
            let entry = best_depot_ct.entry(dep).or_insert(0);
            if ct > *entry {
                *entry = ct;
            }
        }
    }

    let mut known_keys: HashMap<u32, String> = parse_lua(&merged_lua).keys;

    for (sum, cand) in iter {
        let mut contributed = false;

        let cand_parsed = parse_lua(&cand.lua);
        if cand_parsed
            .keys
            .keys()
            .any(|dep| !known_keys.contains_key(dep))
        {
            merged_lua = merge_lua(&merged_lua, &cand.lua);
            known_keys = parse_lua(&merged_lua).keys;
            contributed = true;
        }

        for (fname, blob) in cand.manifests {
            let ct = manifest_creation_time(&blob);
            let is_new_file = !merged_manifests.contains_key(&fname);
            let is_newer_for_depot = fname
                .split('_')
                .next()
                .and_then(|s| s.parse::<u32>().ok())
                .is_some_and(|dep| {
                    let cur = best_depot_ct.get(&dep).copied().unwrap_or(0);
                    if ct > cur {
                        best_depot_ct.insert(dep, ct);
                        true
                    } else {
                        false
                    }
                });

            if is_new_file {
                merged_manifests.insert(fname, blob);
                if is_newer_for_depot {
                    contributed = true;
                }
            }
            if ct > best_ct {
                best_ct = ct;
            }
        }

        if contributed && !contributors.contains(&sum.source) {
            contributors.push(sum.source);
        }
    }

    winner.lua = merged_lua;
    winner.manifests = merged_manifests;
    winner.source = contributors.join("+");
    winner.winning_source = winning_source;
    winner.newest_creation_time = if best_ct > 0 { Some(best_ct) } else { None };
    winner.checked_sources = summaries;
    Some(winner)
}

/// Inspects downloaded manifest file lists to detect whether a manifest payload contains
/// Windows binaries (`.exe`/`.dll`) versus native macOS bundles (`.app/`).
/// Returns `Some(true)` for Windows, `Some(false)` for macOS, or `None` if inconclusive.
pub fn detect_windows_manifest_from_blobs(manifests: &HashMap<String, Vec<u8>>) -> Option<bool> {
    let mut has_win = false;
    let mut has_mac = false;

    for blob in manifests.values() {
        let Ok(parsed) = parse_manifest_bytes(blob) else {
            continue;
        };
        for f in &parsed.files {
            let lower = f.name.replace('\\', "/").to_ascii_lowercase();
            if lower.contains(".app/contents/macos/")
                || lower.ends_with(".dylib")
                || lower.ends_with(".app")
            {
                has_mac = true;
            }
            if lower.ends_with(".exe") || lower.ends_with(".dll") {
                has_win = true;
            }
        }
    }

    if has_mac {
        Some(false)
    } else if has_win {
        Some(true)
    } else {
        None
    }
}

/// Downloads and extracts the game's lua and manifest files across configured sources.
///
/// - In `"auto"` mode (recommended), queries all eligible configured sources concurrently
///   (`Sushi`, `Sushi-Alt`, `Ryuu`, `Hubcap`, `Morrenus`), parses their manifests to compare
///   live `target_gids`, `creation_time`, and macOS depot coverage, and automatically picks
///   and merges the newest and most complete build.
/// - In explicit source mode (`"sushi"`, `"ryuu"`, `"hubcap"`, `"morrenus"`), fetches the
///   preferred source first and only falls back to others if `required_depots` or `target_gids`
///   are missing.
pub async fn fetch_game(
    client: &reqwest::Client,
    appid: u32,
    preferred_source: Option<&str>,
    keys: &SourceKeys,
    auto_update: bool,
    target_gids: Option<&HashMap<u32, String>>,
    required_depots: Option<&[u32]>,
) -> Result<ExtractedGame, SourceError> {
    let source = preferred_source
        .unwrap_or("auto")
        .trim()
        .to_ascii_lowercase();
    let hubcap_key = keys
        .hubcap_key
        .as_deref()
        .map(str::trim)
        .filter(|k| !k.is_empty());
    let morrenus_key = keys
        .morrenus_key
        .as_deref()
        .map(str::trim)
        .filter(|k| !k.is_empty());
    let morrenus_base =
        normalize_api_base(keys.morrenus_base_url.as_deref(), MORRENUS_DEFAULT_BASE);
    let has_constraints = target_gids.is_some_and(|t| !t.is_empty())
        || required_depots.is_some_and(|r| !r.is_empty());

    let mut candidates: Vec<ExtractedGame> = Vec::new();

    if source == "auto" {
        let sushi_fut = fetch_from_sushi_candidates(client, appid);
        let ryuu_fut = async {
            if check_ryuu(client, appid).await {
                fetch_from_ryuu(client, appid).await.ok()
            } else {
                None
            }
        };
        let hubcap_fut = async {
            let k = hubcap_key?;
            fetch_from_manifest_api(client, HUBCAP_BASE, appid, k, "Hubcap")
                .await
                .ok()
        };
        let morrenus_fut = async {
            let k = morrenus_key?;
            fetch_from_manifest_api(client, &morrenus_base, appid, k, "Morrenus")
                .await
                .ok()
        };

        let (sushi_list, ryuu_opt, hubcap_opt, morrenus_opt) =
            tokio::join!(sushi_fut, ryuu_fut, hubcap_fut, morrenus_fut);
        candidates.extend(sushi_list);
        if let Some(g) = ryuu_opt {
            candidates.push(g);
        }
        if let Some(g) = hubcap_opt {
            candidates.push(g);
        }
        if let Some(g) = morrenus_opt {
            candidates.push(g);
        }
    } else {
        match source.as_str() {
            "sushi" => {
                let list = fetch_from_sushi_candidates(client, appid).await;
                if list.is_empty() && !has_constraints {
                    return Err(SourceError::NotFound(appid));
                }
                candidates.extend(list);
            }
            "ryuu" => match fetch_from_ryuu(client, appid).await {
                Ok(g) => candidates.push(g),
                Err(e) if !has_constraints => return Err(e),
                Err(_) => {}
            },
            "hubcap" => {
                let Some(k) = hubcap_key else {
                    return Err(SourceError::ApiKeyRequired("Hubcap"));
                };
                match fetch_from_manifest_api(client, HUBCAP_BASE, appid, k, "Hubcap").await {
                    Ok(g) => candidates.push(g),
                    Err(e) if !has_constraints => return Err(e),
                    Err(_) => {}
                }
            }
            "morrenus" => {
                let Some(k) = morrenus_key else {
                    return Err(SourceError::ApiKeyRequired("Morrenus"));
                };
                match fetch_from_manifest_api(client, &morrenus_base, appid, k, "Morrenus").await {
                    Ok(g) => candidates.push(g),
                    Err(e) if !has_constraints => return Err(e),
                    Err(_) => {}
                }
            }
            _ => {}
        }

        // If explicit source left required macOS keys or live target_gids missing,
        // query remaining configured sources concurrently to fill the gap.
        let needs_fallback = match candidates.first() {
            None => true,
            Some(g) => {
                !missing_required_keys(&g.lua, required_depots).is_empty()
                    || !missing_target_gids(&g.manifests, target_gids).is_empty()
            }
        };

        if needs_fallback && has_constraints {
            let sushi_fut = async {
                if source != "sushi" {
                    fetch_from_sushi_candidates(client, appid).await
                } else {
                    Vec::new()
                }
            };
            let ryuu_fut = async {
                if source != "ryuu" && check_ryuu(client, appid).await {
                    fetch_from_ryuu(client, appid).await.ok()
                } else {
                    None
                }
            };
            let hubcap_fut = async {
                if source != "hubcap" {
                    let k = hubcap_key?;
                    fetch_from_manifest_api(client, HUBCAP_BASE, appid, k, "Hubcap")
                        .await
                        .ok()
                } else {
                    None
                }
            };
            let morrenus_fut = async {
                if source != "morrenus" {
                    let k = morrenus_key?;
                    fetch_from_manifest_api(client, &morrenus_base, appid, k, "Morrenus")
                        .await
                        .ok()
                } else {
                    None
                }
            };

            let (sushi_list, ryuu_opt, hubcap_opt, morrenus_opt) =
                tokio::join!(sushi_fut, ryuu_fut, hubcap_fut, morrenus_fut);
            candidates.extend(sushi_list);
            if let Some(g) = ryuu_opt {
                candidates.push(g);
            }
            if let Some(g) = hubcap_opt {
                candidates.push(g);
            }
            if let Some(g) = morrenus_opt {
                candidates.push(g);
            }
        }
    }

    let mut extracted = merge_ranked_candidates(candidates, required_depots, target_gids)
        .ok_or(SourceError::NotFound(appid))?;

    // Attempt per-depot manifest download for any remaining missing target_gids
    for (dep, gid) in missing_target_gids(&extracted.manifests, target_gids) {
        if let Some(blob) = fetch_depot_manifest(client, dep, &gid, keys).await {
            extracted
                .manifests
                .insert(format!("{dep}_{gid}.manifest"), blob);
        }
    }

    if auto_update {
        extracted.lua = comment_out_manifest_pins(&extracted.lua);
    }

    Ok(extracted)
}

/// Safely extracts `<appid>.lua` and strictly validated `<depot>_<gid>.manifest` files from a ZIP.
/// Enforces entry count, expanded size, per-file size limits, path traversal rejection, symlink
/// rejection, and verifies the `.lua` declares `appid`.
pub fn extract_zip_payload(
    appid: u32,
    zip_bytes: &[u8],
    source_name: &str,
) -> Result<ExtractedGame, SourceError> {
    if zip_bytes.len() > MAX_ZIP_BYTES {
        return Err(SourceError::PayloadTooLarge(zip_bytes.len()));
    }

    let reader = Cursor::new(zip_bytes);
    let mut archive = zip::ZipArchive::new(reader)?;

    if archive.len() > MAX_ENTRIES {
        return Err(SourceError::Extraction("troppi file nello zip".into()));
    }

    // Pass 1: validate every entry metadata before reading any data
    let mut total_expanded = 0u64;
    let want_lua_name = format!("{appid}.lua");
    let mut lua_indices = Vec::new();
    let mut manifest_entries: Vec<(usize, String)> = Vec::new();

    for i in 0..archive.len() {
        let file = archive.by_index(i)?;
        total_expanded = total_expanded.saturating_add(file.size());
        if total_expanded > MAX_EXPANDED_BYTES {
            return Err(SourceError::Extraction(
                "archivio espanso oltre il limite di 1GB".into(),
            ));
        }

        let normalized = file.name().replace('\\', "/");
        if normalized.starts_with('/') || normalized.split('/').any(|p| p == "..") {
            return Err(SourceError::Extraction(format!(
                "percorso non sicuro nello zip: {normalized}"
            )));
        }
        if let Some(mode) = file.unix_mode() {
            if (mode & 0o170000) == 0o120000 {
                return Err(SourceError::Extraction(format!(
                    "symlink vietato nello zip: {normalized}"
                )));
            }
        }
        if file.is_dir() {
            continue;
        }

        let base_name = normalized.rsplit('/').next().unwrap_or(&normalized);
        if base_name.eq_ignore_ascii_case(&want_lua_name) {
            lua_indices.push(i);
        } else if valid_manifest_name(base_name) {
            manifest_entries.push((i, base_name.to_string()));
        }
    }

    if lua_indices.len() != 1 {
        return Err(SourceError::Extraction(format!(
            "nello zip manca {want_lua_name} (o duplicato)"
        )));
    }

    // Pass 2: bounded reads
    let lua_text = {
        let file = archive.by_index(lua_indices[0])?;
        let mut raw = Vec::new();
        file.take((MAX_LUA_BYTES as u64) + 1).read_to_end(&mut raw)?;
        if raw.is_empty() || raw.len() > MAX_LUA_BYTES {
            return Err(SourceError::Extraction(format!(
                "{want_lua_name} vuoto o troppo grande"
            )));
        }
        String::from_utf8(raw)
            .map_err(|_| SourceError::Extraction(format!("{want_lua_name} non è UTF-8 valido")))?
    };

    let parsed = parse_lua(&lua_text);
    if !parsed.bare.contains(&appid) && !parsed.keys.contains_key(&appid) {
        return Err(SourceError::Extraction(format!(
            "il file lua scaricato non appartiene all'appid {appid}"
        )));
    }

    let mut manifests = HashMap::new();
    for (idx, base_name) in manifest_entries {
        let file = archive.by_index(idx)?;
        let mut data = Vec::new();
        file.take((MAX_MANIFEST_BYTES as u64) + 1)
            .read_to_end(&mut data)?;
        if data.len() > MAX_MANIFEST_BYTES {
            return Err(SourceError::Extraction(format!(
                "manifest oltre 64MB: {base_name}"
            )));
        }
        manifests.insert(base_name, data);
    }

    Ok(ExtractedGame {
        appid,
        lua: lua_text,
        manifests,
        source: source_name.to_string(),
        winning_source: source_name.to_string(),
        newest_creation_time: None,
        checked_sources: Vec::new(),
    })
}

/// Comments out `setManifestid(...)` lines so the app isn't pinned to an old build,
/// allowing Steam & MacLua to track the latest public version.
pub fn comment_out_manifest_pins(lua: &str) -> String {
    let re = re_manifest_pin();
    let had_trailing_nl = lua.ends_with('\n');
    let mut output = Vec::new();

    for line in lua.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("--") {
            output.push(line.to_string());
        } else if re.is_match(line) {
            output.push(re.replace(line, "$1-- $2").into_owned());
        } else {
            output.push(line.to_string());
        }
    }

    let mut joined = output.join("\n");
    if had_trailing_nl {
        joined.push('\n');
    }
    joined
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn make_minimal_manifest_blob(depot_id: u32, gid: u64, creation_time: u32, filename: &str) -> Vec<u8> {
        // Minimal valid Valve protobuf manifest: payload (MAGIC 0x71F617D0) + metadata (MAGIC 0x1F4812BE) + EOF (0x32C415AB)
        fn encode_varint(mut v: u64, out: &mut Vec<u8>) {
            loop {
                let mut byte = (v & 0x7F) as u8;
                v >>= 7;
                if v != 0 {
                    byte |= 0x80;
                }
                out.push(byte);
                if v == 0 {
                    break;
                }
            }
        }
        fn push_tag_varint(field: u32, val: u64, out: &mut Vec<u8>) {
            encode_varint((field as u64) << 3, out);
            encode_varint(val, out);
        }
        fn push_tag_bytes(field: u32, bytes: &[u8], out: &mut Vec<u8>) {
            encode_varint(((field as u64) << 3) | 2, out);
            encode_varint(bytes.len() as u64, out);
            out.extend_from_slice(bytes);
        }

        let mut mapping = Vec::new();
        push_tag_bytes(1, filename.as_bytes(), &mut mapping);
        push_tag_varint(2, 1024, &mut mapping);

        let mut payload = Vec::new();
        push_tag_bytes(1, &mapping, &mut payload);

        let mut meta = Vec::new();
        push_tag_varint(1, depot_id as u64, &mut meta);
        push_tag_varint(2, gid, &mut meta);
        push_tag_varint(3, creation_time as u64, &mut meta);

        let mut blob = Vec::new();
        blob.extend_from_slice(&0x71F6_17D0u32.to_le_bytes());
        blob.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        blob.extend_from_slice(&payload);
        blob.extend_from_slice(&0x1F48_12BEu32.to_le_bytes());
        blob.extend_from_slice(&(meta.len() as u32).to_le_bytes());
        blob.extend_from_slice(&meta);
        blob.extend_from_slice(&0x32C4_15ABu32.to_le_bytes());
        blob
    }

    #[test]
    fn comment_out_manifest_pins_comments_uncommented_only() {
        let input = "addappid(1332010)\nsetManifestid(1332011, \"12345\", 0)\naddappid(1332012)";
        let output = comment_out_manifest_pins(input);
        assert!(output.contains("-- setManifestid(1332011, \"12345\", 0)"));
        assert!(output.contains("addappid(1332010)"));

        let already = "addappid(1332010)\n-- setManifestid(1332011, \"12345\", 0)";
        assert_eq!(comment_out_manifest_pins(already), already);
    }

    #[test]
    fn extract_zip_rejects_traversal_and_invalid_manifests() {
        let mut buf = Cursor::new(Vec::new());
        {
            let mut zip = zip::ZipWriter::new(&mut buf);
            let opts = zip::write::SimpleFileOptions::default();
            zip.start_file("../evil.lua", opts).unwrap();
            zip.write_all(b"addappid(400)").unwrap();
            zip.finish().unwrap();
        }
        assert!(extract_zip_payload(400, &buf.into_inner(), "test").is_err());

        let mut buf2 = Cursor::new(Vec::new());
        {
            let mut zip = zip::ZipWriter::new(&mut buf2);
            let opts = zip::write::SimpleFileOptions::default();
            zip.start_file("400.lua", opts).unwrap();
            zip.write_all(b"addappid(400)\n").unwrap();
            zip.start_file("401_12345.manifest", opts).unwrap();
            zip.write_all(b"ok").unwrap();
            zip.start_file("bogus.manifest", opts).unwrap();
            zip.write_all(b"skip").unwrap();
            zip.finish().unwrap();
        }
        let ex = extract_zip_payload(400, &buf2.into_inner(), "test").unwrap();
        assert!(ex.manifests.contains_key("401_12345.manifest"));
        assert!(!ex.manifests.contains_key("bogus.manifest"));
    }

    #[test]
    fn smart_ranking_picks_newest_creation_time_and_macos_coverage() {
        let old_sushi_blob = make_minimal_manifest_blob(401, 1001, 1_700_000_000, "game.exe");
        let new_morrenus_blob = make_minimal_manifest_blob(401, 2002, 1_760_000_000, "game.exe");

        let sushi = ExtractedGame {
            appid: 400,
            lua: format!("addappid(400)\naddappid(401, 1, \"{}\")\n", "a".repeat(64)),
            manifests: [("401_1001.manifest".into(), old_sushi_blob)].into(),
            source: "Sushi".into(),
            winning_source: "Sushi".into(),
            newest_creation_time: None,
            checked_sources: Vec::new(),
        };
        let morrenus = ExtractedGame {
            appid: 400,
            lua: format!("addappid(400)\naddappid(401, 1, \"{}\")\n", "a".repeat(64)),
            manifests: [("401_2002.manifest".into(), new_morrenus_blob)].into(),
            source: "Morrenus".into(),
            winning_source: "Morrenus".into(),
            newest_creation_time: None,
            checked_sources: Vec::new(),
        };

        let merged = merge_ranked_candidates(vec![sushi, morrenus], None, None).unwrap();
        assert_eq!(merged.winning_source, "Morrenus");
        assert_eq!(merged.newest_creation_time, Some(1_760_000_000));
        assert!(merged.manifests.contains_key("401_2002.manifest"));
        assert_eq!(
            detect_windows_manifest_from_blobs(&merged.manifests),
            Some(true)
        );
    }

    #[test]
    fn normalize_api_base_rejects_bad_urls() {
        assert_eq!(
            normalize_api_base(Some("https://mirror.example.com/"), MORRENUS_DEFAULT_BASE),
            "https://mirror.example.com"
        );
        assert_eq!(
            normalize_api_base(Some("file:///etc/passwd"), MORRENUS_DEFAULT_BASE),
            MORRENUS_DEFAULT_BASE
        );
        assert_eq!(
            normalize_api_base(Some("https://user:pass@evil.com"), MORRENUS_DEFAULT_BASE),
            MORRENUS_DEFAULT_BASE
        );
    }
}
