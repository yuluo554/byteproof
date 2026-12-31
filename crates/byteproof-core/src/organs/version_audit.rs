//! Organ \`version-audit\`: npm version-constraint audit ledger.
//!
//! 1:1 port of \`src/byteproof/auditors/version_audit/{audit,spec,...}.py\`.

mod conflict;
mod dedupe;
mod graph;
mod interval;
mod lint;
mod lockcheck;
mod mus;
mod semver_core;
mod spec;
mod util;

use crate::records::{rec, INFO};
use graph::{Lock, Manifest, Pkg, KINDS};
use organ_core::basis::Basis;
use organ_core::exit::OrganError;
use organ_core::json::JsonValue;
use organ_core::ledger::Record;
use std::collections::BTreeMap;

struct Options {
    enable_r8: bool,
    strict: bool,
    ignore_peer: bool,
    max_requesters: usize,
    prefer: Option<String>,
}

fn obj_get_last<'a>(obj: &'a [(String, JsonValue)], key: &str) -> Option<&'a JsonValue> {
    obj.iter().rev().find(|(k, _)| k == key).map(|(_, v)| v)
}

fn opt_string_map(
    value: Option<&JsonValue>,
    label: &str,
) -> Result<BTreeMap<String, String>, OrganError> {
    let v = match value {
        None => return Ok(BTreeMap::new()),
        Some(v) => v,
    };
    if v.is_null() {
        return Ok(BTreeMap::new());
    }
    let obj = match v.as_object() {
        Some(o) => o,
        None => return Err(OrganError::value_error(format!("{} 必须是对象", label))),
    };
    let mut keys: Vec<String> = obj.iter().map(|(k, _)| k.clone()).collect();
    keys.sort();
    keys.dedup();
    let mut out = BTreeMap::new();
    for key in keys {
        let entry = match obj_get_last(obj, &key) {
            Some(e) => e,
            None => continue,
        };
        match entry.as_str() {
            Some(s) => {
                out.insert(key, s.to_string());
            }
            None => {
                return Err(OrganError::value_error(format!(
                    "{}.{} 必须是字符串",
                    label, key
                )))
            }
        }
    }
    Ok(out)
}

fn mode_of(subject: &JsonValue) -> Result<String, OrganError> {
    match subject.get("mode") {
        None => Ok(spec::DEFAULT_MODE.to_string()),
        Some(v) => match v.as_str() {
            Some(s) if spec::MODES.contains(&s) => Ok(s.to_string()),
            _ => Err(OrganError::value_error(format!(
                "subject.mode 必须是 {} 之一",
                spec::MODES.join("|")
            ))),
        },
    }
}

fn manifest_ir(subject: &JsonValue) -> Result<Manifest, OrganError> {
    let manifest = match subject.get("manifest") {
        Some(v) if v.as_object().is_some() => v,
        _ => return Err(OrganError::value_error("subject.manifest 必须是对象")),
    };
    let name = match manifest.get("name") {
        None => None,
        Some(JsonValue::Null) => None,
        Some(v) => match v.as_str() {
            Some(s) => Some(s.to_string()),
            None => return Err(OrganError::value_error("manifest.name 必须是字符串或 null")),
        },
    };
    let deps_raw_obj: Option<&[(String, JsonValue)]> = match manifest.get("deps") {
        None => None,
        Some(JsonValue::Null) => None,
        Some(v) => match v.as_object() {
            Some(o) => Some(o),
            None => return Err(OrganError::value_error("manifest.deps 必须是对象")),
        },
    };
    let mut deps: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    for kind in KINDS {
        let kind_val = deps_raw_obj.and_then(|o| obj_get_last(o, kind));
        let kind_obj: Option<&[(String, JsonValue)]> = match kind_val {
            None => None,
            Some(JsonValue::Null) => None,
            Some(v) => match v.as_object() {
                Some(o) => Some(o),
                None => {
                    return Err(OrganError::value_error(format!(
                        "manifest.deps.{} 必须是对象",
                        kind
                    )))
                }
            },
        };
        let mut checked: BTreeMap<String, String> = BTreeMap::new();
        if let Some(obj) = kind_obj {
            let mut keys: Vec<String> = obj.iter().map(|(k, _)| k.clone()).collect();
            keys.sort();
            keys.dedup();
            for dep_name in keys {
                let value = match obj_get_last(obj, &dep_name) {
                    Some(v) => v,
                    None => continue,
                };
                match value.as_str() {
                    Some(s) => {
                        checked.insert(dep_name, s.to_string());
                    }
                    None => {
                        return Err(OrganError::value_error(format!(
                            "manifest.deps.{}.{} 必须是字符串",
                            kind, dep_name
                        )))
                    }
                }
            }
        }
        deps.insert(kind.to_string(), checked);
    }
    let overrides = opt_string_map(manifest.get("overrides"), "manifest.overrides")?;
    let resolutions = opt_string_map(manifest.get("resolutions"), "manifest.resolutions")?;
    Ok(Manifest {
        name,
        deps,
        overrides,
        resolutions,
    })
}

