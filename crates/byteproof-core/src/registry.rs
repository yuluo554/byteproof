//! The single explicit registry of the 15 active organs.
//!
//! Metadata comes from the frozen legacy `list --json` manifest
//! (`data/packs.json`); evaluators are wired by slug in [`crate::organs`].
//! There is no dynamic discovery: adding or removing an organ is an edit here.

use crate::data::PACKS_JSON;
use crate::organs::evaluate_for;
use organ_core::json;
use organ_core::registry::{Pack, Registry};
use std::sync::OnceLock;

/// Sorted by slug, the order `list` prints (same as `all_packs()` in legacy).
pub fn registry() -> &'static Registry {
    static REG: OnceLock<Registry> = OnceLock::new();
    REG.get_or_init(|| {
        let manifest = json::parse(PACKS_JSON).expect("data/packs.json must be valid JSON");
        let mut reg = Registry::new();
        for item in manifest
            .as_array()
            .expect("data/packs.json must be an array")
        {
            let slug = item.get("slug").and_then(|v| v.as_str()).unwrap_or("");
            let version = item.get("version").and_then(|v| v.as_str()).unwrap_or("");
            let summary = item.get("summary").and_then(|v| v.as_str()).unwrap_or("");
            let fields: Vec<&str> = item
                .get("input_fields")
                .and_then(|v| v.as_array())
                .map(|a| a.iter().filter_map(|x| x.as_str()).collect())
                .unwrap_or_default();
            let pack = Pack::new(slug, version, summary, &fields, evaluate_for(slug))
                .expect("frozen pack manifest must be valid");
            reg.register(pack)
                .expect("frozen pack manifest has no duplicate slugs");
        }
        reg
    })
}
