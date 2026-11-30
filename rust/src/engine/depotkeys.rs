//! Depot keys cache (`depotkey_<id>.yaml`, atomic `0600`) and lossless surgical
//! synchronization into Steam's `config.vdf` (`"depots"` block).

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use base64::prelude::BASE64_STANDARD;
use base64::Engine;
use regex::Regex;

use crate::engine::keyvalues::escape_kv_str;
use super::lua::parse_lua;
use crate::util::atomic::atomic_write;

#[derive(Debug, thiserror::Error)]
pub enum DepotKeyError {
    #[error("invalid hex string for depot {0}")]
    InvalidHex(u32),
    #[error("key length must be 32 bytes for depot {0}, got {1}")]
    InvalidLength(u32, usize),
    #[error("no key in cache for depot {0}")]
    NotFound(u32),
    #[error("corrupt key cache for depot {0}")]
    CorruptCache(u32),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

fn re_depot_pair() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#""(\d+)"\s*\{\s*"DecryptionKey"\s*"([0-9a-fA-F]{64})""#)
            .unwrap_or_else(|_| unreachable!("static regex"))
    })
}

fn re_steam_block() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"(\t*"Steam"\s*\{)"#).unwrap_or_else(|_| unreachable!("static regex"))
    })
}

/// Collects all `{depot_id: (appid, key_hex)}` from `<appid>.lua` files in `stplug_dir`.
pub fn collect_keys<P: AsRef<Path>>(stplug_dir: P) -> HashMap<u32, (u32, String)> {
    let mut map = HashMap::new();
    let Ok(entries) = std::fs::read_dir(stplug_dir.as_ref()) else {
        return map;
    };

    let mut files: Vec<(u32, PathBuf)> = entries
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            if p.extension().and_then(|x| x.to_str()) != Some("lua") {
                return None;
            }
            let aid = p.file_stem()?.to_str()?.parse::<u32>().ok()?;
            Some((aid, p))
        })
        .collect();
    files.sort_unstable_by_key(|(aid, _)| *aid);

    for (appid, path) in files {
        if let Ok(content) = std::fs::read_to_string(&path) {
            let parsed = parse_lua(&content);
            for (depot_id, key_hex) in parsed.keys {
                map.insert(depot_id, (appid, key_hex));
            }
        }
    }

    map
}

/// Path to cached YAML key: `<cache_dir>/depotkey_<depot_id>.yaml`.
pub fn key_path<P: AsRef<Path>>(cache_dir: P, depot_id: u32) -> PathBuf {
    cache_dir.as_ref().join(format!("depotkey_{depot_id}.yaml"))
}

/// Writes `depotkey_<d>.yaml` atomically with `0600` permissions from creation.
/// Idempotent when content is identical.
pub fn write_cache<P: AsRef<Path>>(
    cache_dir: P,
    appid: u32,
    depot_id: u32,
    key_hex: &str,
) -> Result<PathBuf, DepotKeyError> {
    let raw = hex::decode(key_hex).map_err(|_| DepotKeyError::InvalidHex(depot_id))?;
    if raw.len() != 32 {
        return Err(DepotKeyError::InvalidLength(depot_id, raw.len()));
    }

    let b64_key = BASE64_STANDARD.encode(&raw);
    let body = format!("appId: {appid}\ndepotId: {depot_id}\nkey: {b64_key}\nmanaged: true\n");

    let target = key_path(cache_dir.as_ref(), depot_id);
    if let Ok(existing) = std::fs::read_to_string(&target) {
        if existing == body {
            return Ok(target);
        }
    }

    atomic_write(&target, body.as_bytes(), Some(0o600))?;
    Ok(target)
}

/// Loads raw 32-byte decryption key from YAML cache, validating `appId` and `depotId`.
pub fn load_key<P: AsRef<Path>>(cache_dir: P, depot_id: u32) -> Result<[u8; 32], DepotKeyError> {
    let p = key_path(cache_dir, depot_id);
    let text = std::fs::read_to_string(&p).map_err(|_| DepotKeyError::NotFound(depot_id))?;

    let mut found_app = false;
    let mut found_depot = false;
    let mut key_b64: Option<&str> = None;

    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("appId:") {
            if rest.trim().parse::<u32>().is_ok() {
                found_app = true;
            }
        } else if let Some(rest) = line.strip_prefix("depotId:") {
            if rest.trim().parse::<u32>().ok() == Some(depot_id) {
                found_depot = true;
            }
        } else if let Some(rest) = line.strip_prefix("key:") {
            key_b64 = Some(rest.trim());
        }
    }

    let Some(b64) = key_b64 else {
        return Err(DepotKeyError::CorruptCache(depot_id));
    };
    if !found_app || !found_depot {
        return Err(DepotKeyError::CorruptCache(depot_id));
    }

    let bytes = BASE64_STANDARD
        .decode(b64)
        .map_err(|_| DepotKeyError::CorruptCache(depot_id))?;
    if bytes.len() != 32 {
        return Err(DepotKeyError::CorruptCache(depot_id));
    }

    let mut key = [0u8; 32];
    key.copy_from_slice(&bytes);
    Ok(key)
}

