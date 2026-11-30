//! Steam Catalog and Store API client with DLC -> Parent base game resolution
//! and SQLite/appinfo caching.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use crate::engine::appinfo;
use crate::storage::db::{CachedAppInfo, Database};
use crate::util::paths::MacLuaPaths;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchHit {
    pub appid: u32,
    pub name: String,
    pub cover: String,
    pub is_dlc_resolved: bool,
}

#[derive(Debug, Deserialize)]
struct StoreSearchResponse {
    #[serde(default)]
    items: Vec<StoreSearchItem>,
}

#[derive(Debug, Deserialize)]
struct StoreSearchItem {
    id: u32,
    name: String,
}

pub fn cover_url(appid: u32) -> String {
    format!(
        "https://shared.akamai.steamstatic.com/store_item_assets/steam/apps/{appid}/header.jpg"
    )
}

/// Searches the Steam Store catalog and resolves DLC hits to their parent base game.
pub async fn search_catalog(
    client: &reqwest::Client,
    query: &str,
    paths: Option<&MacLuaPaths>,
    db: Option<&parking_lot::Mutex<Database>>,
) -> Result<Vec<SearchHit>, reqwest::Error> {
    let url = format!(
        "https://store.steampowered.com/api/storesearch/?term={}&l=english&cc=US",
        urlencoding::encode(query)
    );

    let res = client
        .get(&url)
        .header("User-Agent", "MacLua/1.0")
        .send()
        .await?;
    let search_res: StoreSearchResponse = res
        .json()
        .await
        .unwrap_or(StoreSearchResponse { items: Vec::new() });

    let mut hits = Vec::new();
    let mut seen = HashSet::new();

    for item in search_res.items.into_iter().take(20) {
        let appid = item.id;
        let mut parent_id = paths.and_then(|p| {
            appinfo::open_cached(p.appinfo_path())
                .ok()
                .and_then(|r| r.get_parent(appid))
        });
        if parent_id.is_none() {
            if let Some(info) = fetch_app_details(client, appid, db).await {
                parent_id = info.parent_id;
            }
        }
        let target_id = parent_id.unwrap_or(appid);
        if seen.insert(target_id) {
            let name = if target_id != appid {
                resolve_name(client, target_id, paths, db)
                    .await
                    .unwrap_or(item.name)
            } else {
                item.name
            };
            hits.push(SearchHit {
                appid: target_id,
                name,
                cover: cover_url(target_id),
                is_dlc_resolved: parent_id.is_some_and(|pid| pid != appid),
            });
        }
    }

    Ok(hits)
}

/// Resolves an app's display name from `appinfo.vdf` -> SQLite cache -> Steam Store API.
pub async fn resolve_name(
    client: &reqwest::Client,
    appid: u32,
    paths: Option<&MacLuaPaths>,
    db: Option<&parking_lot::Mutex<Database>>,
) -> Option<String> {
    if let Some(name) = resolve_name_local(appid, paths, db) {
        return Some(name);
    }
    fetch_app_details(client, appid, db)
        .await
        .map(|i| i.name)
        .filter(|n| !n.is_empty())
}

/// Resolves an app's display name locally without network I/O (`appinfo.vdf` -> SQLite cache).
pub fn resolve_name_local(
    appid: u32,
    paths: Option<&MacLuaPaths>,
    db: Option<&parking_lot::Mutex<Database>>,
) -> Option<String> {
    if let Some(p) = paths {
        if let Ok(reader) = appinfo::open_cached(p.appinfo_path()) {
            if let Some(name) = reader.get_name(appid) {
                if !name.is_empty() {
                    return Some(name);
                }
            }
        }
    }
    if let Some(db_mtx) = db {
        if let Ok(Some(cached)) = db_mtx.lock().get_cached_app(appid) {
            if !cached.name.is_empty() {
                return Some(cached.name);
            }
        }
    }
    None
}

/// Fetches basic app details (type, name, parent DLC link, DLC list), reading/populating SQLite cache.
pub async fn fetch_app_details(
    client: &reqwest::Client,
    appid: u32,
    db: Option<&parking_lot::Mutex<Database>>,
) -> Option<CachedAppInfo> {
    if let Some(db_mtx) = db {
        if let Ok(Some(cached)) = db_mtx.lock().get_cached_app(appid) {
            if !cached.name.is_empty() {
                return Some(cached);
            }
        }
    }

    let url = format!(
        "https://store.steampowered.com/api/appdetails?appids={appid}&filters=basic"
    );
    let res = client
        .get(&url)
        .header("User-Agent", "MacLua/1.0")
        .send()
        .await
        .ok()?;
    let body: serde_json::Value = res.json().await.ok()?;
    let app_obj = body.get(appid.to_string())?;
    if app_obj.get("success").and_then(|v| v.as_bool()) != Some(true) {
        return None;
    }
    let data = app_obj.get("data")?;
    let name = data
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let app_type = data
        .get("type")
        .and_then(|v| v.as_str())
        .unwrap_or("game")
        .to_string();
    let fullgame = data.get("fullgame");
    let parent_id = fullgame.and_then(|fg| {
        fg.get("appid")
            .and_then(|v| {
                v.as_str()
                    .and_then(|s| s.parse::<u32>().ok())
                    .or_else(|| v.as_u64().and_then(|n| u32::try_from(n).ok()))
            })
    });
    let parent_name = fullgame
        .and_then(|fg| fg.get("name"))
        .and_then(|v| v.as_str())
        .map(String::from);
    let dlcs = data
        .get("dlc")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|x| x.as_u64().and_then(|n| u32::try_from(n).ok()))
                .collect()
        })
        .unwrap_or_default();

    let info = CachedAppInfo {
        appid,
        name,
        app_type,
        parent_id,
        parent_name,
        dlcs,
        updated_at: 0,
    };

    if let Some(db_mtx) = db {
        if !info.name.is_empty() {
            let _ = db_mtx.lock().upsert_cached_app(&info);
        }
    }

    Some(info)
}

/// Resolves the parent AppID for a given AppID via `appinfo.vdf` or Steam Store API.
pub async fn resolve_parent(
    client: &reqwest::Client,
    appid: u32,
    paths: Option<&MacLuaPaths>,
    db: Option<&parking_lot::Mutex<Database>>,
) -> Option<u32> {
    if let Some(p) = paths {
        if let Ok(reader) = appinfo::open_cached(p.appinfo_path()) {
            if let Some(pid) = reader.get_parent(appid) {
                return Some(pid);
            }
        }
    }
    fetch_app_details(client, appid, db)
        .await
        .and_then(|info| info.parent_id)
}
