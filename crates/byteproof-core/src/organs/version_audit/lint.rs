//! M1 range-lint (R1-R8): 1:1 port of \`lint.py\`.

use super::graph::PrereleaseTarget;
use super::interval::{self, BoundV};
use super::semver_core;
use super::spec;
use super::util::{py_strip, quote, quote_opt, Nat};
use organ_core::exit::OrganError;
use organ_core::json::JsonValue;
use regex::Regex;
use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::sync::LazyLock;

static RE_GE_GT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(^|\s)(>=|>)").unwrap());
static RE_LT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(<)").unwrap());
static RE_X_TOKEN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[xX*]$").unwrap());
static RE_CARET_HEAD: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^([\^~])\s*v?(\d+)").unwrap());
static RE_BUILD_STRIP: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\+[0-9A-Za-z.-]+").unwrap());
static RE_BARE_VERSION: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\d+\.\d+\.\d+$").unwrap());

#[derive(Clone)]
pub struct LintHit {
    pub evidence: String,
    pub details: Option<JsonValue>,
    pub not_a_range: bool,
}

#[derive(Clone)]
pub struct Declaration {
    pub kind: String,
    pub name: String,
    pub raw_range: String,
}

#[derive(Clone)]
pub struct LintFinding {
    pub rule: String,
    pub package: String,
    pub declaration: String,
    pub raw_range: String,
    pub expanded_range: Option<String>,
    pub severity: String,
    pub evidence: String,
    pub details: Option<JsonValue>,
    pub not_a_range: bool,
}

fn hit(evidence: String) -> Option<LintHit> {
    Some(LintHit {
        evidence,
        details: None,
        not_a_range: false,
    })
}

pub fn check_r1(raw_range: &str, expanded: Option<&str>) -> Option<LintHit> {
    let expanded = expanded?;
    let offending: Vec<&str> = expanded
        .split("||")
        .map(py_strip)
        .filter(|b| RE_GE_GT.is_match(b) && !RE_LT.is_match(b))
        .collect();
    if offending.is_empty() {
        return None;
    }
    hit(format!(
        "validRange({}) = {}；分支 {} 无上界",
        quote(raw_range),
        quote(expanded),
        offending.join(" | ")
    ))
}

pub fn check_r2(raw_range: &str, expanded: Option<&str>) -> Option<LintHit> {
    if raw_range == "latest" {
        return Some(LintHit {
            evidence: "validRange('latest') = null → 它是 npm dist-tag，不是 semver 范围"
                .to_string(),
            details: None,
            not_a_range: true,
        });
    }
    let stripped = py_strip(raw_range);
    if stripped.is_empty() || RE_X_TOKEN.is_match(stripped) || expanded == Some("*") {
        return hit(format!(
            "validRange({}) = \"*\"（无任何约束）",
            quote(raw_range)
        ));
    }
    None
}

pub fn check_r3(raw_range: &str, expanded: Option<&str>) -> Result<Option<LintHit>, OrganError> {
    let expanded = match expanded {
        Some(e) => e,
        None => return Ok(None),
    };
    let stripped = py_strip(raw_range);
    let caps = match RE_CARET_HEAD.captures(stripped) {
        Some(c) => c,
        None => return Ok(None),
    };
    let g2 = caps.get(2).unwrap().as_str();
    let is_zero = Nat::from_digits(g2).map(|n| n.is_zero()).unwrap_or(false);
    if !is_zero {
        return Ok(None);
    }
    let norm = match interval::normalize_range(raw_range)? {
        Some(n) => n,
        None => return Ok(None),
    };
    let mut shrink = false;
    for b in &norm.branches {
        if let BoundV::Ver(maj, minor, patch) = &b.hi.v {
            if maj.is_zero() {
                let m_gt0 = minor.cmp(&Nat::zero()) == Ordering::Greater;
                let p_zero = patch.is_zero();
                let m_zero = minor.is_zero();
                let p_gt0 = patch.cmp(&Nat::zero()) == Ordering::Greater;
                if (m_gt0 && p_zero) || (m_zero && p_gt0) {
                    shrink = true;
                    break;
                }
            }
        }
    }
    if !shrink {
        return Ok(None);
    }
    Ok(hit(format!(
        "validRange({}) = {}（上界被收窄到 0.x 的小步进内）",
        quote(raw_range),
        quote(expanded)
    )))
}

