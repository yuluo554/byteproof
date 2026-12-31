//! M3 dedupe-feasibility: 1:1 port of \`dedupe.py\`.

use super::graph::{find_group, find_version, group_by_name, Graph};
use super::interval::{self, IntersectResult};
use super::mus::{find_minimal_conflict_set, MUSRequester};
use super::semver_core;
use super::spec;
use organ_core::exit::OrganError;
use organ_core::json::JsonValue;
use std::collections::BTreeMap;

pub struct TargetProof {
    pub requester: String,
    pub range: String,
    pub satisfies: bool,
}

pub struct Target {
    pub version: String,
    pub preferred: Option<bool>,
    pub proof: Vec<TargetProof>,
}

pub struct MusConflictItem {
    pub requester: String,
    pub range: String,
    pub requester_path: Vec<String>,
}

pub struct DedupeItem {
    pub package: String,
    pub status: String,
    pub severity: String,
    pub locked_versions: Vec<String>,
    pub targets: Vec<Target>,
    pub requesters: usize,
    pub minimal_conflict_set: Option<Vec<MusConflictItem>>,
    pub minimal_conflict_sets: Option<Vec<Vec<MusConflictItem>>>,
    pub reason: Option<String>,
    pub degraded: bool,
    pub degrade_reason: Option<String>,
    pub suggestion: Option<JsonValue>,
}

struct DedupeRequester {
    id: String,
    requester: String,
    requester_path: Vec<String>,
    range: String,
}

pub fn intersect_ranges_safe(ranges: &[String]) -> Result<IntersectResult, OrganError> {
    let result = interval::intersect_ranges(ranges)?;
    if result.empty.is_none() {
        return Ok(IntersectResult { empty: Some(false) });
    }
    Ok(result)
}

pub fn run_dedupe_feasibility(
    graph: &Graph,
    max_requesters: usize,
    prefer: Option<&str>,
) -> Result<Vec<DedupeItem>, OrganError> {
    let groups = group_by_name(&graph.edges, &graph.nodes);
    let mut results: Vec<DedupeItem> = Vec::new();
    let mut names: Vec<&String> = groups.iter().map(|(n, _)| n).collect();
    names.sort();

    for name in names {
        let version_map = match find_group(&groups, name) {
            Some(v) => v,
            None => continue,
        };
        if version_map.len() < 2 {
            continue;
        }

        let version_keys: Vec<String> = version_map.iter().map(|(v, _)| v.clone()).collect();
        let locked_versions = interval::sort_versions(&version_keys);
        let mut requesters: Vec<DedupeRequester> = Vec::new();
        let mut sorted_versions = version_keys.clone();
        sorted_versions.sort();
        for version in &sorted_versions {
            if let Some(reqs) = find_version(version_map, version) {
                for req in reqs {
                    requesters.push(DedupeRequester {
                        id: format!("{}|{}|{}", req.requester, req.range, req.locked_path),
                        requester: req.requester.clone(),
                        requester_path: req.requester_path.clone(),
                        range: req.range.clone(),
                    });
                }
            }
        }
        requesters.sort_by(|a, b| a.id.cmp(&b.id));
        let sorted_requesters = requesters;

        let mut targets: Vec<Target> = Vec::new();
        for version in &locked_versions {
            let all_ok = sorted_requesters
                .iter()
                .all(|r| semver_core::satisfies(Some(version), &r.range));
            if all_ok {
                let proof = sorted_requesters
                    .iter()
                    .map(|r| TargetProof {
                        requester: r.requester.clone(),
                        range: r.range.clone(),
                        satisfies: semver_core::satisfies(Some(version), &r.range),
                    })
                    .collect();
                targets.push(Target {
                    version: version.clone(),
                    preferred: None,
                    proof,
                });
            }
        }

        if !targets.is_empty() {
            let severity = spec::dedupe_severity("CONVERGIBLE");
            results.push(DedupeItem {
                package: name.clone(),
                status: "CONVERGIBLE".to_string(),
                severity: severity.to_string(),
                locked_versions,
                targets: order_targets(targets, prefer),
                requesters: sorted_requesters.len(),
                minimal_conflict_set: None,
                minimal_conflict_sets: None,
                reason: None,
                degraded: false,
                degrade_reason: None,
                suggestion: None,
            });
            continue;
        }

        let candidates = locked_versions.clone();
        let mus_requesters: Vec<MUSRequester> = sorted_requesters
            .iter()
            .map(|r| MUSRequester {
                id: r.id.clone(),
                range: r.range.clone(),
            })
            .collect();
        let mus = find_minimal_conflict_set(&mus_requesters, &candidates, max_requesters);

        let ranges: Vec<String> = sorted_requesters.iter().map(|r| r.range.clone()).collect();
        let intersection = intersect_ranges_safe(&ranges)?;
        let status = if mus.minimal.len() < sorted_requesters.len() {
            "REQUIRES_OVERRIDE"
        } else {
            "NOT_CONVERGIBLE"
        };
        let severity = spec::dedupe_severity(status);
        let mut by_id: BTreeMap<String, &DedupeRequester> = BTreeMap::new();
        for r in &sorted_requesters {
            by_id.insert(r.id.clone(), r);
        }
        let mus_item = |m: &MUSRequester| -> MusConflictItem {
            let orig = by_id.get(&m.id).unwrap();
            MusConflictItem {
                requester: orig.requester.clone(),
                range: orig.range.clone(),
                requester_path: orig.requester_path.clone(),
            }
        };
        let minimal_conflict_set: Vec<MusConflictItem> =
            mus.minimal.iter().map(&mus_item).collect();
        let minimal_conflict_sets = if mus.minimal_sets.len() > 1 {
            Some(
                mus.minimal_sets
                    .iter()
                    .map(|s| s.iter().map(&mus_item).collect())
                    .collect(),
            )
        } else {
            None
        };
        let reason = if intersection.empty == Some(true) {
            "empty-intersection"
        } else {
            "no-locked-candidate"
        };
        let suggestion = if status == "REQUIRES_OVERRIDE" {
            Some(JsonValue::obj(vec![
                ("nature", JsonValue::str("suggestion")),
                (
                    "note",
                    JsonValue::str(
                        "放宽 minimalConflictSet 中的声明即可收敛；本工具不替用户决定改哪一条",
                    ),
                ),
            ]))
        } else {
            None
        };
        results.push(DedupeItem {
            package: name.clone(),
            status: status.to_string(),
            severity: severity.to_string(),
            locked_versions,
            targets: vec![],
            requesters: sorted_requesters.len(),
            minimal_conflict_set: Some(minimal_conflict_set),
            minimal_conflict_sets,
            reason: Some(reason.to_string()),
            degraded: mus.degraded,
            degrade_reason: if mus.degraded {
                mus.reason.clone()
            } else {
                None
            },
            suggestion,
        });
    }
    Ok(results)
}

fn order_targets(mut targets: Vec<Target>, prefer: Option<&str>) -> Vec<Target> {
    match prefer {
        Some("latest") => {
            targets.reverse();
            for (i, t) in targets.iter_mut().enumerate() {
                t.preferred = Some(i == 0);
            }
            targets
        }
        Some("min-change") => {
            for (i, t) in targets.iter_mut().enumerate() {
                t.preferred = Some(i == 0);
            }
            targets
        }
        _ => targets,
    }
}
