#![no_main]

use libfuzzer_sys::fuzz_target;
use maclua::engine::{appinfo, bkv, cipher, decompress, keyvalues, lua, manifest, sources};

fuzz_target!(|data: &[u8]| {
    let mut bkv_r = bkv::BkvReader::new(data);
    let _ = bkv_r.parse_node();

    let _ = manifest::parse_manifest_bytes(data);
    let _ = decompress::decompress_chunk(data);
    let _ = cipher::decrypt_chunk(data, &[0x42u8; 32]);
    let _ = appinfo::AppInfoReader::from_bytes(data.to_vec());
    let _ = sources::extract_zip_payload(400, data, "fuzz");

    if let Ok(text) = std::str::from_utf8(data) {
        let _ = keyvalues::KeyValues::parse(text);
        let _ = lua::parse_lua(text);
        let _ = sources::comment_out_manifest_pins(text);
    }
});
