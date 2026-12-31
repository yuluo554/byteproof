//! 口径面：规则块、默认策略、等级映射与报告阈值。
//! 1:1 port of `cert_ledger/spec.py`.

use organ_core::json::{self, JsonValue};

pub const MODES: [&str; 4] = ["inventory", "hygiene", "report", "containers"];
pub const LEVELS: [&str; 4] = ["ERROR", "WARN", "INFO", "off"];
pub const FAIL_ON_VALUES: [&str; 4] = ["ERROR", "WARN", "INFO", "none"];
pub const LEDGER_KIND: &str = "inventory";
pub const SOURCE_KINDS: [&str; 3] = ["file", "container", "store"];

pub const RULE_BLOCKS: [&str; 13] = [
    "hygiene.expired",
    "hygiene.expiring",
    "hygiene.cliff",
    "hygiene.weak_key.rsa",
    "hygiene.weak_key.ec",
    "hygiene.weak_sig",
    "hygiene.nist_2031",
    "hygiene.private_key",
    "hygiene.permissions",
    "hygiene.orphans",
    "hygiene.duplicates",
    "hygiene.container_truststore",
    "hygiene.container_password",
];

pub const RULE_INVENTORY: &str = "cl-inventory";
pub const RULE_EXPIRED: &str = "cl-expired";
pub const RULE_EXPIRING: &str = "cl-expiring";
pub const RULE_EXPIRY_CLIFF: &str = "cl-expiry-cliff";
pub const RULE_WEAK_KEY_RSA: &str = "cl-weak-key-rsa";
pub const RULE_WEAK_KEY_EC: &str = "cl-weak-key-ec";
pub const RULE_WEAK_SIG: &str = "cl-weak-sig";
pub const RULE_NIST_2031: &str = "cl-nist-2031";
pub const RULE_PRIVATE_KEY_UNENCRYPTED: &str = "cl-private-key-unencrypted";
pub const RULE_PERMISSION_TOO_OPEN: &str = "cl-permission-too-open";
pub const RULE_ORPHAN_CERT: &str = "cl-orphan-cert";
pub const RULE_ORPHAN_KEY: &str = "cl-orphan-key";
pub const RULE_DUPLICATE_CERT: &str = "cl-duplicate-cert";
pub const RULE_DUPLICATE_KEY: &str = "cl-duplicate-key";
pub const RULE_CONTAINER_TRUSTSTORE: &str = "cl-container-truststore";
pub const RULE_CONTAINER_OPEN_CREDENTIAL: &str = "cl-container-open-credential";
pub const RULE_DIAGNOSTIC: &str = "cl-diagnostic";
pub const RULE_POLICY_SUPPRESSED: &str = "cl-policy-suppressed";
pub const RULE_THRESHOLD_REACHED: &str = "cl-threshold-reached";
pub const RULE_DIFF: &str = "cl-diff";
pub const RULE_EXPIRY_TABLE: &str = "cl-expiry-table";
pub const RULE_LEDGER_SUMMARY: &str = "cl-ledger-summary";

pub fn block_rule(block: &str) -> Option<&'static str> {
    match block {
        "hygiene.expired" => Some(RULE_EXPIRED),
        "hygiene.expiring" => Some(RULE_EXPIRING),
        "hygiene.cliff" => Some(RULE_EXPIRY_CLIFF),
        "hygiene.weak_key.rsa" => Some(RULE_WEAK_KEY_RSA),
        "hygiene.weak_key.ec" => Some(RULE_WEAK_KEY_EC),
        "hygiene.weak_sig" => Some(RULE_WEAK_SIG),
        "hygiene.nist_2031" => Some(RULE_NIST_2031),
        "hygiene.private_key" => Some(RULE_PRIVATE_KEY_UNENCRYPTED),
        "hygiene.permissions" => Some(RULE_PERMISSION_TOO_OPEN),
        "hygiene.orphans" => Some(RULE_ORPHAN_CERT),
        "hygiene.duplicates" => Some(RULE_DUPLICATE_CERT),
        "hygiene.container_truststore" => Some(RULE_CONTAINER_TRUSTSTORE),
        "hygiene.container_password" => Some(RULE_CONTAINER_OPEN_CREDENTIAL),
        "hygiene.diagnostics" => Some(RULE_DIAGNOSTIC),
        _ => None,
    }
}

