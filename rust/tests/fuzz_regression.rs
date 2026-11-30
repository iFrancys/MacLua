//! Deterministic fuzz-style robustness tests for all binary/text parsers.
//!
//! Ensures arbitrary/corrupted/adversarial inputs NEVER panic, overflow, or OOM
//! across `bkv`, `keyvalues`, `manifest`, `decompress`, `cipher`, `appinfo`, `lua`, and `sources`.

use maclua::engine::{appinfo, bkv, cipher, decompress, keyvalues, lua, manifest, sources};

fn xorshift64(state: &mut u64) -> u64 {
    let mut x = *state;
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    *state = x;
    x
}

fn gen_corpus(seed: u64, count: usize, max_len: usize) -> Vec<Vec<u8>> {
    let mut s = seed;
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let len = if i < 16 {
            i
        } else {
            (xorshift64(&mut s) as usize) % (max_len + 1)
        };
        let mut buf = Vec::with_capacity(len);
        for _ in 0..len {
            buf.push((xorshift64(&mut s) & 0xFF) as u8);
        }
        out.push(buf);
    }
    out
}

#[test]
fn parsers_never_panic_on_random_and_adversarial_inputs() {
    let mut corpus = gen_corpus(0xDEAD_BEEF_CAFE_BABE, 256, 512);
    // Add targeted magic-prefixed adversarial samples
    corpus.push(b"VSZa\x00\x00\x00\x00\xFF\xFF\xFF\xFF\xFF\xFF\xFF\x7Fzsv".to_vec());
    corpus.push(b"VZa\x00\x00\x00\x00\x5D\xFF\xFF\xFF\xFF\x00\x00\x00\x00\xFF\xFF\xFF\x7Fzv".to_vec());
    corpus.push(b"PK\x03\x04\x00\x00\x00\x00".to_vec());
    corpus.push([0x00u8, b'k', 0x00].repeat(128)); // deeply nested BKV
    corpus.push(b"{".repeat(256)); // deeply nested KV1
    corpus.push(b"\"unterminated".to_vec());
    corpus.push(
        [
            0xD0, 0x17, 0xF6, 0x71, 0xFF, 0xFF, 0xFF, 0xFF, // PAYLOAD_MAGIC with u32::MAX len
        ]
        .to_vec(),
    );
    corpus.push(
        [
            0x29, 0x44, 0x56, 0x07, 0x01, 0x00, 0x00, 0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF,
            0xFF, 0xFF,
        ]
        .to_vec(),
    );

    let key = [0x42u8; 32];
    for data in &corpus {
        let mut bkv_r = bkv::BkvReader::new(data);
        let _ = bkv_r.parse_node();

        let _ = manifest::parse_manifest_bytes(data);
        let _ = decompress::decompress_chunk(data);
        let _ = cipher::decrypt_chunk(data, &key);
        let _ = appinfo::AppInfoReader::from_bytes(data.clone());
        let _ = sources::extract_zip_payload(400, data, "fuzz");

        let as_str = String::from_utf8_lossy(data);
        let _ = keyvalues::KeyValues::parse(&as_str);
        let _ = lua::parse_lua(&as_str);
        let _ = sources::comment_out_manifest_pins(&as_str);
    }
}