fn lock_ir(subject: &JsonValue) -> Result<Lock, OrganError> {
    let lock = match subject.get("lock") {
        Some(v) if v.as_object().is_some() => v,
        _ => return Err(OrganError::value_error("subject.lock 必须是对象")),
    };
    let packages_raw: Option<&[JsonValue]> = match lock.get("packages") {
        None => None,
        Some(JsonValue::Null) => None,
        Some(v) => match v.as_array() {
            Some(a) => Some(a),
            None => return Err(OrganError::value_error("lock.packages 必须是数组")),
        },
    };
    let mut packages: Vec<Pkg> = Vec::new();
    if let Some(arr) = packages_raw {
        for pkg in arr {
            let obj = match pkg.as_object() {
                Some(o) => o,
                None => return Err(OrganError::value_error("lock.packages 的每一项必须是对象")),
            };
            let path = match obj_get_last(obj, "path").and_then(|v| v.as_str()) {
                Some(s) if !s.is_empty() => s.to_string(),
                _ => return Err(OrganError::value_error("lock.packages 每项必须有非空 path")),
            };
            if path == spec::ROOT_MARKER {
                return Err(OrganError::value_error(
                    "lock.packages 不应包含根条目（根声明以 subject.manifest 为准）",
                ));
            }
            let version = match obj_get_last(obj, "version") {
                None => None,
                Some(JsonValue::Null) => None,
                Some(v) => match v.as_str() {
                    Some(s) => Some(s.to_string()),
                    None => {
                        return Err(OrganError::value_error(
                            "lock.packages[].version 必须是字符串或 null",
                        ))
                    }
                },
            };
            let name = match obj_get_last(obj, "name") {
                None => None,
                Some(JsonValue::Null) => None,
                Some(v) => Some(v.clone()),
            };
            let deps = opt_string_map(
                obj_get_last(obj, "deps"),
                &format!("lock.packages[{}].deps", path),
            )?;
            let _dev_deps = opt_string_map(
                obj_get_last(obj, "dev_deps"),
                &format!("lock.packages[{}].dev_deps", path),
            )?;
            let peer_deps = opt_string_map(
                obj_get_last(obj, "peer_deps"),
                &format!("lock.packages[{}].peer_deps", path),
            )?;
            let optional_deps = opt_string_map(
                obj_get_last(obj, "optional_deps"),
                &format!("lock.packages[{}].optional_deps", path),
            )?;
            let link = matches!(obj_get_last(obj, "link"), Some(JsonValue::Bool(true)));
            packages.push(Pkg {
                path,
                name,
                version,
                deps,
                peer_deps,
                optional_deps,
                link,
            });
        }
    }
    let root_manifest_deps =
        opt_string_map(lock.get("root_manifest_deps"), "lock.root_manifest_deps")?;
    let root_optional_deps =
        opt_string_map(lock.get("root_optional_deps"), "lock.root_optional_deps")?;
    Ok(Lock {
        packages,
        root_manifest_deps,
        root_optional_deps,
    })
}