/// `CODE_RULES` 的字符串值条目（`WEAK_KEY` 的嵌套映射只经显式 rule_id 使用）。
pub fn code_rule(code: &str) -> Option<&'static str> {
    match code {
        "EXPIRED" => Some(RULE_EXPIRED),
        "EXPIRING" => Some(RULE_EXPIRING),
        "EXPIRY_CLIFF" => Some(RULE_EXPIRY_CLIFF),
        "WEAK_SIG" => Some(RULE_WEAK_SIG),
        "POLICY_NIST_2031" => Some(RULE_NIST_2031),
        "PRIVATE_KEY_UNENCRYPTED" => Some(RULE_PRIVATE_KEY_UNENCRYPTED),
        "PERMISSION_TOO_OPEN" => Some(RULE_PERMISSION_TOO_OPEN),
        "ORPHAN_CERT" => Some(RULE_ORPHAN_CERT),
        "ORPHAN_KEY" => Some(RULE_ORPHAN_KEY),
        "DUPLICATE_CERT" => Some(RULE_DUPLICATE_CERT),
        "DUPLICATE_KEY" => Some(RULE_DUPLICATE_KEY),
        "CONTAINER_TRUSTSTORE_WITH_KEY" => Some(RULE_CONTAINER_TRUSTSTORE),
        "CONTAINER_EMPTY_PASSWORD" => Some(RULE_CONTAINER_OPEN_CREDENTIAL),
        _ => None,
    }
}

pub fn signature_name(dotted: &str) -> String {
    let short = match dotted {
        "1.2.840.113549.1.1.2" => "md2WithRSAEncryption",
        "1.2.840.113549.1.1.4" => "md5WithRSAEncryption",
        "1.2.840.113549.1.1.5" => "sha1WithRSAEncryption",
        "1.2.840.113549.1.1.11" => "sha256WithRSAEncryption",
        "1.2.840.113549.1.1.12" => "sha384WithRSAEncryption",
        "1.2.840.113549.1.1.13" => "sha512WithRSAEncryption",
        "1.2.840.10045.4.1" => "ecdsa-with-SHA1",
        "1.2.840.10045.4.3.2" => "ecdsa-with-SHA256",
        "1.2.840.10045.4.3.3" => "ecdsa-with-SHA384",
        "1.2.840.10045.4.3.4" => "ecdsa-with-SHA512",
        other => other,
    };
    short.to_lowercase()
}

pub fn severity_rank(severity: &str) -> i64 {
    match severity {
        "ERROR" => 0,
        "WARN" => 1,
        "INFO" => 2,
        _ => 99,
    }
}

const DEFAULT_POLICY_JSON: &str = r#"{
  "policy_version": "1.1.0",
  "hygiene": {
    "expired": {"level": "ERROR"},
    "expiring": {"warn_days": 30, "level": "WARN"},
    "cliff": {"window_days": 30, "min_count": 3, "level": "WARN"},
    "weak_key": {
      "rsa": {"min_bits": 2048, "level": "WARN"},
      "ec": {
        "allowed_curves": ["secp256r1", "secp384r1", "secp521r1"],
        "level": "WARN"
      }
    },
    "weak_sig": {"forbidden_digests": ["sha1", "md5"], "level": "WARN"},
    "nist_2031": {
      "enabled": false,
      "bits": 2048,
      "level": "INFO",
      "statement": "按 NIST 时间表，2031 年起不再允许用于施加保护（当前仍属可接受使用）。"
    },
    "private_key": {"level": "WARN"},
    "permissions": {"max_posix_mode": "640", "level": "WARN"},
    "orphans": {"level": "INFO"},
    "duplicates": {"level": "INFO"},
    "container_truststore": {"level": "WARN"},
    "container_password": {"level": "INFO"},
    "diagnostics": {
      "default": "INFO",
      "codes": {
        "PARSE_FAILED": "WARN",
        "PARSE_UNSUPPORTED": "INFO",
        "CONTAINER_UNREADABLE": "WARN",
        "SOURCE_UNAVAILABLE": "INFO"
      }
    }
  },
  "report": {"default_fail_on": "ERROR"}
}"#;

/// 随包默认策略：与旧仓 `default-policy.json` 同值同序。
pub fn default_policy() -> JsonValue {
    json::parse(DEFAULT_POLICY_JSON).expect("default policy JSON is valid")
}
