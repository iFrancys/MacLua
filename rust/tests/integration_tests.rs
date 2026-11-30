//! End-to-end integration tests for MacLua 100% Rust engine and Axum bridge daemon.

use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use parking_lot::Mutex;
use sha1::{Digest, Sha1};
use tower::ServiceExt;

use maclua::engine::adler::steam_adler32;
use maclua::engine::bkv::{ser_node, BkvNode};
use maclua::engine::license::{has_forged_package, load_groups, HEADER_LEN};
use maclua::engine::manifest::{METADATA_MAGIC, PAYLOAD_MAGIC, TERMINAL_MAGIC};
use maclua::engine::queue::DownloadQueue;
use maclua::engine::{appinfo, ensure, install, license};
use maclua::server::app::build_app;
use maclua::server::auth::get_or_create_token;
use maclua::server::routes::AppState;
use maclua::storage::db::Database;
use maclua::util::paths::MacLuaPaths;

fn fresh_home(tag: &str) -> (PathBuf, MacLuaPaths) {
    let mut rnd = [0u8; 6];
    let _ = getrandom::getrandom(&mut rnd);
    let dir = std::env::temp_dir().join(format!(
        "maclua_int_{tag}_{}_{}",
        std::process::id(),
        hex::encode(rnd)
    ));
    fs::create_dir_all(&dir).unwrap();
    let paths = MacLuaPaths::from_home(&dir);
    (dir, paths)
}

fn synthetic_packageinfo_bytes() -> Vec<u8> {
    let mut header = vec![0u8; HEADER_LEN];
    header[0..4].copy_from_slice(&0x0656_5528u32.to_le_bytes());
    header[4..8].copy_from_slice(&1u32.to_le_bytes());

    let pkg0 = BkvNode::Section(
        "0".into(),
        vec![
            BkvNode::Int32("packageid".into(), 0),
            BkvNode::Section("appids".into(), vec![BkvNode::Int32("0".into(), 730)]),
            BkvNode::Section("depotids".into(), vec![BkvNode::Int32("0".into(), 731)]),
        ],
    );
    let mut body = Vec::new();
    ser_node(&pkg0, &mut body).unwrap();
    body.push(0x08);
    let sha = Sha1::digest(&body);
    header[0x0C..0x20].copy_from_slice(&sha);

    let mut out = Vec::new();
    out.extend_from_slice(&header);
    out.extend_from_slice(&body);
    out.extend_from_slice(&[0xFF, 0xFF, 0xFF, 0xFF]);
    out
}

fn pb_varint(mut n: u64) -> Vec<u8> {
    let mut out = Vec::new();
    loop {
        let b = (n & 0x7F) as u8;
        n >>= 7;
        if n != 0 {
            out.push(b | 0x80);
        } else {
            out.push(b);
            break;
        }
    }
    out
}

fn pb_tag(field: u64, wire: u64) -> Vec<u8> {
    pb_varint((field << 3) | wire)
}

fn pb_bytes(field: u64, data: &[u8]) -> Vec<u8> {
    let mut out = pb_tag(field, 2);
    out.extend_from_slice(&pb_varint(data.len() as u64));
    out.extend_from_slice(data);
    out
}

fn pb_uvar(field: u64, val: u64) -> Vec<u8> {
    let mut out = pb_tag(field, 0);
    out.extend_from_slice(&pb_varint(val));
    out
}

fn pb_fixed32(field: u64, val: u32) -> Vec<u8> {
    let mut out = pb_tag(field, 5);
    out.extend_from_slice(&val.to_le_bytes());
    out
}

