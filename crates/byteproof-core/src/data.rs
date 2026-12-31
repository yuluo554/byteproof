//! Frozen data packs embedded at compile time.
//!
//! `crates/byteproof-core/data/*.basis.json` are byte-identical copies of the
//! legacy `src/byteproof/data/*.basis.json` rule packs (sha256 pinned in
//! `tests/data_manifest.rs`), `packs.json` is the frozen legacy `list --json`.

/// Frozen legacy `byteproof list --json` output (15 packs, sorted by slug).
pub const PACKS_JSON: &str = include_str!("../data/packs.json");

/// Shipped rule pack per organ (`<slug>.basis.json`).
pub const SHIPPED_BASIS: &[(&str, &str)] = &[
    (
        "artifact-drift",
        include_str!("../data/artifact-drift.basis.json"),
    ),
    (
        "cert-ledger",
        include_str!("../data/cert-ledger.basis.json"),
    ),
    (
        "config-drift",
        include_str!("../data/config-drift.basis.json"),
    ),
    (
        "contract-drift",
        include_str!("../data/contract-drift.basis.json"),
    ),
    (
        "depcheck-live",
        include_str!("../data/depcheck-live.basis.json"),
    ),
    (
        "http-semantics",
        include_str!("../data/http-semantics.basis.json"),
    ),
    (
        "image-oracle",
        include_str!("../data/image-oracle.basis.json"),
    ),
    (
        "media-trace",
        include_str!("../data/media-trace.basis.json"),
    ),
    (
        "media-type-check",
        include_str!("../data/media-type-check.basis.json"),
    ),
    (
        "merge-fidelity",
        include_str!("../data/merge-fidelity.basis.json"),
    ),
    (
        "mojibake-forensics",
        include_str!("../data/mojibake-forensics.basis.json"),
    ),
    ("sqltrace", include_str!("../data/sqltrace.basis.json")),
    (
        "subset-audit",
        include_str!("../data/subset-audit.basis.json"),
    ),
    ("testdeck", include_str!("../data/testdeck.basis.json")),
    (
        "version-audit",
        include_str!("../data/version-audit.basis.json"),
    ),
];

/// Shipped rule pack text for `slug`, if the organ ships one.
pub fn shipped_basis(slug: &str) -> Option<&'static str> {
    SHIPPED_BASIS
        .iter()
        .find(|(s, _)| *s == slug)
        .map(|(_, text)| *text)
}