fn options_of(subject: &JsonValue) -> Result<Options, OrganError> {
    let raw_opt = subject.get("options");
    let raw: Option<&[(String, JsonValue)]> = match raw_opt {
        None => None,
        Some(JsonValue::Null) => None,
        Some(v) => match v.as_object() {
            Some(o) => Some(o),
            None => return Err(OrganError::value_error("subject.options 必须是对象")),
        },
    };
    let get = |k: &str| raw.and_then(|o| obj_get_last(o, k));
    let prefer = match get("prefer") {
        None => None,
        Some(JsonValue::Null) => None,
        Some(v) => match v.as_str() {
            Some(s) if s == "latest" || s == "min-change" => Some(s.to_string()),
            _ => {
                return Err(OrganError::value_error(
                    "options.prefer 必须是 latest|min-change|null",
                ))
            }
        },
    };
    let max_requesters = match get("max_requesters") {
        None => spec::MAX_REQUESTERS,
        Some(v) => match v {
            JsonValue::Int(i) if *i >= 1 => *i as usize,
            JsonValue::BigInt(s) => {
                if s.starts_with('-') || s.chars().all(|c| c == '0') {
                    return Err(OrganError::value_error(
                        "options.max_requesters 必须是正整数",
                    ));
                }
                usize::MAX
            }
            _ => {
                return Err(OrganError::value_error(
                    "options.max_requesters 必须是正整数",
                ))
            }
        },
    };
    Ok(Options {
        enable_r8: matches!(get("enable_r8"), Some(JsonValue::Bool(true))),
        strict: matches!(get("strict"), Some(JsonValue::Bool(true))),
        ignore_peer: matches!(get("ignore_peer"), Some(JsonValue::Bool(true))),
        max_requesters,
        prefer,
    })
}

fn flatten_declarations(manifest: &Manifest) -> Vec<lint::Declaration> {
    let mut out = Vec::new();
    for kind in KINDS {
        if let Some(m) = manifest.deps.get(kind) {
            for (name, raw) in m {
                out.push(lint::Declaration {
                    kind: kind.to_string(),
                    name: name.clone(),
                    raw_range: raw.clone(),
                });
            }
        }
    }
    for (name, raw) in &manifest.overrides {
        out.push(lint::Declaration {
            kind: "overrides".to_string(),
            name: name.clone(),
            raw_range: raw.clone(),
        });
    }
    for (name, raw) in &manifest.resolutions {
        out.push(lint::Declaration {
            kind: "resolutions".to_string(),
            name: name.clone(),
            raw_range: raw.clone(),
        });
    }
    out
}

fn str_array(items: &[String]) -> JsonValue {
    JsonValue::arr(items.iter().map(|s| JsonValue::str(s.clone())).collect())
}

fn lock_path_of(finding: &lockcheck::LockFinding) -> Result<String, OrganError> {
    match finding.kind.as_str() {
        "manifest-not-satisfied" | "missing-from-lock" | "lock-outdated" => {
            let last = finding
                .declaring_path
                .last()
                .map(|s| s.as_str())
                .unwrap_or("-");
            Ok(format!("lock.edges[{} → {}]", last, finding.dependency))
        }
        "manifest-changed-unsynced" => Ok(format!(
            "lock.root.{}.{}",
            finding.root_kind.as_deref().unwrap_or("dependencies"),
            finding.dependency
        )),
        "lock-extra-undeclared" => {
            let lp = match &finding.locked_path {
                Some(p) => p.clone(),
                None => {
                    if finding.dependency.is_empty() {
                        "?".to_string()
                    } else {
                        finding.dependency.clone()
                    }
                }
            };
            Ok(format!("lock.packages.{}", lp))
        }
        other => Err(OrganError::value_error(format!("未知 M2 kind：{}", other))),
    }
}