fn synthetic_manifest(depot: u32, gid: u64, rel_name: &str, content: &[u8]) -> Vec<u8> {
    let crc = steam_adler32(content);
    let mut chunk = Vec::new();
    chunk.extend_from_slice(&pb_bytes(1, &[0x11; 20]));
    chunk.extend_from_slice(&pb_fixed32(2, crc));
    chunk.extend_from_slice(&pb_uvar(3, 0));
    chunk.extend_from_slice(&pb_uvar(4, content.len() as u64));
    chunk.extend_from_slice(&pb_uvar(5, content.len() as u64));

    let mut file_entry = Vec::new();
    file_entry.extend_from_slice(&pb_bytes(1, rel_name.as_bytes()));
    file_entry.extend_from_slice(&pb_uvar(2, content.len() as u64));
    file_entry.extend_from_slice(&pb_uvar(3, 0));
    file_entry.extend_from_slice(&pb_bytes(6, &chunk));

    let payload = pb_bytes(1, &file_entry);
    let mut meta = Vec::new();
    meta.extend_from_slice(&pb_uvar(1, depot as u64));
    meta.extend_from_slice(&pb_uvar(2, gid));
    meta.extend_from_slice(&pb_uvar(3, 1_700_000_000));
    meta.extend_from_slice(&pb_uvar(4, 0));

    let mut out = Vec::new();
    out.extend_from_slice(&PAYLOAD_MAGIC.to_le_bytes());
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out.extend_from_slice(&payload);
    out.extend_from_slice(&METADATA_MAGIC.to_le_bytes());
    out.extend_from_slice(&(meta.len() as u32).to_le_bytes());
    out.extend_from_slice(&meta);
    out.extend_from_slice(&TERMINAL_MAGIC.to_le_bytes());
    out
}

