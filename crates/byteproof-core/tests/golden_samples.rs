//! Golden regression: the 15 `check --json` outputs captured from the legacy
//! Python CLI (organ-core-rs golden corpus) plus the frozen `list --json`.
//!
//! The goldens are LF-normalised legacy stdout; `cli::run` applies the Windows
//! CRLF translation, so the test normalises before comparing.

use std::path::PathBuf;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
}

fn golden(name: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("golden")
        .join(name);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {}", path.display(), e))
}

fn run(argv: &[&str]) -> (i32, String) {
    let owned: Vec<String> = argv.iter().map(|s| s.to_string()).collect();
    let mut buf: Vec<u8> = Vec::new();
    let code = byteproof_core::cli::run(&owned, &mut buf).expect("cli::run must not error");
    let text = String::from_utf8(buf)
        .expect("utf-8 stdout")
        .replace("\r\n", "\n");
    (code, text)
}

const ORGANS: [&str; 15] = [
    "artifact-drift",
    "cert-ledger",
    "config-drift",
    "contract-drift",
    "depcheck-live",
    "http-semantics",
    "image-oracle",
    "media-trace",
    "media-type-check",
    "merge-fidelity",
    "mojibake-forensics",
    "sqltrace",
    "subset-audit",
    "testdeck",
    "version-audit",
];

/// Expected exit code derived from the golden summary (`blocking > 0` -> 1).
fn golden_exit_code(text: &str) -> i32 {
    let doc = organ_core::json::parse(text).expect("golden json");
    let blocking = doc
        .get("summary")
        .and_then(|s| s.get("blocking"))
        .and_then(|b| b.as_i64())
        .unwrap_or(0);
    if blocking > 0 {
        1
    } else {
        0
    }
}

#[test]
fn list_json_matches_frozen_golden() {
    let (code, text) = run(&["list", "--json"]);
    assert_eq!(code, 0);
    assert_eq!(text, golden("_list.json"));
}

#[test]
fn list_text_matches_frozen_golden() {
    let (code, text) = run(&["list"]);
    assert_eq!(code, 0);
    let doc = organ_core::json::parse(&golden("_list.json")).expect("golden json");
    let mut expected = String::new();
    for item in doc.as_array().expect("array") {
        let slug = item.get("slug").and_then(|v| v.as_str()).unwrap_or("");
        let version = item.get("version").and_then(|v| v.as_str()).unwrap_or("");
        let summary = item.get("summary").and_then(|v| v.as_str()).unwrap_or("");
        expected.push_str(&format!("{:<28} {:<10} {}\n", slug, version, summary));
    }
    assert_eq!(text, expected);
}

#[test]
fn organs_match_legacy_goldens() {
    let mut failures: Vec<String> = Vec::new();
    for slug in ORGANS {
        let sample = repo_root()
            .join("samples")
            .join(format!("{}.minimal.json", slug));
        let sample_text = sample.to_string_lossy().to_string();
        let (code, text) = run(&["check", slug, "--input", &sample_text, "--json"]);
        let expected = golden(&format!("{}.json", slug));
        if text != expected {
            let pos = text
                .bytes()
                .zip(expected.bytes())
                .position(|(a, b)| a != b)
                .unwrap_or_else(|| text.len().min(expected.len()));
            failures.push(format!(
                "{}: first difference at byte {} (rust {} B vs golden {} B)\n  rust  : {:?}\n  golden: {:?}",
                slug,
                pos,
                text.len(),
                expected.len(),
                text.chars().skip(pos.saturating_sub(40)).take(120).collect::<String>(),
                expected.chars().skip(pos.saturating_sub(40)).take(120).collect::<String>(),
            ));
            continue;
        }
        let want_code = golden_exit_code(&expected);
        if code != want_code {
            failures.push(format!("{}: exit code {} != {}", slug, code, want_code));
        }
    }
    assert!(
        failures.is_empty(),
        "golden mismatches:\n{}",
        failures.join("\n")
    );
}

#[test]
fn list_json_is_deterministic() {
    let (_, first) = run(&["list", "--json"]);
    let (_, second) = run(&["list", "--json"]);
    assert_eq!(first, second);
}

#[test]
fn unknown_organ_is_contract_error() {
    let sample = repo_root()
        .join("samples")
        .join("contract-drift.minimal.json");
    let argv = vec![
        "check".to_string(),
        "no-such-organ".to_string(),
        "--input".to_string(),
        sample.to_string_lossy().to_string(),
    ];
    let mut buf: Vec<u8> = Vec::new();
    let err = byteproof_core::cli::run(&argv, &mut buf).expect_err("unknown organ must fail");
    assert_eq!(err.exit_code(), organ_core::exit::EXIT_CONTRACT);
    assert_eq!(err.name, "PackMissing");
    assert_eq!(err.message, "未注册的器官：no-such-organ");
}
