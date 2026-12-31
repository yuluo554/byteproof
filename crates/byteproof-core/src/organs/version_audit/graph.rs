//! Declaration graph: 1:1 port of \`graph.py\`.

use super::spec::ROOT_MARKER;
use super::util::Nat;
use organ_core::exit::OrganError;
use organ_core::json::{self, JsonValue};
use std::collections::{BTreeMap, BTreeSet};

pub const KINDS: [&str; 4] = [
    "dependencies",
    "devDependencies",
    "optionalDependencies",
    "peerDependencies",
];

#[derive(Clone)]
pub struct Pkg {
    pub path: String,
    pub name: Option<JsonValue>,
    pub version: Option<String>,
    pub deps: BTreeMap<String, String>,
    pub peer_deps: BTreeMap<String, String>,
    pub optional_deps: BTreeMap<String, String>,
    pub link: bool,
}

#[derive(Clone)]
pub struct Lock {
    pub packages: Vec<Pkg>,
    pub root_manifest_deps: BTreeMap<String, String>,
    pub root_optional_deps: BTreeMap<String, String>,
}

#[derive(Clone)]
pub struct Manifest {
    pub name: Option<String>,
    pub deps: BTreeMap<String, BTreeMap<String, String>>,
    pub overrides: BTreeMap<String, String>,
    pub resolutions: BTreeMap<String, String>,
}

#[derive(Clone)]
pub struct Edge {
    pub declaring_path: String,
    pub declaring_package: Option<JsonValue>,
    pub dependency: String,
    pub range: String,
    pub locked_path: Option<String>,
    pub locked_version: Option<String>,
    pub optional: bool,
}

#[derive(Clone)]
pub struct Requester {
    pub requester: String,
    pub requester_path: Vec<String>,
    pub range: String,
    pub locked_path: String,
}

pub type VersionMap = Vec<(String, Vec<Requester>)>;
pub type GroupMap = Vec<(String, VersionMap)>;

pub struct Graph {
    pub nodes: BTreeMap<String, Pkg>,
    pub edges: Vec<Edge>,
    pub reachable: BTreeSet<String>,
}

pub fn find_version<'a>(vm: &'a VersionMap, version: &str) -> Option<&'a Vec<Requester>> {
    vm.iter().find(|(v, _)| v == version).map(|(_, r)| r)
}

pub fn find_group<'a>(groups: &'a GroupMap, name: &str) -> Option<&'a VersionMap> {
    groups.iter().find(|(n, _)| n == name).map(|(_, v)| v)
}

pub fn resolve_dependency(
    packages_by_path: &BTreeMap<String, Pkg>,
    from_path: &str,
    name: &str,
) -> Option<String> {
    let mut scope = if from_path == ROOT_MARKER {
        String::new()
    } else {
        from_path.to_string()
    };
    loop {
        let candidate = if !scope.is_empty() {
            format!("{}/node_modules/{}", scope, name)
        } else {
            format!("node_modules/{}", name)
        };
        if packages_by_path.contains_key(&candidate) {
            return Some(candidate);
        }
        if scope.is_empty() {
            return None;
        }
        let marker = "/node_modules/";
        match scope.rfind(marker) {
            None => scope = String::new(),
            Some(idx) => scope = scope[..idx].to_string(),
        }
    }
}

pub fn build_graph(manifest: &Manifest, lock: &Lock) -> Result<Graph, OrganError> {
    let mut packages_by_path: BTreeMap<String, Pkg> = BTreeMap::new();
    for pkg in &lock.packages {
        if pkg.path.is_empty() {
            return Err(OrganError::value_error("lock.packages 每项必须有非空 path"));
        }
        if pkg.path == ROOT_MARKER {
            return Err(OrganError::value_error(
                "lock.packages 不应包含根条目（根声明以 subject.manifest 为准）",
            ));
        }
        packages_by_path.insert(pkg.path.clone(), pkg.clone());
    }

    let mut edges: Vec<Edge> = Vec::new();
    {
        let mut push_edge = |declaring_path: &str,
                             kind: &str,
                             dependency: &str,
                             range_str: &str,
                             lock_entry: Option<&Pkg>| {
            let requester = packages_by_path.get(declaring_path);
            edges.push(Edge {
                declaring_path: declaring_path.to_string(),
                declaring_package: requester.and_then(|r| r.name.clone()),
                dependency: dependency.to_string(),
                range: range_str.to_string(),
                locked_path: lock_entry.map(|e| e.path.clone()),
                locked_version: lock_entry.and_then(|e| e.version.clone()),
                optional: kind == "optionalDependencies",
            });
        };

        for kind in KINDS {
            if let Some(kind_map) = manifest.deps.get(kind) {
                for (name, range_str) in kind_map {
                    let locked_path = resolve_dependency(&packages_by_path, ROOT_MARKER, name);
                    let entry = locked_path
                        .as_ref()
                        .and_then(|p| packages_by_path.get(p));
                    push_edge(ROOT_MARKER, kind, name, range_str, entry);
                }
            }
        }

        for pkg in &lock.packages {
            let fields: [(&str, &str); 3] = [
                ("deps", "dependencies"),
                ("optional_deps", "optionalDependencies"),
                ("peer_deps", "peerDependencies"),
            ];
            for (field, kind) in fields {
                let kind_map = match field {
                    "deps" => &pkg.deps,
                    "optional_deps" => &pkg.optional_deps,
                    _ => &pkg.peer_deps,
                };
                for (name, range_str) in kind_map {
                    let locked_path =
                        resolve_dependency(&packages_by_path, &pkg.path, name);
                    let entry = locked_path
                        .as_ref()
                        .and_then(|p| packages_by_path.get(p));
                    push_edge(&pkg.path, kind, name, range_str, entry);
                }
            }
        }
    }

    let reachable = compute_reachable(&edges);
    Ok(Graph {
        nodes: packages_by_path,
        edges,
        reachable,
    })
}