/// Reads existing `{depot_id: decryption_key_hex}` entries from Steam's `config.vdf` `"depots"` block.
pub fn read_config_vdf_keys<P: AsRef<Path>>(config_vdf_path: P) -> HashMap<u32, String> {
    let mut existing = HashMap::new();
    let Ok(text) = std::fs::read_to_string(config_vdf_path.as_ref()) else {
        return existing;
    };
    let Some((brace_pos, closing_pos)) = locate_depots_braces(&text) else {
        return existing;
    };
    let inner = &text[brace_pos + 1..closing_pos];
    for cap in re_depot_pair().captures_iter(inner) {
        if let (Some(dep_m), Some(key_m)) = (cap.get(1), cap.get(2)) {
            if let Ok(did) = dep_m.as_str().parse::<u32>() {
                existing.insert(did, key_m.as_str().to_ascii_lowercase());
            }
        }
    }
    existing
}

fn find_depots_key(text: &str) -> Option<usize> {
    text.find("\"depots\"").or_else(|| text.find("\"Depots\""))
}

fn find_named_block_braces(text: &str, key_pos: usize) -> Option<(usize, usize)> {
    let rel_brace = text[key_pos..].find('{')?;
    let brace_pos = key_pos + rel_brace;

    let mut depth = 0i32;
    let mut in_str = false;
    let mut escape = false;

    for (rel, ch) in text[brace_pos..].char_indices() {
        if escape {
            escape = false;
            continue;
        }
        if ch == '\\' {
            escape = true;
            continue;
        }
        if ch == '"' {
            in_str = !in_str;
            continue;
        }
        if !in_str {
            if ch == '{' {
                depth += 1;
            } else if ch == '}' {
                depth -= 1;
                if depth == 0 {
                    return Some((brace_pos, brace_pos + rel));
                }
            }
        }
    }
    None
}

fn locate_depots_braces(text: &str) -> Option<(usize, usize)> {
    let depots_pos = find_depots_key(text)?;
    find_named_block_braces(text, depots_pos)
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CompatMappingEntry {
    pub name: String,
    pub config: String,
    pub priority: String,
}

fn re_compat_entry() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#""(\d+)"\s*\{([^}]*)\}"#).unwrap_or_else(|_| unreachable!("static regex"))
    })
}

fn re_kv_field() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#""([^"]+)"\s+"([^"]*)""#).unwrap_or_else(|_| unreachable!("static regex"))
    })
}

fn parse_compat_mapping_block(inner: &str) -> BTreeMap<u32, CompatMappingEntry> {
    let mut out = BTreeMap::new();
    for cap in re_compat_entry().captures_iter(inner) {
        let Some(aid) = cap.get(1).and_then(|m| m.as_str().parse::<u32>().ok()) else {
            continue;
        };
        let body = cap.get(2).map(|m| m.as_str()).unwrap_or("");
        let mut name = String::new();
        let mut config = String::new();
        let mut priority = if aid == 0 { "75" } else { "250" }.to_string();
        for fcap in re_kv_field().captures_iter(body) {
            let k = fcap.get(1).map(|m| m.as_str()).unwrap_or("");
            let v = fcap.get(2).map(|m| m.as_str()).unwrap_or("");
            if k.eq_ignore_ascii_case("name") {
                name = v.to_string();
            } else if k.eq_ignore_ascii_case("config") {
                config = v.to_string();
            } else if k.eq_ignore_ascii_case("priority") {
                priority = v.to_string();
            }
        }
        if !name.is_empty() {
            out.insert(
                aid,
                CompatMappingEntry {
                    name,
                    config,
                    priority,
                },
            );
        }
    }
    out
}

/// Reads Steam's `"CompatToolMapping"` entries from `config.vdf` (`appid -> CompatMappingEntry`,
/// where `0` is the global Steam Play default).
pub fn read_compat_tool_mappings<P: AsRef<Path>>(
    config_vdf_path: P,
) -> BTreeMap<u32, CompatMappingEntry> {
    let Ok(text) = std::fs::read_to_string(config_vdf_path.as_ref()) else {
        return BTreeMap::new();
    };
    let Some(pos) = text.find("\"CompatToolMapping\"") else {
        return BTreeMap::new();
    };
    let Some((brace_pos, closing_pos)) = find_named_block_braces(&text, pos) else {
        return BTreeMap::new();
    };
    parse_compat_mapping_block(&text[brace_pos + 1..closing_pos])
}