pub fn check_r4(raw_range: &str, targets: &[PrereleaseTarget]) -> Option<LintHit> {
    let expanded = semver_core::valid_range(raw_range);
    if expanded.is_none() || targets.is_empty() {
        return None;
    }
    let mut results: Vec<(String, String)> = Vec::new();
    for target in targets {
        if !target.is_prerelease {
            continue;
        }
        if semver_core::satisfies(Some(&target.version), raw_range) {
            continue;
        }
        let base = format!("{}.{}.{}", target.major, target.minor, target.patch);
        let base_ok = semver_core::satisfies(Some(&base), raw_range);
        results.push((
            target.version.clone(),
            if base_ok {
                "prerelease-unreachable".to_string()
            } else {
                "target-not-in-candidate".to_string()
            },
        ));
    }
    if results.is_empty() {
        return None;
    }
    let evidence = results
        .iter()
        .map(|(target, reason)| {
            format!(
                "satisfies({}, {}) = false（{}）",
                quote(target),
                quote(raw_range),
                reason
            )
        })
        .collect::<Vec<_>>()
        .join("；");
    let details = JsonValue::arr(
        results
            .iter()
            .map(|(target, reason)| {
                JsonValue::obj(vec![
                    ("target", JsonValue::str(target.clone())),
                    ("reason", JsonValue::str(reason.clone())),
                ])
            })
            .collect(),
    );
    Some(LintHit {
        evidence,
        details: Some(details),
        not_a_range: false,
    })
}

pub fn check_r5(raw_range: &str) -> Result<Option<LintHit>, OrganError> {
    let empty = interval::range_is_empty(raw_range)?;
    if empty == Some(true) {
        return Ok(hit(format!(
            "validRange({}) 展开后无任何可满足版本（区间为空）",
            quote(raw_range)
        )));
    }
    Ok(None)
}

pub fn check_r6(raw_range: &str) -> Option<LintHit> {
    if !raw_range.contains("||") {
        return None;
    }
    let raw_branches: Vec<&str> = raw_range
        .split("||")
        .map(py_strip)
        .filter(|b| !b.is_empty())
        .collect();
    if raw_branches.len() < 2 {
        return None;
    }
    let branches: Vec<(String, String)> = raw_branches
        .iter()
        .map(|b| {
            (
                b.to_string(),
                semver_core::valid_range(b).unwrap_or_else(|| "*".to_string()),
            )
        })
        .collect();
    let mut redundant: Vec<(String, String)> = Vec::new();
    for i in 0..branches.len() {
        for j in 0..branches.len() {
            if i == j {
                continue;
            }
            let covered =
                semver_core::subset(&branches[i].1, &branches[j].1).unwrap_or(false);
            if covered {
                redundant.push((branches[i].0.clone(), branches[j].0.clone()));
            }
        }
    }
    if redundant.is_empty() {
        return None;
    }
    let evidence = redundant
        .iter()
        .map(|(branch, covered_by)| {
            format!(
                "subset(validRange({}), validRange({})) = true",
                quote(branch),
                quote(covered_by)
            )
        })
        .collect::<Vec<_>>()
        .join("；");
    let details = JsonValue::arr(
        redundant
            .iter()
            .map(|(branch, covered_by)| {
                JsonValue::obj(vec![
                    ("branch", JsonValue::str(branch.clone())),
                    ("covered_by", JsonValue::str(covered_by.clone())),
                ])
            })
            .collect(),
    );
    Some(LintHit {
        evidence,
        details: Some(details),
        not_a_range: false,
    })
}