fn lock_evidence(f: &lockcheck::LockFinding) -> Vec<(String, JsonValue)> {
    let opt_str = |v: &Option<String>| match v {
        Some(s) => JsonValue::str(s.clone()),
        None => JsonValue::Null,
    };
    vec![
        ("kind".to_string(), JsonValue::str(f.kind.clone())),
        (
            "declaring_package".to_string(),
            match &f.declaring_package {
                Some(s) => JsonValue::str(s.clone()),
                None => JsonValue::Null,
            },
        ),
        ("declaring_path".to_string(), str_array(&f.declaring_path)),
        (
            "dependency".to_string(),
            JsonValue::str(f.dependency.clone()),
        ),
        ("declared_range".to_string(), opt_str(&f.declared_range)),
        ("locked_version".to_string(), opt_str(&f.locked_version)),
        ("requester_path".to_string(), str_array(&f.requester_path)),
        ("severity".to_string(), JsonValue::str(f.severity.clone())),
    ]
}

fn minimal_conflict_item_json(m: &dedupe::MusConflictItem) -> JsonValue {
    JsonValue::obj(vec![
        ("requester", JsonValue::str(m.requester.clone())),
        ("range", JsonValue::str(m.range.clone())),
        ("requester_path", str_array(&m.requester_path)),
    ])
}

fn dedupe_evidence(item: &dedupe::DedupeItem) -> Vec<(String, JsonValue)> {
    let targets = JsonValue::arr(
        item.targets
            .iter()
            .map(|t| {
                JsonValue::obj(vec![
                    ("version", JsonValue::str(t.version.clone())),
                    ("preferred", JsonValue::Bool(t.preferred.unwrap_or(false))),
                    (
                        "proof",
                        JsonValue::arr(
                            t.proof
                                .iter()
                                .map(|p| {
                                    JsonValue::obj(vec![
                                        ("requester", JsonValue::str(p.requester.clone())),
                                        ("range", JsonValue::str(p.range.clone())),
                                        ("satisfies", JsonValue::Bool(p.satisfies)),
                                    ])
                                })
                                .collect(),
                        ),
                    ),
                ])
            })
            .collect(),
    );
    let mcs = match &item.minimal_conflict_set {
        Some(v) => JsonValue::arr(v.iter().map(minimal_conflict_item_json).collect()),
        None => JsonValue::Null,
    };
    let mcss = match &item.minimal_conflict_sets {
        Some(sets) => JsonValue::arr(
            sets.iter()
                .map(|s| JsonValue::arr(s.iter().map(minimal_conflict_item_json).collect()))
                .collect(),
        ),
        None => JsonValue::Null,
    };
    let opt_str = |v: &Option<String>| match v {
        Some(s) => JsonValue::str(s.clone()),
        None => JsonValue::Null,
    };
    vec![
        ("package".to_string(), JsonValue::str(item.package.clone())),
        ("status".to_string(), JsonValue::str(item.status.clone())),
        (
            "locked_versions".to_string(),
            str_array(&item.locked_versions),
        ),
        (
            "requesters".to_string(),
            JsonValue::Int(item.requesters as i64),
        ),
        ("targets".to_string(), targets),
        ("minimal_conflict_set".to_string(), mcs),
        ("minimal_conflict_sets".to_string(), mcss),
        ("reason".to_string(), opt_str(&item.reason)),
        ("degraded".to_string(), JsonValue::Bool(item.degraded)),
        ("degrade_reason".to_string(), opt_str(&item.degrade_reason)),
        (
            "suggestion".to_string(),
            match &item.suggestion {
                Some(v) => v.clone(),
                None => JsonValue::Null,
            },
        ),
        (
            "severity".to_string(),
            JsonValue::str(item.severity.clone()),
        ),
    ]
}

fn dedupe_message(item: &dedupe::DedupeItem) -> String {
    if item.status == "CONVERGIBLE" {
        let joined = item
            .targets
            .iter()
            .map(|t| t.version.clone())
            .collect::<Vec<_>>()
            .join("、");
        let targets_str = if joined.is_empty() {
            "（无）".to_string()
        } else {
            joined
        };
        return format!(
            "{}：{} 个已锁定版本全部满足全部请求者 → 可收敛；可行目标 {}",
            item.package,
            item.locked_versions.len(),
            targets_str
        );
    }
    let note = if item.degraded {
        format!(
            "超限降级（{}）；",
            item.degrade_reason.as_deref().unwrap_or("None")
        )
    } else {
        String::new()
    };
    format!(
        "{}：{}{} 条请求者无共同可满足版本（{}）→ 最小冲突集 {} 条",
        item.package,
        note,
        item.requesters,
        item.reason.as_deref().unwrap_or("None"),
        item.minimal_conflict_set
            .as_ref()
            .map(|v| v.len())
            .unwrap_or(0)
    )
}