/// Surgically updates Steam's `"CompatToolMapping"` block in `config.vdf` for `appid`
/// (with priority `"250"` for an app or `"75"` for global default `0`), preserving all
/// unrelated sections of `config.vdf` byte-for-byte.
pub fn set_compat_tool_mapping<P: AsRef<Path>>(
    config_vdf_path: P,
    appid: u32,
    tool_name: &str,
    also_set_global_if_missing: bool,
) -> Result<bool, DepotKeyError> {
    let path = config_vdf_path.as_ref();
    if !path.is_file() {
        return Ok(false);
    }
    let clean_tool = tool_name.trim();
    if clean_tool.is_empty()
        || !clean_tool
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        return Ok(false);
    }

    let mut text = std::fs::read_to_string(path)?;
    let mut block_pos = text.find("\"CompatToolMapping\"");
    if block_pos.is_none() {
        let Some(m) = re_steam_block().find(&text) else {
            return Ok(false);
        };
        let indent = "\t\t\t\t";
        let empty = format!("\n{indent}\"CompatToolMapping\"\n{indent}{{\n{indent}}}");
        text.insert_str(m.end(), &empty);
        block_pos = text.find("\"CompatToolMapping\"");
    }
    let Some(compat_pos) = block_pos else {
        return Ok(false);
    };
    let Some((brace_pos, closing_pos)) = find_named_block_braces(&text, compat_pos) else {
        return Ok(false);
    };

    let mut mappings = parse_compat_mapping_block(&text[brace_pos + 1..closing_pos]);
    let mut changed = false;

    if also_set_global_if_missing && !mappings.contains_key(&0) {
        mappings.insert(
            0,
            CompatMappingEntry {
                name: clean_tool.to_string(),
                config: String::new(),
                priority: "75".to_string(),
            },
        );
        changed = true;
    }

    let desired = CompatMappingEntry {
        name: clean_tool.to_string(),
        config: String::new(),
        priority: if appid == 0 { "75" } else { "250" }.to_string(),
    };
    if mappings.get(&appid) != Some(&desired) {
        mappings.insert(appid, desired);
        changed = true;
    }

    if !changed {
        return Ok(false);
    }

    let mut block = String::with_capacity(mappings.len() * 128 + 64);
    block.push_str("\t\t\t\t\"CompatToolMapping\"\n\t\t\t\t{\n");
    for (aid, entry) in &mappings {
        let esc_name = escape_kv_str(&entry.name);
        let esc_cfg = escape_kv_str(&entry.config);
        let esc_prio = escape_kv_str(&entry.priority);
        block.push_str(&format!(
            "\t\t\t\t\t\"{aid}\"\n\t\t\t\t\t{{\n\t\t\t\t\t\t\"name\"\t\t\"{esc_name}\"\n\t\t\t\t\t\t\"config\"\t\t\"{esc_cfg}\"\n\t\t\t\t\t\t\"priority\"\t\t\"{esc_prio}\"\n\t\t\t\t\t}}\n"
        ));
    }
    block.push_str("\t\t\t\t}");

    let line_start = text[..compat_pos].rfind('\n').map(|i| i + 1).unwrap_or(0);
    let mut new_text = String::with_capacity(text.len() + block.len());
    new_text.push_str(&text[..line_start]);
    new_text.push_str(&block);
    new_text.push_str(&text[closing_pos + 1..]);

    atomic_write(path, new_text.as_bytes(), None)?;
    Ok(true)
}