#[tokio::test]
async fn bridge_auth_cors_and_settings_integration() {
    let (home, paths) = fresh_home("http");
    let db = Arc::new(Mutex::new(Database::open(":memory:").unwrap()));
    let token = Arc::new(get_or_create_token(&paths).unwrap());
    let http_client = reqwest::Client::new();
    let queue = DownloadQueue::new(Arc::clone(&db), paths.clone(), http_client.clone());

    let state = Arc::new(AppState {
        db,
        http_client,
        paths: paths.clone(),
        queue,
        token: Arc::clone(&token),
    });
    let app = build_app(state);

    // 1. /health is public
    let resp = app
        .clone()
        .oneshot(Request::builder().uri("/health").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    // 2. /icon is public and serves raw PNG
    let resp = app
        .clone()
        .oneshot(Request::builder().uri("/icon").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(resp.headers().get("content-type").unwrap(), "image/png");

    // 3. Unauthenticated /settings is rejected with 401
    let resp = app
        .clone()
        .oneshot(Request::builder().uri("/settings").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

    // 4. Query-string ?token= is REJECTED on non-SSE routes
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/settings?token={}", token))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

    // 5. Authenticated POST /settings updates hubcap_key & morrenus_key independently
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/settings")
                .header("content-type", "application/json")
                .header("x-maclua-token", token.as_str())
                .body(Body::from(
                    r#"{"hubcap_key":"smm_test_key_99","morrenus_key":"morrenus_key_42","theme":"cyberpunk"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body = axum::body::to_bytes(resp.into_body(), 1024 * 64)
        .await
        .unwrap();
    let val: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(val["settings"]["hubcap_key"], "smm_test_key_99");
    assert_eq!(val["settings"]["morrenus_key"], "morrenus_key_42");
    assert_eq!(val["settings"]["theme"], "cyberpunk");
    assert!(paths.config_json_path().is_file());

    // 5b. GET /api-list exposes both Hubcap and Morrenus as separate sources
    let resp_api = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api-list")
                .header("x-maclua-token", token.as_str())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp_api.status(), StatusCode::OK);
    let api_body = axum::body::to_bytes(resp_api.into_body(), 1024 * 64)
        .await
        .unwrap();
    let api_val: serde_json::Value = serde_json::from_slice(&api_body).unwrap();
    let ids: Vec<&str> = api_val["sources"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|s| s["id"].as_str())
        .collect();
    assert!(ids.contains(&"auto"));
    assert!(ids.contains(&"hubcap"));
    assert!(ids.contains(&"morrenus"));

    // 5c. GET /notproton/status returns hardware, license notice, and free alternatives
    let resp_np = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/notproton/status")
                .header("x-maclua-token", token.as_str())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp_np.status(), StatusCode::OK);
    let np_body = axum::body::to_bytes(resp_np.into_body(), 1024 * 64)
        .await
        .unwrap();
    let np_val: serde_json::Value = serde_json::from_slice(&np_body).unwrap();
    assert_eq!(np_val["ok"], true);
    assert!(np_val["status"]["license_notice"]
        .as_str()
        .unwrap()
        .contains("GPLv3"));
    assert!(!np_val["status"]["free_alternatives"]
        .as_array()
        .unwrap()
        .is_empty());

    // 5d. POST /notproton/configure writes CompatToolMapping surgically into config.vdf
    fs::create_dir_all(paths.steam_config_dir()).unwrap();
    fs::write(
        paths.config_vdf_path(),
        "\"InstallConfigStore\"\n{\n\t\"Software\"\n\t{\n\t\t\"Valve\"\n\t\t{\n\t\t\t\"Steam\"\n\t\t\t{\n\t\t\t\t\"depots\"\n\t\t\t\t{\n\t\t\t\t}\n\t\t\t}\n\t\t}\n\t}\n}\n",
    )
    .unwrap();
    let resp_cfg = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/notproton/configure")
                .header("content-type", "application/json")
                .header("x-maclua-token", token.as_str())
                .body(Body::from(r#"{"appid":1030300,"tool":"notproton-fex-rosetta"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp_cfg.status(), StatusCode::OK);
    let cfg_body = axum::body::to_bytes(resp_cfg.into_body(), 1024 * 64)
        .await
        .unwrap();
    let cfg_val: serde_json::Value = serde_json::from_slice(&cfg_body).unwrap();
    assert_eq!(cfg_val["ok"], true);
    assert_eq!(cfg_val["tool_name"], "notproton-fex-rosetta");
    let mapped = maclua::engine::depotkeys::read_compat_tool_mappings(paths.config_vdf_path());
    assert_eq!(
        mapped.get(&1_030_300).map(|e| e.name.as_str()),
        Some("notproton-fex-rosetta")
    );

    // 6. CORS preflight accepts Steam Store origin and rejects evil origin
    let resp_ok = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::OPTIONS)
                .uri("/settings")
                .header("origin", "https://store.steampowered.com")
                .header("access-control-request-method", "POST")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        resp_ok.headers().get("access-control-allow-origin").unwrap(),
        "https://store.steampowered.com"
    );

    let resp_evil = app
        .oneshot(
            Request::builder()
                .method(Method::OPTIONS)
                .uri("/settings")
                .header("origin", "https://evil.attacker")
                .header("access-control-request-method", "POST")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert!(resp_evil.headers().get("access-control-allow-origin").is_none());

    let _ = fs::remove_dir_all(&home);
}

#[test]
fn end_to_end_import_ensure_and_verify_pipeline() {
    let (home, paths) = fresh_home("pipeline");
    fs::create_dir_all(paths.appcache_dir()).unwrap();
    fs::create_dir_all(paths.steam_config_dir()).unwrap();
    fs::create_dir_all(paths.steamapps_dir()).unwrap();

    // Seed synthetic packageinfo.vdf & config.vdf
    fs::write(paths.packageinfo_path(), synthetic_packageinfo_bytes()).unwrap();
    fs::write(
        paths.config_vdf_path(),
        "\"InstallConfigStore\"\n{\n\t\"Software\"\n\t{\n\t\t\"Valve\"\n\t\t{\n\t\t\t\"Steam\"\n\t\t\t{\n\t\t\t\t\"depots\"\n\t\t\t\t{\n\t\t\t\t}\n\t\t\t}\n\t\t}\n\t}\n}\n",
    )
    .unwrap();

    // Seed a broken ghost appmanifest_999.acf (StateFlags 2, SizeOnDisk 0, empty folder)
    install::create_appmanifest(paths.steamapps_dir(), 999, "Ghost", "Ghost", 1, "0").unwrap();

    // Import app 400 with real binary manifest for depot 401
    let file_bytes = b"Portal test binary payload for Adler-32 verification!";
    let mf_bytes = synthetic_manifest(401, 55555, "bin/portal.dat", file_bytes);
    let mut manifests = HashMap::new();
    manifests.insert("401_55555.manifest".into(), mf_bytes);
    let lua_txt = format!(
        "addappid(400)\naddappid(401, 1, \"{}\")\n-- setManifestid(401, \"111\")\n",
        "ab".repeat(32)
    );

    let import_rep = install::import_lua(400, &lua_txt, &manifests, &paths).unwrap();
    assert_eq!(import_rep.manifests, vec!["401_55555.manifest"]);

    // Run single-flight ensure
    let ens = ensure::ensure(&paths, true).unwrap();
    assert!(!ens.concurrent);
    assert_eq!(ens.apps, vec![400]);
    assert_eq!(ens.added_apps, vec![400]);
    assert_eq!(ens.added_depots, vec![401]);
    assert_eq!(ens.staged, vec!["401_55555.manifest"]);
    assert_eq!(ens.depot_keys_synced, 1);
    assert!(ens.cleaned_manifests.contains(&999));
    assert!(has_forged_package(paths.packageinfo_path()));
    assert!(paths.depotcache_dir().join("401_55555.manifest").is_file());

    // Place game files + patched appmanifest_400.acf and verify streaming Adler-32 check
    let acf = install::create_appmanifest(paths.steamapps_dir(), 400, "Portal", "Portal", 10, "0")
        .unwrap();
    let mut dep_info = std::collections::BTreeMap::new();
    dep_info.insert(401u32, ("55555".into(), file_bytes.len() as u64));
    install::patch_appmanifest(&acf, &dep_info, file_bytes.len() as u64, Some(10)).unwrap();

    let game_file = paths.steamapps_dir().join("common/Portal/bin/portal.dat");
    fs::create_dir_all(game_file.parent().unwrap()).unwrap();
    fs::write(&game_file, file_bytes).unwrap();

    let bad = install::verify_app(400, &paths).unwrap();
    assert!(bad.is_empty(), "expected clean verification, got {bad:?}");

    // Flip 1 byte and verify detection
    let mut corrupted = file_bytes.to_vec();
    corrupted[0] ^= 0xFF;
    fs::write(&game_file, &corrupted).unwrap();
    let bad2 = install::verify_app(400, &paths).unwrap();
    assert_eq!(bad2, vec!["bin/portal.dat"]);

    // Remove 400.lua -> ensure prunes 400/401 while keeping native Steam 730
    fs::remove_file(paths.stplug_in_dir().join("400.lua")).unwrap();
    let ens2 = ensure::ensure(&paths, true).unwrap();
    assert_eq!(ens2.removed_apps, vec![400]);
    assert_eq!(ens2.removed_depots, vec![401]);
    assert!(!has_forged_package(paths.packageinfo_path()));
    let (missing_native, _) = license::check_missing(
        paths.packageinfo_path(),
        &[730u32].into_iter().collect(),
        &[731u32].into_iter().collect(),
    )
    .unwrap();
    assert!(missing_native.is_empty());

    let _ = fs::remove_dir_all(&home);
}

#[test]
fn macos_key_validator_catches_windows_only_lua_and_accepts_config_vdf_key() {
    let (home, paths) = fresh_home("macos_keys");
    fs::create_dir_all(paths.appcache_dir()).unwrap();
    fs::create_dir_all(paths.steam_config_dir()).unwrap();
    fs::create_dir_all(paths.stplug_in_dir()).unwrap();

    // Build synthetic v29 appinfo.vdf for app 1030300 with depot 1030301 (windows) and 1030302 (macos)
    let strings = [
        "appinfo", "appid", "depots", "1030301", "1030302", "config", "oslist",
    ];
    let mut vdf = Vec::new();
    // Section "appinfo" (0)
    vdf.push(0x00);
    vdf.extend_from_slice(&0u32.to_le_bytes());
    // Int32 "appid" (1) = 1030300
    vdf.push(0x02);
    vdf.extend_from_slice(&1u32.to_le_bytes());
    vdf.extend_from_slice(&1_030_300i32.to_le_bytes());
    // Section "depots" (2)
    vdf.push(0x00);
    vdf.extend_from_slice(&2u32.to_le_bytes());
    // Depot 1030301 (3) -> config (5) -> oslist (6) = "windows"
    vdf.push(0x00);
    vdf.extend_from_slice(&3u32.to_le_bytes());
    vdf.push(0x00);
    vdf.extend_from_slice(&5u32.to_le_bytes());
    vdf.push(0x01);
    vdf.extend_from_slice(&6u32.to_le_bytes());
    vdf.extend_from_slice(b"windows\0");
    vdf.push(0x08);
    vdf.push(0x08);
    // Depot 1030302 (4) -> config (5) -> oslist (6) = "macos"
    vdf.push(0x00);
    vdf.extend_from_slice(&4u32.to_le_bytes());
    vdf.push(0x00);
    vdf.extend_from_slice(&5u32.to_le_bytes());
    vdf.push(0x01);
    vdf.extend_from_slice(&6u32.to_le_bytes());
    vdf.extend_from_slice(b"macos\0");
    vdf.push(0x08);
    vdf.push(0x08);
    vdf.push(0x08); // close depots
    vdf.push(0x08); // close appinfo
    vdf.push(0x08); // close root

    let rec_size = (60 + vdf.len()) as u32;
    let str_off = (16 + 8 + rec_size as usize + 4) as u64;
    let mut ai_file = Vec::new();
    ai_file.extend_from_slice(&appinfo::MAGIC_V29.to_le_bytes());
    ai_file.extend_from_slice(&1u32.to_le_bytes());
    ai_file.extend_from_slice(&str_off.to_le_bytes());
    ai_file.extend_from_slice(&1_030_300u32.to_le_bytes());
    ai_file.extend_from_slice(&rec_size.to_le_bytes());
    ai_file.extend_from_slice(&[0u8; 60]);
    ai_file.extend_from_slice(&vdf);
    ai_file.extend_from_slice(&0u32.to_le_bytes());
    ai_file.extend_from_slice(&(strings.len() as u32).to_le_bytes());
    for s in strings {
        ai_file.extend_from_slice(s.as_bytes());
        ai_file.push(0);
    }
    fs::write(paths.appinfo_path(), &ai_file).unwrap();

    // Windows-only lua (like Sushi): only has 1030301, missing macOS depot 1030302!
    let win_lua = format!(
        "addappid(1030300)\naddappid(1030301, 0, \"{}\")\n",
        "aa".repeat(32)
    );
    fs::write(paths.stplug_in_dir().join("1030300.lua"), &win_lua).unwrap();

    let status_missing = install::check_macos_keys(&paths, 1_030_300, None);
    assert!(!status_missing.ready);
    assert_eq!(status_missing.macos_depots, vec![1_030_302]);
    assert_eq!(status_missing.missing_keys, vec![1_030_302]);

    // Platform analysis flags this Windows-only lua as a Windows manifest
    let plat_win = install::analyze_app_platform(&paths, 1_030_300, None, None);
    assert!(plat_win.is_windows_manifest);
    assert!(!plat_win.is_windows_only_game);
    assert_eq!(plat_win.effective_platform, "windows");

    // Once macOS key 1030302 is added (e.g. merged from another source or config.vdf), it's ready!
    let merged_lua = format!("{win_lua}addappid(1030302, 0, \"{}\")\n", "bb".repeat(32));
    fs::write(paths.stplug_in_dir().join("1030300.lua"), &merged_lua).unwrap();
    let status_ok = install::check_macos_keys(&paths, 1_030_300, None);
    assert!(status_ok.ready);
    assert!(status_ok.missing_keys.is_empty());
    let plat_mac = install::analyze_app_platform(&paths, 1_030_300, None, None);
    assert!(!plat_mac.is_windows_manifest);
    assert_eq!(plat_mac.effective_platform, "macos");

    let _ = fs::remove_dir_all(&home);
}

#[test]
fn live_macos_steam_files_parse_cleanly_if_present() {
    let Ok(paths) = MacLuaPaths::from_env() else {
        return;
    };
    let pkg = paths.packageinfo_path();
    if pkg.is_file() {
        let data = fs::read(&pkg).unwrap();
        let parsed = load_groups(&data).expect("live packageinfo.vdf failed to parse");
        assert!(!parsed.packages.is_empty());
    }
    let ai = paths.appinfo_path();
    if ai.is_file() {
        let reader = appinfo::open_cached(&ai).expect("live appinfo.vdf failed to parse");
        assert!(reader.app_count() > 0);
    }
}