fn conflict_evidence(item: &conflict::ConflictItem) -> Vec<(String, JsonValue)> {
    let opt_str = |v: &Option<String>| match v {
        Some(s) => JsonValue::str(s.clone()),
        None => JsonValue::Null,
    };
    vec![
        ("kind".to_string(), JsonValue::str(item.kind.clone())),
        ("package".to_string(), JsonValue::str(item.package.clone())),
        ("locked_version".to_string(), opt_str(&item.locked_version)),
        (
            "minimal_set".to_string(),
            JsonValue::arr(item.minimal_set.iter().map(|m| m.to_json()).collect()),
        ),
        (
            "requesters".to_string(),
            match item.requesters {
                Some(n) => JsonValue::Int(n as i64),
                None => JsonValue::Null,
            },
        ),
        ("conflict_proof".to_string(), item.conflict_proof.clone()),
        ("degraded".to_string(), JsonValue::Bool(item.degraded)),
        ("degrade_reason".to_string(), opt_str(&item.degrade_reason)),
        ("downgraded_by".to_string(), opt_str(&item.downgraded_by)),
        (
            "severity".to_string(),
            JsonValue::str(item.severity.clone()),
        ),
    ]
}

pub fn evaluate(subject: &JsonValue, basis: &Basis) -> Result<Vec<Record>, OrganError> {
    let mode = mode_of(subject)?;
    let manifest = manifest_ir(subject)?;
    let lock = lock_ir(subject)?;
    let options = options_of(subject)?;

    let mut records: Vec<Record> = Vec::new();
    let mut blocking: usize = 0;
    let mut graph_opt: Option<graph::Graph> = None;

    if mode == "audit" || mode == "range-lint" {
        let declarations = flatten_declarations(&manifest);
        let targets = graph::prerelease_targets_from_lock(&lock);
        let findings = lint::run_range_lint(&declarations, options.enable_r8, &targets)?;
        for finding in findings {
            let rule_id = spec::rule_by_lint(&finding.rule);
            let verdict = spec::severity_to_verdict(&finding.severity);
            let path = format!("manifest.deps.{}.{}", finding.declaration, finding.package);
            let mut evidence: Vec<(String, JsonValue)> = vec![
                ("rule".to_string(), JsonValue::str(finding.rule.clone())),
                (
                    "package".to_string(),
                    JsonValue::str(finding.package.clone()),
                ),
                (
                    "declaration".to_string(),
                    JsonValue::str(finding.declaration.clone()),
                ),
                (
                    "raw_range".to_string(),
                    JsonValue::str(finding.raw_range.clone()),
                ),
                (
                    "expanded_range".to_string(),
                    match &finding.expanded_range {
                        Some(s) => JsonValue::str(s.clone()),
                        None => JsonValue::Null,
                    },
                ),
                (
                    "severity".to_string(),
                    JsonValue::str(finding.severity.clone()),
                ),
            ];
            if let Some(d) = &finding.details {
                evidence.push(("details".to_string(), d.clone()));
            }
            if finding.not_a_range {
                evidence.push(("not_a_range".to_string(), JsonValue::Bool(true)));
            }
            records.push(rec(
                basis,
                rule_id,
                verdict,
                &finding.evidence,
                &path,
                evidence,
            )?);
            if finding.severity == "error" {
                blocking += 1;
            }
        }
    }

    if mode == "audit" || mode == "lock-manifest" || mode == "dedupe" || mode == "conflict" {
        graph_opt = Some(graph::build_graph(&manifest, &lock)?);
    }

    if mode == "audit" || mode == "lock-manifest" {
        let graph = graph_opt.as_ref().unwrap();
        let result = lockcheck::run_lock_manifest_check(&manifest, &lock, graph, options.strict);
        for finding in &result.findings {
            let rule_id = spec::rule_by_lock(&finding.kind);
            let path = lock_path_of(finding)?;
            let verdict = spec::severity_to_verdict(&finding.severity);
            let evidence = lock_evidence(finding);
            records.push(rec(
                basis,
                rule_id,
                verdict,
                &finding.explanation,
                &path,
                evidence,
            )?);
            if finding.severity == "error" {
                blocking += 1;
            }
        }
        for degradation in &result.degradations {
            let count = records
                .iter()
                .filter(|r| r.key == spec::RULE_LOCK_ENTRY_NO_VERSION)
                .count();
            let path = format!("lock.degradation[{}]", count);
            let evidence = vec![("degraded".to_string(), JsonValue::Bool(true))];
            records.push(rec(
                basis,
                spec::RULE_LOCK_ENTRY_NO_VERSION,
                INFO,
                degradation,
                &path,
                evidence,
            )?);
        }
    }

    if mode == "audit" || mode == "dedupe" {
        let graph = graph_opt.as_ref().unwrap();
        let results = dedupe::run_dedupe_feasibility(
            graph,
            options.max_requesters,
            options.prefer.as_deref(),
        )?;
        for item in results {
            let rule_id = match item.status.as_str() {
                "CONVERGIBLE" => spec::RULE_CONVERGIBLE,
                "REQUIRES_OVERRIDE" => spec::RULE_REQUIRES_OVERRIDE,
                "NOT_CONVERGIBLE" => spec::RULE_NOT_CONVERGIBLE,
                _ => spec::RULE_CONVERGIBLE,
            };
            let verdict = spec::severity_to_verdict(&item.severity);
            let message = dedupe_message(&item);
            let path = format!("dedupe.{}", item.package);
            let evidence = dedupe_evidence(&item);
            records.push(rec(basis, rule_id, verdict, &message, &path, evidence)?);
            if item.severity == "error" {
                blocking += 1;
            }
        }
    }

    if mode == "audit" || mode == "conflict" {
        let graph = graph_opt.as_ref().unwrap();
        let conflicts =
            conflict::run_conflict_explain(graph, options.max_requesters, options.ignore_peer)?;
        for item in conflicts {
            let rule_id = if item.kind == "peer-conflict" {
                spec::RULE_PEER_CONFLICT
            } else {
                spec::RULE_VERSION_CONFLICT
            };
            let verdict = spec::severity_to_verdict(&item.severity);
            let decl_or_pkg = match &item.declaring_path {
                Some(p) if !p.is_empty() => p.clone(),
                _ => item.package.clone(),
            };
            let path = format!("conflicts.{}.{}", item.kind, decl_or_pkg);
            let evidence = conflict_evidence(&item);
            records.push(rec(
                basis,
                rule_id,
                verdict,
                &item.explanation,
                &path,
                evidence,
            )?);
            if item.severity == "error" {
                blocking += 1;
            }
        }
    }

    let mut counts = [0usize; 3];
    for record in &records {
        match record.verdict.as_str() {
            "error" => counts[0] += 1,
            "warn" => counts[1] += 1,
            "info" => counts[2] += 1,
            _ => {}
        }
    }
    let message = format!(
        "mode={}：error={} warn={} info={}（阻断 {} 条，旧仓默认 --fail-on=error 语义）",
        mode, counts[0], counts[1], counts[2], blocking
    );
    let evidence = vec![
        ("mode".to_string(), JsonValue::str(mode.clone())),
        ("error".to_string(), JsonValue::Int(counts[0] as i64)),
        ("warn".to_string(), JsonValue::Int(counts[1] as i64)),
        ("info".to_string(), JsonValue::Int(counts[2] as i64)),
        ("blocking".to_string(), JsonValue::Int(blocking as i64)),
    ];
    records.push(rec(
        basis,
        spec::RULE_SUMMARY,
        INFO,
        &message,
        "summary",
        evidence,
    )?);
    Ok(records)
}