/// Surgically synchronizes depot decryption keys into Steam's `config.vdf` (`"depots"` block)
/// without re-serializing unrelated sections of Valve's `config.vdf`.
/// Skips writing altogether if no new or changed keys were found.
pub fn sync_config_vdf<P: AsRef<Path>>(
    config_vdf_path: P,
    keys_map: &HashMap<u32, (u32, String)>,
) -> Result<usize, DepotKeyError> {
    let path = config_vdf_path.as_ref();
    if !path.is_file() {
        return Ok(0);
    }

    let mut text = std::fs::read_to_string(path)?;
    let mut depots_pos = find_depots_key(&text);
    if depots_pos.is_none() {
        let Some(m) = re_steam_block().find(&text) else {
            return Ok(0);
        };
        let indent = "\t\t\t\t";
        let block = format!("\n{indent}\"depots\"\n{indent}{{\n{indent}}}");
        text.insert_str(m.end(), &block);
        depots_pos = find_depots_key(&text);
    }
    let Some(depots_pos) = depots_pos else {
        return Ok(0);
    };

    let Some((brace_pos, closing_pos)) = locate_depots_braces(&text) else {
        return Ok(0);
    };

    let inner = &text[brace_pos + 1..closing_pos];
    let mut existing: BTreeMap<u32, String> = BTreeMap::new();
    for cap in re_depot_pair().captures_iter(inner) {
        if let (Some(dep_m), Some(key_m)) = (cap.get(1), cap.get(2)) {
            if let Ok(did) = dep_m.as_str().parse::<u32>() {
                existing.insert(did, key_m.as_str().to_ascii_lowercase());
            }
        }
    }

    let mut injected = 0usize;
    for (&depot_id, (_, key_hex)) in keys_map {
        if key_hex.len() != 64 || !key_hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            continue;
        }
        let lower = key_hex.to_ascii_lowercase();
        if existing.get(&depot_id) != Some(&lower) {
            existing.insert(depot_id, lower);
            injected += 1;
        }
    }

    if injected == 0 {
        return Ok(0);
    }

    let mut block = String::with_capacity(existing.len() * 100 + 64);
    block.push_str("\t\t\t\t\"depots\"\n\t\t\t\t{\n");
    for (dep_id, key) in &existing {
        block.push_str(&format!(
            "\t\t\t\t\t\"{dep_id}\"\n\t\t\t\t\t{{\n\t\t\t\t\t\t\"DecryptionKey\"\t\t\"{key}\"\n\t\t\t\t\t}}\n"
        ));
    }
    block.push_str("\t\t\t\t}");

    let depots_line_start = text[..depots_pos]
        .rfind('\n')
        .map(|i| i + 1)
        .unwrap_or(0);
    let mut new_text = String::with_capacity(text.len() + block.len());
    new_text.push_str(&text[..depots_line_start]);
    new_text.push_str(&block);
    new_text.push_str(&text[closing_pos + 1..]);

    atomic_write(path, new_text.as_bytes(), None)?;
    Ok(injected)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sync_config_vdf_preserves_unrelated_escaped_values_and_is_idempotent() {
        let mut rnd = [0u8; 6];
        let _ = getrandom::getrandom(&mut rnd);
        let dir = std::env::temp_dir().join(format!("maclua_dk_{}", hex::encode(rnd)));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = dir.join("config.vdf");

        let original = r#""InstallConfigStore"
{
	"Software"
	{
		"Valve"
		{
			"Steam"
			{
				"AutoUpdateWindowEnabled"		"0"
				"SomeEscaped"		"C:\\Path\\\"Quoted\""
				"depots"
				{
					"100"
					{
						"DecryptionKey"		"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
					}
				}
			}
		}
	}
}
"#;
        std::fs::write(&cfg, original).unwrap();

        let mut map = HashMap::new();
        map.insert(200, (10, "b".repeat(64)));
        let added = sync_config_vdf(&cfg, &map).unwrap();
        assert_eq!(added, 1);

        let updated = std::fs::read_to_string(&cfg).unwrap();
        // Unrelated escaped value untouched byte-for-byte
        assert!(updated.contains(r#""SomeEscaped"		"C:\\Path\\\"Quoted\"""#));
        assert!(updated.contains(&"a".repeat(64)));
        assert!(updated.contains(&"b".repeat(64)));

        // Second sync is a no-op
        assert_eq!(sync_config_vdf(&cfg, &map).unwrap(), 0);

        // CompatToolMapping surgical update preserves escaped fields and depots
        assert!(set_compat_tool_mapping(&cfg, 1030300, "notproton-fex-rosetta", true).unwrap());
        assert!(!set_compat_tool_mapping(&cfg, 1030300, "notproton-fex-rosetta", true).unwrap());
        let mappings = read_compat_tool_mappings(&cfg);
        assert_eq!(mappings.get(&0).map(|e| e.name.as_str()), Some("notproton-fex-rosetta"));
        assert_eq!(mappings.get(&0).map(|e| e.priority.as_str()), Some("75"));
        assert_eq!(
            mappings.get(&1030300).map(|e| e.name.as_str()),
            Some("notproton-fex-rosetta")
        );
        assert_eq!(mappings.get(&1030300).map(|e| e.priority.as_str()), Some("250"));
        let final_txt = std::fs::read_to_string(&cfg).unwrap();
        assert!(final_txt.contains(r#""SomeEscaped"		"C:\\Path\\\"Quoted\"""#));
        assert!(final_txt.contains(&"b".repeat(64)));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
