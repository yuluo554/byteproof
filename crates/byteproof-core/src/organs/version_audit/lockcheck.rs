//! M2 lock-manifest-check: 1:1 port of \`lockcheck.py\`.

use super::graph::{path_to_chain, Graph, Lock, Manifest};
use super::semver_core;
use super::spec::{self, ROOT_MARKER};
use super::util::{py_split_ws, py_strip, Nat};
use organ_core::json::{self, JsonValue};
use regex::Regex;
use std::collections::BTreeSet;
use std::sync::LazyLock;

static RE_STRICT_LOWER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(>=|\^|~|=)?(.+)$").unwrap());
static RE_V3: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^v?(\d+)\.(\d+)\.(\d+)(?:-[0-9A-Za-z.-]+)?(?:\+[0-9A-Za-z.-]+)?$").unwrap()
});

#[derive(Clone)]
pub struct LockFinding {
    pub kind: String,
    pub root_kind: Option<String>,
    pub locked_path: Option<String>,
    pub declaring_package: Option<String>,
    pub declaring_path: Vec<String>,
    pub dependency: String,
    pub declared_range: Option<String>,
    pub locked_version: Option<String>,
    pub requester_path: Vec<String>,
    pub explanation: String,
    pub severity: String,
}

pub struct LockResult {
    pub findings: Vec<LockFinding>,
    pub degradations: Vec<String>,
}

fn pkg_name_str(name: &Option<JsonValue>) -> String {
    match name {
        None => "None".to_string(),
        Some(JsonValue::Null) => "None".to_string(),
        Some(v) => json::py_str(v),
    }
}

fn opt_version_str(v: &Option<String>) -> String {
    match v {
        Some(s) => s.clone(),
        None => "None".to_string(),
    }
}

pub fn run_lock_manifest_check(
    manifest: &Manifest,
    lock: &Lock,
    graph: &Graph,
    strict: bool,
) -> LockResult {
    let mut degradations: Vec<String> = Vec::new();
    let mut findings: Vec<LockFinding> = Vec::new();
    let manifest_name = manifest.name.clone();
    let nodes = &graph.nodes;

    // ── 1. manifest-not-satisfied / missing-from-lock ────────────────────────
    for edge in &graph.edges {
        let chain = path_to_chain(nodes, &edge.declaring_path);
        let declaring_package: String = if edge.declaring_path == ROOT_MARKER {
            match &manifest_name {
                Some(n) if !n.is_empty() => n.clone(),
                _ => "<root>".to_string(),
            }
        } else {
            match nodes.get(&edge.declaring_path) {
                Some(entry) => format!(
                    "{}@{}",
                    pkg_name_str(&entry.name),
                    opt_version_str(&entry.version)
                ),
                None => "?@?".to_string(),
            }
        };

        if edge.locked_path.is_none() {
            if edge.optional {
                continue;
            }
            let explanation = format!(
                "{} 声明 {}@{}，锁中无对应条目",
                declaring_package, edge.dependency, edge.range
            );
            findings.push(LockFinding {
                kind: "missing-from-lock".to_string(),
                root_kind: None,
                locked_path: None,
                declaring_package: Some(declaring_package),
                declaring_path: chain.clone(),
                dependency: edge.dependency.clone(),
                declared_range: Some(edge.range.clone()),
                locked_version: None,
                requester_path: chain,
                explanation,
                severity: spec::lock_severity("missing-from-lock").to_string(),
            });
            continue;
        }

        let declared_expanded = semver_core::valid_range(&edge.range);
        if declared_expanded.is_none() {
            continue;
        }

        let locked_version = match &edge.locked_version {
            Some(v) => v.clone(),
            None => {
                degradations.push(format!(
                    "{}（{}）：锁中条目无 version 字段（link/optional 占位），无法判定是否满足 {}",
                    edge.dependency,
                    chain.join(" › "),
                    edge.range
                ));
                continue;
            }
        };

        if !semver_core::satisfies(Some(&locked_version), &edge.range) {
            let explanation = format!(
                "{} 声明 {}@{}，锁中解析为 {}",
                declaring_package, edge.dependency, edge.range, locked_version
            );
            findings.push(LockFinding {
                kind: "manifest-not-satisfied".to_string(),
                root_kind: None,
                locked_path: None,
                declaring_package: Some(declaring_package),
                declaring_path: chain.clone(),
                dependency: edge.dependency.clone(),
                declared_range: Some(edge.range.clone()),
                locked_version: Some(locked_version),
                requester_path: chain,
                explanation,
                severity: spec::lock_severity("manifest-not-satisfied").to_string(),
            });
            continue;
        }

        if strict {
            if let Some(minimum) = min_version_of(&edge.range) {
                if !minimum.is_empty() && locked_version != minimum {
                    let explanation = format!(
                        "--strict：声明下界为 {}，锁中为 {}（默认档不判\"过期 vs 有意 override\"）",
                        minimum, locked_version
                    );
                    findings.push(LockFinding {
                        kind: "lock-outdated".to_string(),
                        root_kind: None,
                        locked_path: None,
                        declaring_package: Some(declaring_package),
                        declaring_path: chain.clone(),
                        dependency: edge.dependency.clone(),
                        declared_range: Some(edge.range.clone()),
                        locked_version: Some(locked_version),
                        requester_path: chain,
                        explanation,
                        severity: spec::lock_severity("lock-outdated").to_string(),
                    });
                }
            }
        }
    }

    // ── 2. manifest-changed-unsynced ─────────────────────────────────────────
    let empty_map: std::collections::BTreeMap<String, String> = std::collections::BTreeMap::new();
    let manifest_deps = manifest.deps.get("dependencies").unwrap_or(&empty_map);
    let manifest_optional = manifest
        .deps
        .get("optionalDependencies")
        .unwrap_or(&empty_map);
    type DepMap = std::collections::BTreeMap<String, String>;
    let root_pairs: [(&str, &DepMap, &DepMap); 2] = [
        ("dependencies", &lock.root_manifest_deps, manifest_deps),
        (
            "optionalDependencies",
            &lock.root_optional_deps,
            manifest_optional,
        ),
    ];
    let has_lock_root_deps = !root_pairs[0].1.is_empty() || !root_pairs[1].1.is_empty();
    if has_lock_root_deps {
        for (kind, lock_map, manifest_map) in root_pairs {
            let mut keys: BTreeSet<String> = BTreeSet::new();
            for k in lock_map.keys() {
                keys.insert(k.clone());
            }
            for k in manifest_map.keys() {
                keys.insert(k.clone());
            }
            for name in keys {
                let in_lock = lock_map.get(&name);
                let in_manifest = manifest_map.get(&name);
                if in_lock == in_manifest {
                    continue;
                }
                let explanation = match (in_manifest, in_lock) {
                    (None, Some(l)) => {
                        format!("锁中根 {} 有 {}@{}，manifest 已删除该声明", kind, name, l)
                    }
                    (Some(m), None) => {
                        format!(
                            "manifest 声明 {}@{}，锁中根 {} 缺失（npm ci 会 EUSAGE）",
                            name, m, kind
                        )
                    }
                    (Some(m), Some(l)) => {
                        format!(
                            "manifest 声明 {}@{}，锁中根 {} 为 {}@{}",
                            name, m, kind, name, l
                        )
                    }
                    (None, None) => continue,
                };
                let decl_pkg = match &manifest_name {
                    Some(n) if !n.is_empty() => n.clone(),
                    _ => "<root>".to_string(),
                };
                findings.push(LockFinding {
                    kind: "manifest-changed-unsynced".to_string(),
                    root_kind: Some(kind.to_string()),
                    locked_path: None,
                    declaring_package: Some(decl_pkg),
                    declaring_path: vec![ROOT_MARKER.to_string()],
                    dependency: name,
                    declared_range: in_manifest.cloned(),
                    locked_version: in_lock.cloned(),
                    requester_path: vec![ROOT_MARKER.to_string()],
                    explanation,
                    severity: spec::lock_severity("manifest-changed-unsynced").to_string(),
                });
            }
        }
    }

    // ── 3. lock-extra-undeclared ─────────────────────────────────────────────
    for (path, pkg) in nodes {
        if path == ROOT_MARKER {
            continue;
        }
        if !path.starts_with("node_modules/") {
            continue;
        }
        if pkg.link {
            continue;
        }
        if graph.reachable.contains(path) {
            continue;
        }
        let dependency = match &pkg.name {
            Some(v) if v.truthy() => json::py_str(v),
            _ => "?".to_string(),
        };
        let explanation = format!(
            "锁中 {} 在 manifest 可达图里没有任何请求者（基于声明图，不依赖 node_modules 实际存在）",
            path
        );
        findings.push(LockFinding {
            kind: "lock-extra-undeclared".to_string(),
            root_kind: None,
            locked_path: Some(path.clone()),
            declaring_package: None,
            declaring_path: vec![],
            dependency,
            declared_range: None,
            locked_version: pkg.version.clone(),
            requester_path: vec![],
            explanation,
            severity: spec::lock_severity("lock-extra-undeclared").to_string(),
        });
    }

    let findings = sort_m2(findings);
    LockResult {
        findings,
        degradations,
    }
}

