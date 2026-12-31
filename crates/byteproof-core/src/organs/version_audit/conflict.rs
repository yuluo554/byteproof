//! M4 conflict-explain: 1:1 port of \`conflict.py\`.

use super::dedupe::intersect_ranges_safe;
use super::graph::{find_group, find_version, group_by_name, path_to_chain, Graph};
use super::mus::{find_minimal_conflict_set, MUSRequester};
use super::semver_core;
use super::spec;
use organ_core::exit::OrganError;
use organ_core::json::{self, JsonValue};
use std::collections::{BTreeMap, BTreeSet};

pub struct MinimalReq {
    pub requester: String,
    pub range: String,
    pub path: Vec<String>,
}

impl MinimalReq {
    pub fn to_json(&self) -> JsonValue {
        JsonValue::obj(vec![
            ("requester", JsonValue::str(self.requester.clone())),
            ("range", JsonValue::str(self.range.clone())),
            (
                "path",
                JsonValue::arr(
                    self.path
                        .iter()
                        .map(|s| JsonValue::str(s.clone()))
                        .collect(),
                ),
            ),
        ])
    }
}

pub struct ConflictItem {
    pub kind: String,
    pub declaring_path: Option<String>,
    pub package: String,
    pub severity: String,
    pub locked_version: Option<String>,
    pub minimal_set: Vec<MinimalReq>,
    pub requesters: Option<usize>,
    pub conflict_proof: JsonValue,
    pub explanation: String,
    pub degraded: bool,
    pub degrade_reason: Option<String>,
    pub downgraded_by: Option<String>,
}

struct ConflictRequester {
    id: String,
    requester: String,
    range: String,
    path: Vec<String>,
}

fn dedupe_minimal_by_id(items: Vec<MinimalReq>) -> Vec<MinimalReq> {
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut out = Vec::new();
    for item in items {
        let key = format!("{}|{}", item.requester, item.range);
        if seen.contains(&key) {
            continue;
        }
        seen.insert(key);
        out.push(item);
    }
    out
}

fn dedupe_conflict_by_id(items: Vec<ConflictRequester>) -> Vec<ConflictRequester> {
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut out = Vec::new();
    for item in items {
        let key = format!("{}|{}", item.requester, item.range);
        if seen.contains(&key) {
            continue;
        }
        seen.insert(key);
        out.push(item);
    }
    out
}

fn pairwise_intersects(ranges: &[String]) -> bool {
    if ranges.len() < 2 {
        return false;
    }
    let mut all_intersect = true;
    for i in 0..ranges.len() {
        if !all_intersect {
            break;
        }
        for j in (i + 1)..ranges.len() {
            let a = semver_core::intersects(&ranges[i], &ranges[j]);
            if !a {
                all_intersect = false;
                break;
            }
        }
    }
    all_intersect
}

fn pairwise_proof_json(ranges: &[String]) -> JsonValue {
    if ranges.len() < 2 {
        return JsonValue::obj(vec![
            (
                "ranges",
                JsonValue::arr(
                    ranges
                        .iter()
                        .map(|s| JsonValue::str(s.clone()))
                        .collect(),
                ),
            ),
            ("intersects", JsonValue::Bool(false)),
            ("computed_by", JsonValue::str("interval")),
            ("cross_checked", JsonValue::Null),
        ]);
    }
    let all = pairwise_intersects(ranges);
    JsonValue::obj(vec![
        (
            "ranges",
            JsonValue::arr(
                ranges[..2]
                    .iter()
                    .map(|s| JsonValue::str(s.clone()))
                    .collect(),
            ),
        ),
        ("intersects", JsonValue::Bool(all)),
        ("computed_by", JsonValue::str("interval")),
        ("cross_checked", JsonValue::Null),
    ])
}

fn find_provider_edge<'a>(
    graph: &'a Graph,
    name: &str,
    excluding_path: &str,
) -> Option<&'a super::graph::Edge> {
    graph.edges.iter().find(|e| {
        e.dependency == name && e.declaring_path != excluding_path && e.locked_path.is_some()
    })
}

