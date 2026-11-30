//! Parser and merger for Steam plugin Lua files in `stplug-in/<appid>.lua`.
//!
//! Properly strips Lua line comments (`-- ...`) and long block comments (`--[=[ ... ]=]`)
//! and neutralizes long strings (`[[ ... ]]`) before extracting line-initial declarations:
//! - Depot decryption keys: `addappid(id, flag, "hex64")`
//! - Bare appids: `addappid(id)`
//! - Manifest GIDs: `setManifestid(depot, "gid")`

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::OnceLock;

use regex::Regex;

#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ParsedLua {
    pub keys: HashMap<u32, String>,
    pub manifests: HashMap<u32, String>,
    pub bare: Vec<u32>,
}

fn re_add_bare() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)^addappid\s*\(\s*(\d+)\s*\)\s*;?\s*$")
            .unwrap_or_else(|_| unreachable!("static regex"))
    })
}

fn re_add_key() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"(?i)^addappid\s*\(\s*(\d+)\s*,\s*\d+\s*,\s*["']([0-9a-fA-F]{64})["']\s*\)\s*;?\s*$"#)
            .unwrap_or_else(|_| unreachable!("static regex"))
    })
}

fn re_set_manifest() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"(?i)^setManifestid\s*\(\s*(\d+)\s*,\s*["']?(\d+)["']?"#)
            .unwrap_or_else(|_| unreachable!("static regex"))
    })
}

/// Checks if `s` starts with `--[=*[` and returns the matching closing delimiter `]=*]`.
fn match_long_comment_open(s: &str) -> Option<(usize, String)> {
    let rest = s.strip_prefix("--[")?;
    let eq_count = rest.bytes().take_while(|&b| b == b'=').count();
    if rest.as_bytes().get(eq_count) == Some(&b'[') {
        let open_len = 3 + eq_count + 1;
        let closer = format!("]{}]", "=".repeat(eq_count));
        Some((open_len, closer))
    } else {
        None
    }
}