fn compute_reachable(edges: &[Edge]) -> BTreeSet<String> {
    let mut by_requester: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for edge in edges {
        let lp = match &edge.locked_path {
            Some(p) if !p.is_empty() => p,
            _ => continue,
        };
        by_requester
            .entry(edge.declaring_path.clone())
            .or_default()
            .push(lp.clone());
    }
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut stack: Vec<String> = by_requester
        .get(ROOT_MARKER)
        .cloned()
        .unwrap_or_default();
    while let Some(path) = stack.pop() {
        if seen.contains(&path) {
            continue;
        }
        seen.insert(path.clone());
        if let Some(nexts) = by_requester.get(&path) {
            for next in nexts {
                stack.push(next.clone());
            }
        }
    }
    seen
}

pub fn path_to_chain(packages_by_path: &BTreeMap<String, Pkg>, declaring_path: &str) -> Vec<String> {
    if declaring_path == ROOT_MARKER {
        return vec![ROOT_MARKER.to_string()];
    }
    let mut chain: Vec<String> = Vec::new();
    let mut scope = declaring_path.to_string();
    loop {
        let marker = "/node_modules/";
        let idx = scope.rfind(marker);
        let raw_last: &str = match idx {
            Some(i) => &scope[i + marker.len()..],
            None => &scope[..],
        };
        let last = if let Some(rest) = raw_last.strip_prefix("node_modules/") {
            rest
        } else {
            raw_last
        };
        let entry = packages_by_path.get(&scope);
        let version = match entry.and_then(|e| e.version.as_ref()) {
            Some(v) if !v.is_empty() => format!("@{}", v),
            _ => String::new(),
        };
        chain.insert(0, format!("{}{}", last, version));
        match idx {
            None => break,
            Some(i) => scope = scope[..i].to_string(),
        }
    }
    let mut out = vec![ROOT_MARKER.to_string()];
    out.extend(chain);
    out
}

fn truthy_name(name: &Option<JsonValue>) -> Option<String> {
    match name {
        None => None,
        Some(JsonValue::Null) => None,
        Some(JsonValue::Str(s)) => {
            if s.is_empty() {
                None
            } else {
                Some(s.clone())
            }
        }
        Some(v) => {
            if v.truthy() {
                Some(json::py_str(v))
            } else {
                None
            }
        }
    }
}

pub fn group_by_name(edges: &[Edge], packages_by_path: &BTreeMap<String, Pkg>) -> GroupMap {
    let mut groups: GroupMap = Vec::new();
    for edge in edges {
        let entry = match edge
            .locked_path
            .as_ref()
            .and_then(|p| packages_by_path.get(p))
        {
            Some(e) => e,
            None => continue,
        };
        let name = match truthy_name(&entry.name) {
            Some(n) => n,
            None => continue,
        };
        let version = match &entry.version {
            Some(v) if !v.is_empty() => v.clone(),
            _ => continue,
        };
        let chain = path_to_chain(packages_by_path, &edge.declaring_path);
        let requester = Requester {
            requester: chain.join(" › "),
            requester_path: chain,
            range: edge.range.clone(),
            locked_path: entry.path.clone(),
        };
        // groups.setdefault(name, {}) then versions.setdefault(version, []).append(...)
        let gi = match groups.iter().position(|(n, _)| *n == name) {
            Some(i) => i,
            None => {
                groups.push((name, Vec::new()));
                groups.len() - 1
            }
        };
        let vm = &mut groups[gi].1;
        match vm.iter().position(|(v, _)| *v == version) {
            Some(vi) => vm[vi].1.push(requester),
            None => vm.push((version, vec![requester])),
        }
    }
    groups
}

#[derive(Clone)]
pub struct PrereleaseTarget {
    pub version: String,
    pub major: Nat,
    pub minor: Nat,
    pub patch: Nat,
    pub is_prerelease: bool,
}

pub fn prerelease_targets_from_lock(lock: &Lock) -> BTreeMap<String, Vec<PrereleaseTarget>> {
    let mut map_out: BTreeMap<String, Vec<PrereleaseTarget>> = BTreeMap::new();
    for pkg in &lock.packages {
        if pkg.path == ROOT_MARKER {
            continue;
        }
        let name = match truthy_name(&pkg.name) {
            Some(n) => n,
            None => continue,
        };
        let version = match &pkg.version {
            Some(v) if !v.is_empty() => v.clone(),
            _ => continue,
        };
        if !version.contains('-') {
            continue;
        }
        let head0 = version.split('-').next().unwrap_or("");
        let head = head0.split('+').next().unwrap_or("");
        let parts: Vec<&str> = head.split('.').collect();
        if parts.len() != 3
            || !parts
                .iter()
                .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
        {
            continue;
        }
        let maj = Nat::from_digits(parts[0]).unwrap();
        let mino = Nat::from_digits(parts[1]).unwrap();
        let pat = Nat::from_digits(parts[2]).unwrap();
        map_out.entry(name).or_default().push(PrereleaseTarget {
            version,
            major: maj,
            minor: mino,
            patch: pat,
            is_prerelease: true,
        });
    }
    map_out
}