fn normalize_to3(v: &str) -> Option<(Nat, Nat, Nat)> {
    let caps = RE_V3.captures(v)?;
    let a = Nat::from_digits(caps.get(1)?.as_str())?;
    let b = Nat::from_digits(caps.get(2)?.as_str())?;
    let c = Nat::from_digits(caps.get(3)?.as_str())?;
    Some((a, b, c))
}

fn min_version_of(range_str: &str) -> Option<String> {
    let expanded = semver_core::valid_range(range_str)?;
    let first = py_strip(expanded.split("||").next().unwrap_or(""));
    let comps = py_split_ws(first);
    let mut best: Option<(Nat, Nat, Nat)> = None;
    for comp in comps {
        let caps = match RE_STRICT_LOWER.captures(comp) {
            Some(c) => c,
            None => continue,
        };
        let op = caps.get(1).map(|m| m.as_str()).unwrap_or("=");
        if !(op == "=" || op == ">=" || op == "^" || op == "~") {
            continue;
        }
        let g2 = caps.get(2).unwrap().as_str();
        let v = match normalize_to3(g2) {
            Some(v) => v,
            None => continue,
        };
        match &best {
            None => best = Some(v),
            Some(b) => {
                if v > *b {
                    best = Some(v);
                }
            }
        }
    }
    best.map(|(a, b, c)| format!("{}.{}.{}", a, b, c))
}

fn sort_m2(mut findings: Vec<LockFinding>) -> Vec<LockFinding> {
    findings.sort_by(|a, b| {
        let ka = (
            a.kind.as_str(),
            a.requester_path.join("/"),
            a.dependency.as_str(),
            a.locked_version
                .as_deref()
                .filter(|s| !s.is_empty())
                .unwrap_or("")
                .to_string(),
        );
        let kb = (
            b.kind.as_str(),
            b.requester_path.join("/"),
            b.dependency.as_str(),
            b.locked_version
                .as_deref()
                .filter(|s| !s.is_empty())
                .unwrap_or("")
                .to_string(),
        );
        ka.cmp(&kb)
    });
    findings
}