/// Neutralizes inline Lua long strings (`[=[ ... ]=]`) outside of comments.
fn strip_long_strings(line: &str) -> String {
    let bytes = line.as_bytes();
    let mut out = String::with_capacity(line.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'[' {
            let mut eq = 0;
            while i + 1 + eq < bytes.len() && bytes[i + 1 + eq] == b'=' {
                eq += 1;
            }
            if i + 1 + eq < bytes.len() && bytes[i + 1 + eq] == b'[' {
                let closer = format!("]{}]", "=".repeat(eq));
                let body_start = i + 2 + eq;
                if let Some(end_rel) = line[body_start..].find(&closer) {
                    out.push(' ');
                    i = body_start + end_rel + closer.len();
                    continue;
                }
            }
        }
        // Advance one UTF-8 char
        if let Some(ch) = line[i..].chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    out
}

/// Strips comments from a single line, tracking multiline `--[=[ ... ]=]` blocks.
fn strip_line_comments(raw: &str, in_block: &mut Option<String>) -> String {
    let mut line = raw;

    if let Some(closer) = in_block.clone() {
        if let Some(end) = line.find(&closer) {
            line = &line[end + closer.len()..];
            *in_block = None;
        } else {
            return String::new();
        }
    }

    let mut result = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(idx) = rest.find("--") {
        result.push_str(&rest[..idx]);
        let tail = &rest[idx..];
        if let Some((open_len, closer)) = match_long_comment_open(tail) {
            let after_open = &tail[open_len..];
            if let Some(end) = after_open.find(&closer) {
                rest = &after_open[end + closer.len()..];
                continue;
            }
            *in_block = Some(closer);
            return strip_long_strings(&result);
        }
        // Single-line comment extends to EOL
        return strip_long_strings(&result);
    }
    result.push_str(rest);
    strip_long_strings(&result)
}

/// Parses a Steam `.lua` plugin file, ignoring commented-out declarations.
pub fn parse_lua(content: &str) -> ParsedLua {
    let mut keys = HashMap::new();
    let mut manifests = HashMap::new();
    let mut bare_set = BTreeSet::new();
    let mut in_block: Option<String> = None;

    for raw in content.lines() {
        let stripped = strip_line_comments(raw, &mut in_block);
        let line = stripped.trim();
        if line.is_empty() {
            continue;
        }

        if let Some(cap) = re_add_bare().captures(line) {
            if let Some(id) = cap.get(1).and_then(|m| m.as_str().parse::<u32>().ok()) {
                if id > 0 {
                    bare_set.insert(id);
                }
            }
            continue;
        }

        if let Some(cap) = re_add_key().captures(line) {
            if let (Some(id), Some(key)) = (
                cap.get(1).and_then(|m| m.as_str().parse::<u32>().ok()),
                cap.get(2),
            ) {
                if id > 0 {
                    keys.insert(id, key.as_str().to_ascii_lowercase());
                }
            }
            continue;
        }

        if let Some(cap) = re_set_manifest().captures(line) {
            if let (Some(dep), Some(gid_m)) = (
                cap.get(1).and_then(|m| m.as_str().parse::<u32>().ok()),
                cap.get(2),
            ) {
                if dep > 0 {
                    let trimmed_gid = gid_m.as_str().trim_start_matches('0');
                    let gid = if trimmed_gid.is_empty() {
                        "0".to_string()
                    } else {
                        trimmed_gid.to_string()
                    };
                    manifests.insert(dep, gid);
                }
            }
        }
    }

    ParsedLua {
        keys,
        manifests,
        bare: bare_set.into_iter().collect(),
    }
}

/// Merges two `.lua` files, preserving all depot keys and bare `addappid`s from
/// `secondary` that are missing in `primary` (e.g., when switching Sushi <-> Hubcap).
pub fn merge_lua(primary: &str, secondary: &str) -> String {
    if secondary.is_empty() {
        return primary.to_string();
    }
    if primary.is_empty() {
        return secondary.to_string();
    }

    let p1 = parse_lua(primary);
    let p2 = parse_lua(secondary);

    let mut extra_lines = Vec::new();
    let p2_keys: BTreeMap<u32, &String> = p2.keys.iter().map(|(&k, v)| (k, v)).collect();
    for (dep, key) in p2_keys {
        if !p1.keys.contains_key(&dep) {
            extra_lines.push(format!("addappid({dep}, 1, \"{key}\")"));
        }
    }

    let mut covered: HashSet<u32> = p1.bare.iter().copied().collect();
    covered.extend(p1.keys.keys().copied());
    covered.extend(p2.keys.keys().copied());

    let mut p2_bare = p2.bare;
    p2_bare.sort_unstable();
    for aid in p2_bare {
        if !covered.contains(&aid) {
            extra_lines.push(format!("addappid({aid})"));
        }
    }

    if extra_lines.is_empty() {
        return primary.to_string();
    }

    let sep = if primary.ends_with('\n') { "" } else { "\n" };
    let trail = if primary.ends_with('\n') { "\n" } else { "" };
    format!("{primary}{sep}{}{trail}", extra_lines.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_declarations_and_ignores_comments() {
        let script = r#"
            -- Test Lua Plugin
            addappid(400)
            -- addappid(999)
            --[[
                addappid(888)
                addappid(889, 1, "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
            ]]
            addappid(401, 1, "0123456789ABCDEF0123456789ABCDEF0123456789ABCDEF0123456789ABCDEF")
            -- setManifestid(401, "999999999")
            setManifestid(402, "000123456789")
        "#;
        let parsed = parse_lua(script);
        assert_eq!(parsed.bare, vec![400]);
        assert!(!parsed.keys.contains_key(&889));
        assert_eq!(
            parsed.keys.get(&401).map(String::as_str),
            Some("0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef")
        );
        assert!(!parsed.manifests.contains_key(&401));
        assert_eq!(
            parsed.manifests.get(&402).map(String::as_str),
            Some("123456789")
        );
    }

    #[test]
    fn merge_lua_preserves_missing_keys_and_bare_ids() {
        let k1 = "1".repeat(64);
        let k2 = "2".repeat(64);
        let primary = format!("addappid(100)\naddappid(101, 1, \"{k1}\")\n");
        let secondary = format!("addappid(100)\naddappid(200)\naddappid(102, 1, \"{k2}\")\n");

        let merged = merge_lua(&primary, &secondary);
        let parsed = parse_lua(&merged);
        assert!(parsed.keys.contains_key(&101));
        assert!(parsed.keys.contains_key(&102));
        assert!(parsed.bare.contains(&100));
        assert!(parsed.bare.contains(&200));
    }
}
