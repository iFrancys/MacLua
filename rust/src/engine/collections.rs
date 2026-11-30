//! Community collections client (`lua.tools/collections`) with local JSON cache
//! and curated offline fallbacks.

use std::collections::HashSet;
use std::fs;
use std::sync::OnceLock;
use std::time::Duration;

use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::util::atomic::atomic_write;
use crate::util::paths::MacLuaPaths;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CollectionItem {
    pub id: String,
    pub title: String,
    pub cover: String,
    #[serde(rename = "appCount")]
    pub app_count: usize,
    pub author: String,
    #[serde(default)]
    pub apps: Vec<u32>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CollectionsResponse {
    pub collections: Vec<CollectionItem>,
    pub cached: bool,
    pub stale: bool,
}

fn default_fallback() -> Vec<CollectionItem> {
    vec![
        CollectionItem {
            id: "e4f40c3c-friendslop".into(),
            title: "Friendslop Co-op Pack".into(),
            cover: "https://shared.akamai.steamstatic.com/store_item_assets/steam/apps/1966720/header.jpg".into(),
            app_count: 10,
            author: "Community".into(),
            apps: vec![
                1966720, 2881650, 3643170, 2567870, 3722330, 1686940, 673750, 3059070, 2644470,
                945360,
            ],
        },
        CollectionItem {
            id: "81f2d24a-euro-truck-simulator-complete-edition".into(),
            title: "Euro Truck Simulator Complete Edition".into(),
            cover: "https://shared.akamai.steamstatic.com/store_item_assets/steam/apps/227300/header.jpg".into(),
            app_count: 1,
            author: "TruckSimFan".into(),
            apps: vec![227300],
        },
        CollectionItem {
            id: "05a702f5-sonic-games".into(),
            title: "Sonic Collection Pack".into(),
            cover: "https://shared.akamai.steamstatic.com/store_item_assets/steam/apps/1848380/header.jpg".into(),
            app_count: 2,
            author: "Speedster".into(),
            apps: vec![1848380, 2324650],
        },
    ]
}

fn re_collection_card() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r#"(?s)href="/c/([a-zA-Z0-9_-]+)"[^>]*>.*?<img[^>]+src="([^"]+)"[^>]*>.*?lucide-layers[^>]*>.*?</svg>(\d+)</span>.*?<span[^>]*style="[^"]*font-weight:600[^"]*"[^>]*>([^<]+)</span>"#,
        )
        .unwrap_or_else(|_| unreachable!("static regex"))
    })
}

fn re_app_id() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"/apps/(\d+)/").unwrap_or_else(|_| unreachable!("static regex"))
    })
}

fn re_h1() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"<h1[^>]*>([^<]+)</h1>").unwrap_or_else(|_| unreachable!("static regex"))
    })
}

fn load_cache(paths: &MacLuaPaths) -> Vec<CollectionItem> {
    let p = paths.collections_cache_path();
    if let Ok(raw) = fs::read_to_string(&p) {
        if let Ok(items) = serde_json::from_str::<Vec<CollectionItem>>(&raw) {
            if !items.is_empty() {
                return items;
            }
        }
    }
    let fb = default_fallback();
    save_cache(paths, &fb);
    fb
}

fn save_cache(paths: &MacLuaPaths, items: &[CollectionItem]) {
    if let Ok(bytes) = serde_json::to_vec_pretty(items) {
        let _ = atomic_write(paths.collections_cache_path(), &bytes, Some(0o600));
    }
}

pub async fn fetch_collections(
    client: &reqwest::Client,
    paths: &MacLuaPaths,
    sort: &str,
) -> CollectionsResponse {
    let safe_sort = match sort {
        "newest" | "recent" | "top" | "popular" => sort,
        _ => "popular",
    };
    let url = format!("https://lua.tools/collections?sort={safe_sort}");
    if let Ok(resp) = client
        .get(&url)
        .header("User-Agent", "Mozilla/5.0 MacLua/1.0")
        .timeout(Duration::from_secs(8))
        .send()
        .await
    {
        if resp.status().is_success() {
            if let Ok(html) = resp.text().await {
                let mut out = Vec::new();
                for cap in re_collection_card().captures_iter(&html) {
                    if let (Some(slug), Some(cover), Some(cnt), Some(title)) =
                        (cap.get(1), cap.get(2), cap.get(3), cap.get(4))
                    {
                        out.push(CollectionItem {
                            id: slug.as_str().to_string(),
                            title: title.as_str().trim().to_string(),
                            cover: cover.as_str().trim().to_string(),
                            app_count: cnt.as_str().parse().unwrap_or(0),
                            author: "Community".into(),
                            apps: Vec::new(),
                        });
                    }
                }
                if !out.is_empty() {
                    save_cache(paths, &out);
                    return CollectionsResponse {
                        collections: out,
                        cached: false,
                        stale: false,
                    };
                }
            }
        }
    }

    CollectionsResponse {
        collections: load_cache(paths),
        cached: true,
        stale: true,
    }
}

pub async fn fetch_collection_details(
    client: &reqwest::Client,
    paths: &MacLuaPaths,
    slug: &str,
) -> CollectionItem {
    let clean_slug: String = slug
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();

    let mut cached = load_cache(paths);
    if let Some(existing) = cached
        .iter()
        .find(|c| c.id == clean_slug && !c.apps.is_empty())
    {
        return existing.clone();
    }

    let url = format!("https://lua.tools/c/{clean_slug}");
    let mut apps = Vec::new();
    let mut title = clean_slug.clone();

    if let Ok(resp) = client
        .get(&url)
        .header("User-Agent", "Mozilla/5.0 MacLua/1.0")
        .timeout(Duration::from_secs(8))
        .send()
        .await
    {
        if resp.status().is_success() {
            if let Ok(html) = resp.text().await {
                let mut seen = HashSet::new();
                for cap in re_app_id().captures_iter(&html) {
                    if let Some(aid) = cap.get(1).and_then(|m| m.as_str().parse::<u32>().ok()) {
                        if seen.insert(aid) {
                            apps.push(aid);
                        }
                    }
                }
                if let Some(t) = re_h1().captures(&html).and_then(|c| c.get(1)) {
                    let trimmed = t.as_str().trim();
                    if !trimmed.is_empty() {
                        title = trimmed.to_string();
                    }
                }
            }
        }
    }

    if let Some(pos) = cached.iter().position(|c| c.id == clean_slug) {
        if !apps.is_empty() {
            cached[pos].apps = apps;
            cached[pos].app_count = cached[pos].apps.len();
            save_cache(paths, &cached);
        }
        return cached[pos].clone();
    }

    let item = CollectionItem {
        id: clean_slug,
        title,
        cover: String::new(),
        app_count: apps.len(),
        author: "Community".into(),
        apps,
    };
    cached.push(item.clone());
    save_cache(paths, &cached);
    item
}
