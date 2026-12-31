//! Spec surface: rule ids, default severity tables, thresholds and modes.
//! 1:1 port of `version_audit/spec.py`.

pub const MODES: [&str; 5] = ["audit", "range-lint", "lock-manifest", "dedupe", "conflict"];
pub const DEFAULT_MODE: &str = "audit";
pub const MAX_REQUESTERS: usize = 12;
pub const ROOT_MARKER: &str = "<root>";

pub const RULE_R1: &str = "va-r1-unbounded";
pub const RULE_R2: &str = "va-r2-wildcard";
pub const RULE_R3: &str = "va-r3-zero-shrink";
pub const RULE_R4: &str = "va-r4-prerelease-unreachable";
pub const RULE_R5: &str = "va-r5-empty-intersection";
pub const RULE_R6: &str = "va-r6-branch-redundant";
pub const RULE_R7: &str = "va-r7-build-metadata";
pub const RULE_R8: &str = "va-r8-bare-version";

pub const RULE_MANIFEST_NOT_SATISFIED: &str = "va-manifest-not-satisfied";
pub const RULE_MISSING_FROM_LOCK: &str = "va-missing-from-lock";
pub const RULE_MANIFEST_CHANGED_UNSYNCED: &str = "va-manifest-changed-unsynced";
pub const RULE_LOCK_EXTRA_UNDECLARED: &str = "va-lock-extra-undeclared";
pub const RULE_LOCK_OUTDATED: &str = "va-lock-outdated";
pub const RULE_LOCK_ENTRY_NO_VERSION: &str = "va-lock-entry-no-version";

pub const RULE_CONVERGIBLE: &str = "va-convergible";
pub const RULE_REQUIRES_OVERRIDE: &str = "va-requires-override";
pub const RULE_NOT_CONVERGIBLE: &str = "va-not-convergible";

pub const RULE_PEER_CONFLICT: &str = "va-peer-conflict";
pub const RULE_VERSION_CONFLICT: &str = "va-version-conflict";

pub const RULE_SUMMARY: &str = "va-summary";

pub fn severity_to_verdict(severity: &str) -> &'static str {
    match severity {
        "error" => "error",
        "warning" => "warn",
        "info" => "info",
        _ => "info",
    }
}

pub fn lint_severity(rule: &str) -> &'static str {
    match rule {
        "R1" => "warning",
        "R2" => "warning",
        "R3" => "info",
        "R4" => "warning",
        "R5" => "error",
        "R6" => "warning",
        "R7" => "info",
        "R8" => "info",
        _ => "info",
    }
}

pub fn lock_severity(kind: &str) -> &'static str {
    match kind {
        "manifest-not-satisfied" => "error",
        "missing-from-lock" => "error",
        "manifest-changed-unsynced" => "error",
        "lock-extra-undeclared" => "warning",
        "lock-outdated" => "warning",
        _ => "info",
    }
}

pub fn dedupe_severity(status: &str) -> &'static str {
    match status {
        "CONVERGIBLE" => "info",
        "NOT_CONVERGIBLE" => "error",
        "REQUIRES_OVERRIDE" => "warning",
        _ => "info",
    }
}

pub fn conflict_severity(kind: &str) -> &'static str {
    match kind {
        "peer-conflict" => "error",
        "version-conflict" => "error",
        _ => "info",
    }
}

pub fn rule_by_lint(rule: &str) -> &'static str {
    match rule {
        "R1" => RULE_R1,
        "R2" => RULE_R2,
        "R3" => RULE_R3,
        "R4" => RULE_R4,
        "R5" => RULE_R5,
        "R6" => RULE_R6,
        "R7" => RULE_R7,
        "R8" => RULE_R8,
        _ => RULE_R1,
    }
}

pub fn rule_by_lock(kind: &str) -> &'static str {
    match kind {
        "manifest-not-satisfied" => RULE_MANIFEST_NOT_SATISFIED,
        "missing-from-lock" => RULE_MISSING_FROM_LOCK,
        "manifest-changed-unsynced" => RULE_MANIFEST_CHANGED_UNSYNCED,
        "lock-extra-undeclared" => RULE_LOCK_EXTRA_UNDECLARED,
        "lock-outdated" => RULE_LOCK_OUTDATED,
        _ => RULE_MANIFEST_NOT_SATISFIED,
    }
}