pub fn run_conflict_explain(
    graph: &Graph,
    max_requesters: usize,
    ignore_peer: bool,
) -> Result<Vec<ConflictItem>, OrganError> {
    let mut conflicts: Vec<ConflictItem> = Vec::new();

    // ── peer conflicts ───────────────────────────────────────────────────────
    for (path, pkg) in &graph.nodes {
        let name_val = match &pkg.name {
            Some(v) if v.truthy() => v,
            _ => continue,
        };
        if pkg.peer_deps.is_empty() {
            continue;
        }
        let chain = path_to_chain(&graph.nodes, path);
        let pkg_name = json::py_str(name_val);
        let pkg_version = match &pkg.version {
            Some(v) if !v.is_empty() => v.as_str(),
            _ => "?",
        };
        for (name, peer_range) in &pkg.peer_deps {
            let provider = find_provider_edge(graph, name, path);
            match provider {
                None => {
                    let severity = if ignore_peer {
                        "info".to_string()
                    } else {
                        spec::conflict_severity("peer-conflict").to_string()
                    };
                    let minimal_set = vec![MinimalReq {
                        requester: format!("{}@{}", pkg_name, pkg_version),
                        range: peer_range.clone(),
                        path: chain.clone(),
                    }];
                    let proof = JsonValue::obj(vec![
                        (
                            "ranges",
                            JsonValue::arr(vec![JsonValue::str(peer_range.clone())]),
                        ),
                        ("intersects", JsonValue::Bool(false)),
                        ("computed_by", JsonValue::str("absence")),
                    ]);
                    let explanation = format!(
                        "UNMET peer：{}@{} 需要 {}@{}，树中无提供者",
                        pkg_name, pkg_version, name, peer_range
                    );
                    conflicts.push(ConflictItem {
                        kind: "peer-conflict".to_string(),
                        declaring_path: Some(path.clone()),
                        package: name.clone(),
                        severity,
                        locked_version: None,
                        minimal_set,
                        requesters: None,
                        conflict_proof: proof,
                        explanation,
                        degraded: false,
                        degrade_reason: None,
                        downgraded_by: if ignore_peer {
                            Some("--ignore-peer".to_string())
                        } else {
                            None
                        },
                    });
                    continue;
                }
                Some(edge) => {
                    if semver_core::satisfies(edge.locked_version.as_deref(), peer_range) {
                        continue;
                    }
                    let provider_chain = path_to_chain(&graph.nodes, &edge.declaring_path);
                    let provider_node = graph.nodes.get(&edge.declaring_path);
                    let decl_pkg = match &edge.declaring_package {
                        Some(v) if v.truthy() => json::py_str(v),
                        _ => "<root>".to_string(),
                    };
                    let vers = match provider_node {
                        Some(node) => match &node.version {
                            Some(v) => v.clone(),
                            None => "None".to_string(),
                        },
                        None => "?".to_string(),
                    };
                    let first = MinimalReq {
                        requester: format!("{}@{}", pkg_name, pkg_version),
                        range: peer_range.clone(),
                        path: chain.clone(),
                    };
                    let second = MinimalReq {
                        requester: format!("{}@{}", decl_pkg, vers),
                        range: edge.range.clone(),
                        path: provider_chain,
                    };
                    let minimal_set = dedupe_minimal_by_id(vec![first, second]);
                    let ranges: Vec<String> =
                        minimal_set.iter().map(|m| m.range.clone()).collect();
                    let proof = pairwise_proof_json(&ranges);
                    let severity = if ignore_peer {
                        "info".to_string()
                    } else {
                        spec::conflict_severity("peer-conflict").to_string()
                    };
                    let locked_version = edge.locked_version.clone();
                    let expl_locked = match &locked_version {
                        Some(v) => v.as_str(),
                        None => "None",
                    };
                    let explanation = format!(
                        "{}@{} 需要 {}@{}，实际提供 {}",
                        pkg_name, pkg_version, name, peer_range, expl_locked
                    );
                    conflicts.push(ConflictItem {
                        kind: "peer-conflict".to_string(),
                        declaring_path: Some(path.clone()),
                        package: name.clone(),
                        severity,
                        locked_version,
                        minimal_set,
                        requesters: None,
                        conflict_proof: proof,
                        explanation,
                        degraded: false,
                        degrade_reason: None,
                        downgraded_by: if ignore_peer {
                            Some("--ignore-peer".to_string())
                        } else {
                            None
                        },
                    });
                }
            }
        }
    }

    // ── version conflicts ────────────────────────────────────────────────────
    let groups = group_by_name(&graph.edges, &graph.nodes);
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
        let candidates: Vec<String> = version_map.iter().map(|(v, _)| v.clone()).collect();
        let mut sorted_versions = candidates.clone();
        sorted_versions.sort();
        let mut requesters: Vec<ConflictRequester> = Vec::new();
        for version in &sorted_versions {
            if let Some(reqs) = find_version(version_map, version) {
                for req in reqs {
                    requesters.push(ConflictRequester {
                        id: format!("{}|{}", req.requester, req.range),
                        requester: req.requester.clone(),
                        range: req.range.clone(),
                        path: req.requester_path.clone(),
                    });
                }
            }
        }
        requesters.sort_by(|a, b| a.id.cmp(&b.id));
        let unique = dedupe_conflict_by_id(requesters);
        if unique.len() < 2 {
            continue;
        }
        if candidates
            .iter()
            .any(|v| unique.iter().all(|r| semver_core::satisfies(Some(v), &r.range)))
        {
            continue;
        }
        let mus_requesters: Vec<MUSRequester> = unique
            .iter()
            .map(|r| MUSRequester {
                id: r.id.clone(),
                range: r.range.clone(),
            })
            .collect();
        let mus = find_minimal_conflict_set(&mus_requesters, &candidates, max_requesters);
        let mut by_id: BTreeMap<String, &ConflictRequester> = BTreeMap::new();
        for r in &unique {
            by_id.insert(r.id.clone(), r);
        }
        let minimal_requesters: Vec<MinimalReq> = mus
            .minimal
            .iter()
            .map(|m| {
                let orig = by_id.get(&m.id).unwrap();
                MinimalReq {
                    requester: orig.requester.clone(),
                    range: orig.range.clone(),
                    path: orig.path.clone(),
                }
            })
            .collect();
        let ranges: Vec<String> = minimal_requesters.iter().map(|m| m.range.clone()).collect();
        let intersection = intersect_ranges_safe(&ranges)?;
        let pairwise = pairwise_intersects(&ranges);
        let reason = if intersection.empty == Some(true) {
            "empty-intersection"
        } else {
            "no-locked-candidate"
        };
        let proof = JsonValue::obj(vec![
            (
                "ranges",
                JsonValue::arr(
                    ranges
                        .iter()
                        .map(|s| JsonValue::str(s.clone()))
                        .collect(),
                ),
            ),
            ("intersects", JsonValue::Bool(pairwise)),
            ("computed_by", JsonValue::str("interval")),
            ("reason", JsonValue::str(reason)),
        ]);
        let explanation = format!(
            "{} 有 {} 条互相冲突的声明；最小冲突集为其中 {} 条，且无任何已锁定版本可同时满足",
            name,
            unique.len(),
            minimal_requesters.len()
        );
        conflicts.push(ConflictItem {
            kind: "version-conflict".to_string(),
            declaring_path: None,
            package: name.clone(),
            severity: spec::conflict_severity("version-conflict").to_string(),
            locked_version: None,
            minimal_set: minimal_requesters,
            requesters: Some(unique.len()),
            conflict_proof: proof,
            explanation,
            degraded: mus.degraded,
            degrade_reason: if mus.degraded {
                mus.reason.clone()
            } else {
                None
            },
            downgraded_by: None,
        });
    }

    conflicts.sort_by(|a, b| {
        let ka = (
            a.kind.as_str(),
            a.package.as_str(),
            a.minimal_set
                .iter()
                .map(|m| m.requester.as_str())
                .collect::<Vec<_>>()
                .join("/"),
        );
        let kb = (
            b.kind.as_str(),
            b.package.as_str(),
            b.minimal_set
                .iter()
                .map(|m| m.requester.as_str())
                .collect::<Vec<_>>()
                .join("/"),
        );
        ka.cmp(&kb)
    });
    Ok(conflicts)
}
