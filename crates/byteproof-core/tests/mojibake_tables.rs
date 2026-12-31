//! Locks the embedded codec / printability tables of organ `mojibake-forensics`.
//!
//! `tables.bin` and `printable.bin` are generated from the legacy Python
//! (CPython) codecs by `tools/gen_mojibake_tables.py`.  The organ's byte-for-byte
//! parity with the legacy oracle depends on them, so the committed digests are
//! pinned here: a hand edit or an accidental regeneration with different CPython
//! data fails this test instead of silently changing the ledger.

use sha2::{Digest, Sha256};
use std::fs;
use std::path::PathBuf;

const TABLES_SHA256: &str = "3aba3185142fab81ea2d5f3db8b4a9ab0399c6cd2ff9515841f5d00194c2f806";
const PRINTABLE_SHA256: &str = "24e97141cbe548ccc9a18f293af0656a0beaa4274f67dda9afdfb9e60248cb2b";

fn organ_file(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("src")
        .join("organs")
        .join("mojibake_forensics")
        .join(name)
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for byte in digest.iter() {
        out.push_str(&format!("{:02x}", byte));
    }
    out
}

#[test]
fn tables_bin_matches_generator() {
    let path = organ_file("tables.bin");
    let bytes =
        fs::read(&path).unwrap_or_else(|e| panic!("cannot read {}: {}", path.display(), e));
    assert_eq!(
        bytes.len(),
        4_013_420,
        "tables.bin size changed; regenerate with `python tools/gen_mojibake_tables.py`"
    );
    assert_eq!(
        sha256_hex(&bytes),
        TABLES_SHA256,
        "tables.bin was modified; regenerate with `python tools/gen_mojibake_tables.py`"
    );
}

#[test]
fn printable_bin_matches_generator() {
    let path = organ_file("printable.bin");
    let bytes =
        fs::read(&path).unwrap_or_else(|e| panic!("cannot read {}: {}", path.display(), e));
    assert_eq!(
        bytes.len(),
        5_900,
        "printable.bin size changed; regenerate with `python tools/gen_mojibake_tables.py`"
    );
    assert_eq!(
        sha256_hex(&bytes),
        PRINTABLE_SHA256,
        "printable.bin was modified; regenerate with `python tools/gen_mojibake_tables.py`"
    );
}