pub fn check_r7(raw_range: &str) -> Option<LintHit> {
    if !raw_range.contains('+') {
        return None;
    }
    let stripped = RE_BUILD_STRIP.replace_all(raw_range, "").into_owned();
    let a = semver_core::valid_range(raw_range);
    let b = semver_core::valid_range(&stripped);
    match (&a, &b) {
        (Some(av), Some(bv)) if av == bv => Some(LintHit {
            evidence: format!(
                "validRange({}) = validRange({}) = {}：build metadata 不参与比较",
                quote(raw_range),
                quote(&stripped),
                quote(av)
            ),
            details: None,
            not_a_range: false,
        }),
        _ => None,
    }
}

pub fn check_r8(raw_range: &str) -> Option<LintHit> {
    if !RE_BARE_VERSION.is_match(py_strip(raw_range)) {
        return None;
    }
    let expanded = semver_core::valid_range(raw_range);
    Some(LintHit {
        evidence: format!(
            "npm 中 {} 是精确锁定（validRange = {}）；Cargo 中同样的字符是 caret 语义",
            quote(raw_range),
            quote_opt(expanded.as_deref())
        ),
        details: None,
        not_a_range: false,
    })
}

pub fn run_range_lint(
    declarations: &[Declaration],
    enable_r8: bool,
    prerelease_targets: &BTreeMap<String, Vec<PrereleaseTarget>>,
) -> Result<Vec<LintFinding>, OrganError> {
    let mut findings: Vec<LintFinding> = Vec::new();
    for decl in declarations {
        let name = &decl.name;
        let raw_range = &decl.raw_range;
        let expanded = semver_core::valid_range(raw_range);
        let base_package = name.clone();
        let base_declaration = decl.kind.clone();
        let base_raw = raw_range.clone();
        let base_expanded = expanded.clone();

        let push = |findings: &mut Vec<LintFinding>, rule: &str, h: LintHit| {
            let severity = spec::lint_severity(rule).to_string();
            findings.push(LintFinding {
                rule: rule.to_string(),
                package: base_package.clone(),
                declaration: base_declaration.clone(),
                raw_range: base_raw.clone(),
                expanded_range: base_expanded.clone(),
                severity,
                evidence: h.evidence,
                details: h.details,
                not_a_range: h.not_a_range,
            });
        };

        let r2 = check_r2(raw_range, expanded.as_deref());
        let r2_not_a_range = match &r2 {
            Some(h) => h.not_a_range,
            None => false,
        };
        if let Some(h) = r2 {
            push(&mut findings, "R2", h);
        }
        if !r2_not_a_range {
            if let Some(h) = check_r1(raw_range, expanded.as_deref()) {
                push(&mut findings, "R1", h);
            }
            if let Some(h) = check_r3(raw_range, expanded.as_deref())? {
                push(&mut findings, "R3", h);
            }
            if let Some(h) = check_r5(raw_range)? {
                push(&mut findings, "R5", h);
            }
            if let Some(h) = check_r6(raw_range) {
                push(&mut findings, "R6", h);
            }
            if let Some(h) = check_r7(raw_range) {
                push(&mut findings, "R7", h);
            }
            if enable_r8 {
                if let Some(h) = check_r8(raw_range) {
                    push(&mut findings, "R8", h);
                }
            }
            let targets: &[PrereleaseTarget] = match prerelease_targets.get(name) {
                Some(v) => v.as_slice(),
                None => &[],
            };
            if let Some(h) = check_r4(raw_range, targets) {
                push(&mut findings, "R4", h);
            }
        }
    }
    findings.sort_by(|a, b| {
        (&a.rule, &a.package, &a.declaration, &a.raw_range).cmp(&(
            &b.rule,
            &b.package,
            &b.declaration,
            &b.raw_range,
        ))
    });
    Ok(findings)
}
