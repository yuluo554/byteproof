//! `pack accept` (port of `byteproof/pack/accept.py`): profile + real artifact
//! + manifest -> acceptance-receipt.

use super::config_pair::{self, PairError};
use super::contract::{self, breach, g, input, is_valid_delivery_id, SIDES};
use super::jsonx::as_pyint;
use super::reader::{self, Limits, Reading, ReadingEntry, SUPPORTED_FORMATS};
use super::store;
use crate::organs::{artifact_drift, config_drift};
use crate::PRODUCT_VERSION;
use organ_core::basis::Basis;
use organ_core::exit::OrganError;
use organ_core::json::{self, py_repr_str, py_str, JsonValue};
use organ_core::ledger::{Record, Report};
use std::path::Path;

pub const DRIFT_ORGAN: &str = "artifact-drift";
pub const DRIFT_ADAPTER_ID: &str = "artifact-drift.container-facts/1";
pub const CONFIG_ORGAN: &str = "config-drift";
pub const ACCEPTANCE_ORGAN: &str = "acceptance";
/// `DRIFT_PACK.version` / `CONFIG_PACK.version` in the legacy organ packs.
const PACK_VERSION: &str = "1";
const ORGAN_FACT_KEYS: [&str; 3] = ["zip.mtime", "zip.external_attr", "zip.create_system"];
const BUDGET_REGIONS: [&str; 3] = ["entries_over_limit", "entry_over_limit", "total_over_budget"];

pub struct InspectOutcome {
    pub manifest: JsonValue,
    pub exit_code: i32,
    pub final_name: String,
}

pub struct AcceptOutcome {
    pub receipt: JsonValue,
    pub exit_code: i32,
    pub digest: String,
    pub final_name: String,
}

fn add_reason(list: &mut Vec<String>, reason: &str) {
    if !list.iter().any(|r| r == reason) {
        list.push(reason.to_string());
    }
}

fn set_or_push(pairs: &mut Vec<(String, JsonValue)>, key: &str, value: JsonValue) {
    if let Some(slot) = pairs.iter_mut().find(|(k, _)| k == key) {
        slot.1 = value;
    } else {
        pairs.push((key.to_string(), value));
    }
}

// ------------------------------------------------------------------- inspect
pub fn inspect_artifact(
    artifact: &str,
    delivery_id: &str,
    out_dir: &str,
    source_label: Option<&str>,
    build_command: Option<&str>,
) -> Result<InspectOutcome, OrganError> {
    if !is_valid_delivery_id(&JsonValue::str(delivery_id)) {
        return Err(breach(format!(
            "--delivery-id 非法：{}",
            py_repr_str(delivery_id)
        )));
    }
    store::check_output_dir(out_dir)?;
    let reading = reader::read_entries(artifact, None)?;
    let manifest = reader::build_manifest(&reading, delivery_id, source_label, build_command);
    contract::validate_manifest(&manifest)?;
    let final_name = store::stage_and_publish(
        out_dir,
        delivery_id,
        "manifest",
        &manifest,
        Some(contract::validate_manifest),
    )?;
    let exit_code = if g(g(&manifest, "coverage"), "status").as_str() == Some("complete") {
        0
    } else {
        1
    };
    Ok(InspectOutcome {
        manifest,
        exit_code,
        final_name,
    })
}

// -------------------------------------------------------------------- accept
pub fn accept_artifact(
    artifact: &str,
    manifest_path: &str,
    profile_path: &str,
    out_dir: &str,
    baseline: Option<&str>,
    party: &str,
) -> Result<(JsonValue, i32, String), OrganError> {
    let _ = out_dir;
    if !SIDES.contains(&party) {
        return Err(input(format!(
            "--party 只允许 sender/receiver：{}",
            py_repr_str(party)
        )));
    }
    let profile = store::read_json_object(profile_path, "profile")?;
    let manifest = store::read_json_object(manifest_path, "manifest")?;
    contract::validate_profile(&profile)?;
    contract::validate_manifest(&manifest)?;
    let manifest_sha256 = reader::file_sha256(manifest_path)?;
    let profile_sha256 = reader::file_sha256(profile_path)?;
    let (receipt, digest) = accept_core(
        artifact,
        &manifest,
        &manifest_sha256,
        &profile,
        &profile_sha256,
        baseline,
        party,
        None,
    )?;
    let exit_code = g(&receipt, "exit_code").as_i64().unwrap_or(1) as i32;
    Ok((receipt, exit_code, digest))
}

pub fn accept_and_write(
    artifact: &str,
    manifest_path: &str,
    profile_path: &str,
    out_dir: &str,
    baseline: Option<&str>,
    party: &str,
) -> Result<AcceptOutcome, OrganError> {
    let (receipt, exit_code, digest) = accept_artifact(
        artifact,
        manifest_path,
        profile_path,
        out_dir,
        baseline,
        party,
    )?;
    store::check_output_dir(out_dir)?;
    let delivery_id = g(&receipt, "delivery_id").as_str().unwrap_or("").to_string();
    let final_name = store::stage_and_publish(
        out_dir,
        &delivery_id,
        "receipt",
        &receipt,
        Some(validate_receipt_true),
    )?;
    Ok(AcceptOutcome {
        receipt,
        exit_code,
        digest,
        final_name,
    })
}

fn validate_receipt_true(payload: &JsonValue) -> Result<(), OrganError> {
    contract::validate_receipt(payload, true)
}

// -------------------------------------------------------------- audit context
struct Ctx<'a> {
    entries_ready: bool,
    reader_ready: bool,
    manifest: &'a JsonValue,
    observed: Option<&'a Reading>,
    baseline_reading: Option<&'a Reading>,
    profile: &'a JsonValue,
    artifact_path: &'a str,
    artifact_name: &'a str,
    artifact_sha: &'a str,
    findings: &'a mut Vec<JsonValue>,
    blocking_reasons: &'a mut Vec<String>,
    incomplete_reasons: &'a mut Vec<String>,
}

fn is_caught_organ_error(err: &OrganError) -> bool {
    if err.code == 3 && matches!(err.name.as_str(), "ContractError" | "RuleMissing") {
        return true;
    }
    if err.code == 2 && matches!(err.name.as_str(), "ValueError" | "InputInvalid") {
        return true;
    }
    false
}

fn block_json(organ: &str, version: &str, status: &str, records: usize, notes: &[String]) -> JsonValue {
    JsonValue::obj(vec![
        ("organ", JsonValue::str(organ)),
        ("version", JsonValue::str(version)),
        ("required", JsonValue::Bool(true)),
        ("status", JsonValue::str(status)),
        ("records", JsonValue::Int(records as i64)),
        (
            "notes",
            JsonValue::Array(notes.iter().map(|n| JsonValue::str(n.clone())).collect()),
        ),
    ])
}

fn prepare_organ(
    required: &JsonValue,
    organ_slug: &str,
    adapter_id: &str,
    status: &mut String,
    notes: &mut Vec<String>,
    incomplete_reasons: &mut Vec<String>,
) -> Result<Option<Basis>, OrganError> {
    let version = g(required, "version").as_str().unwrap_or("");
    if version != PACK_VERSION {
        *status = "missing_reader".to_string();
        notes.push(format!(
            "器官版本不符：profile={} 本机={}",
            version, PACK_VERSION
        ));
        add_reason(incomplete_reasons, "required_auditor_missing_reader");
        return Ok(None);
    }
    let adapter = g(required, "input_adapter").as_str().unwrap_or("");
    if adapter != adapter_id {
        *status = "missing_reader".to_string();
        notes.push(format!(
            "未知 input_adapter：{}（本批支持 {}）",
            adapter, adapter_id
        ));
        add_reason(incomplete_reasons, "required_auditor_missing_reader");
        return Ok(None);
    }
    let basis_text = match crate::data::shipped_basis(organ_slug) {
        Some(text) => text,
        None => {
            return Err(breach(format!(
                "随包规则包缺失：{}.basis.json",
                organ_slug
            )))
        }
    };
    let basis_json = json::parse(basis_text).map_err(|e| OrganError::json_error(&e))?;
    let basis = Basis::from_rules_json(&basis_json)?;
    let rule_ids = basis.rule_ids();
    let mut missing: Vec<String> = Vec::new();
    for check in g(required, "required_checks").as_array().unwrap_or(&[]) {
        let text = py_str(check);
        if !rule_ids.iter().any(|r| r == &text) && !missing.iter().any(|m| m == &text) {
            missing.push(text);
        }
    }
    missing.sort();
    if !missing.is_empty() {
        *status = "missing_reader".to_string();
        notes.push(format!(
            "required_checks 不在器官规则表：{}",
            missing.join(", ")
        ));
        add_reason(incomplete_reasons, "required_auditor_missing_reader");
        return Ok(None);
    }
    Ok(Some(basis))
}

fn organ_fact_value(key: &str, value: &JsonValue) -> String {
    if key == "zip.external_attr" {
        if let Some(flag) = value.as_bool() {
            return if flag { "1".to_string() } else { "0".to_string() };
        }
        if let Some(number) = as_pyint(value) {
            return number.to_py_string();
        }
        let text = py_str(value);
        if let Some(parsed) = py_int_base16(&text) {
            return parsed;
        }
        return text;
    }
    py_str(value)
}

fn py_int_base16(text: &str) -> Option<String> {
    let trimmed = text.trim_matches(|c: char| c.is_whitespace() || c == '_');
    let mut s = trimmed;
    let mut negative = false;
    if let Some(rest) = s.strip_prefix('-') {
        negative = true;
        s = rest;
    } else if let Some(rest) = s.strip_prefix('+') {
        s = rest;
    }
    if let Some(rest) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        s = rest;
    }
    let digits: String = s.chars().filter(|c| *c != '_').collect();
    if digits.is_empty() || !digits.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let mut value: i128 = 0;
    for c in digits.chars() {
        let d = c.to_digit(16)? as i128;
        value = value.checked_mul(16)?.checked_add(d)?;
    }
    if negative {
        value = -value;
    }
    Some(value.to_string())
}

fn data_as_string(data: &[u8]) -> String {
    match std::str::from_utf8(data) {
        Ok(s) => s.to_string(),
        Err(_) => String::from_utf8_lossy(data).to_string(),
    }
}

fn organ_entries(
    entries: &[ReadingEntry],
    facts_source: Option<&Vec<(String, Vec<(String, JsonValue)>)>>,
) -> Vec<JsonValue> {
    let mut rows: Vec<JsonValue> = Vec::new();
    for entry in entries {
        let source: &[(String, JsonValue)] = match facts_source {
            None => &entry.facts,
            Some(table) => table
                .iter()
                .find(|(path, _)| path == &entry.path)
                .map(|(_, facts)| facts.as_slice())
                .unwrap_or(&[]),
        };
        let mut facts: Vec<(String, JsonValue)> = Vec::new();
        for key in ORGAN_FACT_KEYS {
            if let Some((_, value)) = source.iter().find(|(k, _)| k == key) {
                facts.push((
                    key.to_string(),
                    JsonValue::str(organ_fact_value(key, value)),
                ));
            }
        }
        rows.push(JsonValue::obj(vec![
            ("path", JsonValue::str(entry.path.clone())),
            ("kind", JsonValue::str(entry.kind.clone())),
            ("index", JsonValue::Int(entry.index as i64)),
            ("data", JsonValue::str(data_as_string(&entry.data))),
            ("facts", JsonValue::Object(facts)),
        ]));
    }
    rows
}

fn merge_records(records: Vec<Record>) -> Vec<Record> {
    let mut order: Vec<String> = Vec::new();
    let mut by_id: Vec<(String, Record)> = Vec::new();
    for record in records {
        if let Some(slot) = by_id.iter_mut().find(|(id, _)| id == &record.id) {
            let previous = &mut slot.1;
            let mut merged: Vec<String> = previous
                .evidence_get("merged_keys")
                .and_then(|v| v.as_array())
                .map(|items| {
                    items
                        .iter()
                        .map(py_str)
                        .filter(|s| !s.is_empty())
                        .collect::<Vec<String>>()
                })
                .unwrap_or_default();
            for candidate in [previous.evidence_get("key"), record.evidence_get("key")] {
                if let Some(value) = candidate {
                    let text = py_str(value);
                    if !text.is_empty() && !merged.iter().any(|m| m == &text) {
                        merged.push(text);
                    }
                }
            }
            merged.sort();
            previous.set_evidence(
                "merged_keys",
                JsonValue::Array(merged.into_iter().map(JsonValue::str).collect()),
            );
        } else {
            order.push(record.id.clone());
            by_id.push((record.id.clone(), record));
        }
    }
    let mut out: Vec<Record> = Vec::with_capacity(order.len());
    for id in order {
        if let Some(index) = by_id.iter().position(|(k, _)| k == &id) {
            out.push(by_id.remove(index).1);
        }
    }
    out
}

fn basis_ref_json(record: &Record) -> JsonValue {
    match &record.basis_ref {
        Some(fields) => JsonValue::Object(fields.clone()),
        None => JsonValue::Null,
    }
}

fn finding_from_record(
    record: &Record,
    fmt: &str,
    artifact_sha: &str,
    observed_paths: &[&str],
) -> JsonValue {
    let path = record.extra_text("path").to_string();
    let key_text = record
        .evidence_get("key")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string());
    let mut location: Vec<(String, JsonValue)> = Vec::new();
    let anchor: String;
    if !path.is_empty() && path != "<tree>" {
        location.push(("path".to_string(), JsonValue::str(path.clone())));
        if observed_paths.contains(&path.as_str()) {
            location.push((
                "entry_id".to_string(),
                JsonValue::str(format!("{}:{}!/{}", fmt, artifact_sha, path)),
            ));
        }
        location.push((
            "field".to_string(),
            JsonValue::str(key_text.clone().unwrap_or_else(|| "content".to_string())),
        ));
        anchor = path.clone();
    } else {
        location.push((
            "field".to_string(),
            JsonValue::str(key_text.clone().unwrap_or_else(|| "tree".to_string())),
        ));
        anchor = "<tree>".to_string();
    }
    let mut evidence: Vec<(String, JsonValue)> = record.evidence.clone();
    set_or_push(
        &mut evidence,
        "message",
        JsonValue::str(record.message.clone()),
    );
    set_or_push(&mut evidence, "basis_ref", basis_ref_json(record));
    JsonValue::obj(vec![
        (
            "finding_id",
            JsonValue::str(format!("{}:{}@{}", DRIFT_ORGAN, record.key, anchor)),
        ),
        ("organ", JsonValue::str(DRIFT_ORGAN)),
        ("rule_id", JsonValue::str(record.key.clone())),
        ("severity", JsonValue::str(record.verdict.clone())),
        ("blocking", JsonValue::Bool(record.verdict == "error")),
        ("location", JsonValue::Object(location)),
        ("evidence", JsonValue::Object(evidence)),
    ])
}

fn last_pointer_segment(pointer: &str) -> String {
    let segment = match pointer.rfind('/') {
        Some(index) => &pointer[index + 1..],
        None => pointer,
    };
    if segment.is_empty() {
        "content".to_string()
    } else {
        segment.to_string()
    }
}

fn config_finding(
    record: &Record,
    fmt: &str,
    artifact_sha: &str,
    observed_paths: &[&str],
) -> JsonValue {
    let raw_path = record.extra_text("path").to_string();
    let pointer = if !raw_path.is_empty() && raw_path != "<summary>" {
        raw_path
    } else {
        String::new()
    };
    let kind = record
        .evidence_get("kind")
        .map(py_str)
        .unwrap_or_default();
    let member: String;
    let anchor: String;
    let mut location: Vec<(String, JsonValue)> = Vec::new();
    if !pointer.is_empty() {
        member = if kind == "removed" {
            config_pair::OLD_MEMBER.to_string()
        } else {
            config_pair::NEW_MEMBER.to_string()
        };
        anchor = format!("{}#{}", member, pointer);
        location.push(("path".to_string(), JsonValue::str(anchor.clone())));
        location.push((
            "field".to_string(),
            JsonValue::str(last_pointer_segment(&pointer)),
        ));
    } else {
        member = config_pair::NEW_MEMBER.to_string();
        anchor = "<summary>".to_string();
        location.push((
            "path".to_string(),
            JsonValue::str(config_pair::NEW_MEMBER),
        ));
        location.push(("field".to_string(), JsonValue::str("summary")));
    }
    if observed_paths.contains(&member.as_str()) {
        location.push((
            "entry_id".to_string(),
            JsonValue::str(format!("{}:{}!/{}", fmt, artifact_sha, member)),
        ));
    }
    let mut evidence: Vec<(String, JsonValue)> = record.evidence.clone();
    set_or_push(
        &mut evidence,
        "message",
        JsonValue::str(record.message.clone()),
    );
    set_or_push(&mut evidence, "basis_ref", basis_ref_json(record));
    set_or_push(
        &mut evidence,
        "pair",
        JsonValue::obj(vec![
            ("old", JsonValue::str(config_pair::OLD_MEMBER)),
            ("new", JsonValue::str(config_pair::NEW_MEMBER)),
        ]),
    );
    JsonValue::obj(vec![
        (
            "finding_id",
            JsonValue::str(format!("{}:{}@{}", CONFIG_ORGAN, record.key, anchor)),
        ),
        ("organ", JsonValue::str(CONFIG_ORGAN)),
        ("rule_id", JsonValue::str(record.key.clone())),
        ("severity", JsonValue::str(record.verdict.clone())),
        ("blocking", JsonValue::Bool(record.verdict == "error")),
        ("location", JsonValue::Object(location)),
        ("evidence", JsonValue::Object(evidence)),
    ])
}

fn evaluate_auditor(required: &JsonValue, ctx: &mut Ctx) -> Result<JsonValue, OrganError> {
    let organ = g(required, "organ").as_str().unwrap_or("").to_string();
    let version = g(required, "version").as_str().unwrap_or("").to_string();
    let mut notes: Vec<String> = Vec::new();
    if !ctx.reader_ready {
        notes.push("读取器不可用（本批只支持 wheel/zip）".to_string());
        add_reason(ctx.incomplete_reasons, "required_auditor_missing_reader");
        return Ok(block_json(&organ, &version, "missing_reader", 0, &notes));
    }
    if !ctx.entries_ready {
        notes.push("覆盖不完整或必需条目未检，必需器官未执行".to_string());
        add_reason(ctx.incomplete_reasons, "required_auditor_unchecked");
        return Ok(block_json(&organ, &version, "not_checked", 0, &notes));
    }
    if organ == DRIFT_ORGAN {
        return evaluate_artifact_drift(required, ctx, &organ, &version);
    }
    if organ == CONFIG_ORGAN {
        return evaluate_config_drift(required, ctx, &organ, &version);
    }
    notes.push(format!(
        "本批未实现 {} 的真实工件适配器（R2.1c 只接通 {}/{}；其余核心适配属 R2.1d+）",
        organ, DRIFT_ORGAN, CONFIG_ORGAN
    ));
    add_reason(ctx.incomplete_reasons, "required_auditor_missing_reader");
    Ok(block_json(&organ, &version, "missing_reader", 0, &notes))
}

fn evaluate_artifact_drift(
    required: &JsonValue,
    ctx: &mut Ctx,
    organ: &str,
    version: &str,
) -> Result<JsonValue, OrganError> {
    let mut status = "not_checked".to_string();
    let mut notes: Vec<String> = Vec::new();
    let basis = match prepare_organ(
        required,
        DRIFT_ORGAN,
        DRIFT_ADAPTER_ID,
        &mut status,
        &mut notes,
        ctx.incomplete_reasons,
    )? {
        Some(basis) => basis,
        None => return Ok(block_json(organ, version, &status, 0, &notes)),
    };
    let observed = match ctx.observed {
        Some(r) => r,
        None => {
            return Err(organ_core::exit::OrganError::contract_error(
                "内部状态：observed 缺失",
            ))
        }
    };
    let baseline_mode = ctx.baseline_reading.is_some();
    let manifest_facts: Vec<(String, Vec<(String, JsonValue)>)> = if baseline_mode {
        Vec::new()
    } else {
        g(ctx.manifest, "entries")
            .as_array()
            .unwrap_or(&[])
            .iter()
            .map(|entry| {
                (
                    g(entry, "path").as_str().unwrap_or("").to_string(),
                    g(entry, "facts").as_object().unwrap_or(&[]).to_vec(),
                )
            })
            .collect()
    };
    let left_entries = if baseline_mode {
        match ctx.baseline_reading {
            Some(b) => organ_entries(&b.entries, None),
            None => Vec::new(),
        }
    } else {
        organ_entries(&observed.entries, Some(&manifest_facts))
    };
    let right_entries = organ_entries(&observed.entries, None);
    let budget = g(g(ctx.profile, "allowances"), "budget")
        .as_array()
        .unwrap_or(&[])
        .to_vec();
    let subject = JsonValue::obj(vec![
        (
            "left",
            JsonValue::obj(vec![("entries", JsonValue::Array(left_entries))]),
        ),
        (
            "right",
            JsonValue::obj(vec![("entries", JsonValue::Array(right_entries))]),
        ),
        ("params", JsonValue::obj(vec![("budget", JsonValue::Array(budget))])),
    ]);
    let run = (|| -> Result<Report, OrganError> {
        let records = artifact_drift::evaluate(&subject, &basis)?;
        let merged = merge_records(records);
        Report::byteproof("byteproof", DRIFT_ORGAN, PACK_VERSION, ctx.artifact_name, merged)
    })();
    let report = match run {
        Ok(report) => report,
        Err(err) => {
            if is_caught_organ_error(&err) {
                notes.push(format!("器官执行失败：{}: {}", err.name, err.message));
                add_reason(ctx.blocking_reasons, "required_auditor_failed");
                return Ok(block_json(organ, version, "failed", 0, &notes));
            }
            return Err(err);
        }
    };
    let observed_paths: Vec<&str> = observed.entries.iter().map(|e| e.path.as_str()).collect();
    let fmt = g(g(ctx.profile, "scope"), "artifact_format")
        .as_str()
        .unwrap_or("")
        .to_string();
    for record in &report.records {
        ctx.findings
            .push(finding_from_record(record, &fmt, ctx.artifact_sha, &observed_paths));
        if record.verdict == "error" {
            add_reason(ctx.blocking_reasons, "error_finding");
        }
    }
    let count = report.records.len();
    if baseline_mode {
        notes.push("比较基准=--baseline 工件（两份真实工件之间的差异归因）".to_string());
    } else {
        notes.push("无 --baseline：比较基准=manifest 声明的事实 + 已核验条目字节".to_string());
    }
    status = "checked".to_string();
    Ok(block_json(organ, version, &status, count, &notes))
}

fn evaluate_config_drift(
    required: &JsonValue,
    ctx: &mut Ctx,
    organ: &str,
    version: &str,
) -> Result<JsonValue, OrganError> {
    let mut status = "not_checked".to_string();
    let mut notes: Vec<String> = Vec::new();
    let basis = match prepare_organ(
        required,
        CONFIG_ORGAN,
        config_pair::ADAPTER_ID,
        &mut status,
        &mut notes,
        ctx.incomplete_reasons,
    )? {
        Some(basis) => basis,
        None => return Ok(block_json(organ, version, &status, 0, &notes)),
    };
    let observed = match ctx.observed {
        Some(r) => r,
        None => {
            return Err(organ_core::exit::OrganError::contract_error(
                "内部状态：observed 缺失",
            ))
        }
    };
    let subject = match config_pair::build_subject(ctx.artifact_path, observed) {
        Ok(subject) => subject,
        Err(PairError::MemberMissing(member)) => {
            notes.push(format!(
                "适配器缺配置对成员：{} 不在工件中（或不是普通文件）",
                member
            ));
            add_reason(ctx.incomplete_reasons, "required_auditor_missing_reader");
            return Ok(block_json(organ, version, "missing_reader", 0, &notes));
        }
        Err(PairError::Organ(err)) => return Err(err),
    };
    let run = (|| -> Result<Report, OrganError> {
        let records = config_drift::evaluate(&subject, &basis)?;
        Report::byteproof("byteproof", CONFIG_ORGAN, PACK_VERSION, ctx.artifact_name, records)
    })();
    let report = match run {
        Ok(report) => report,
        Err(err) => {
            if is_caught_organ_error(&err) {
                notes.push(format!("器官执行失败：{}: {}", err.name, err.message));
                add_reason(ctx.blocking_reasons, "required_auditor_failed");
                return Ok(block_json(organ, version, "failed", 0, &notes));
            }
            return Err(err);
        }
    };
    let observed_paths: Vec<&str> = observed.entries.iter().map(|e| e.path.as_str()).collect();
    let fmt = observed.format.clone();
    for record in &report.records {
        ctx.findings
            .push(config_finding(record, &fmt, ctx.artifact_sha, &observed_paths));
        if record.verdict == "error" {
            add_reason(ctx.blocking_reasons, "error_finding");
        }
    }
    let count = report.records.len();
    notes.push(
        "单包配置对：config/old.json vs config/new.json（真实 zip 条目 + JSON Pointer 叶子 diff；params 默认 {}）"
            .to_string(),
    );
    if ctx.baseline_reading.is_some() {
        notes.push("config-drift 是单包内配置对：--baseline 不参与本器官判定".to_string());
    }
    status = "checked".to_string();
    Ok(block_json(organ, version, &status, count, &notes))
}

fn coverage_entry(
    path: &str,
    expected: &str,
    observed: Option<&str>,
    status: &str,
) -> JsonValue {
    JsonValue::obj(vec![
        ("path", JsonValue::str(path)),
        ("expected_sha256", JsonValue::str(expected)),
        (
            "observed_sha256",
            match observed {
                Some(v) => JsonValue::str(v),
                None => JsonValue::Null,
            },
        ),
        ("status", JsonValue::str(status)),
    ])
}

fn acceptance_finding(
    rule_id: &str,
    path: &str,
    entry_id_value: Option<&str>,
    field: &str,
    evidence: Vec<(&str, JsonValue)>,
) -> JsonValue {
    let mut location: Vec<(String, JsonValue)> = vec![
        ("path".to_string(), JsonValue::str(path)),
        ("field".to_string(), JsonValue::str(field)),
    ];
    if let Some(entry_id) = entry_id_value {
        if !entry_id.is_empty() {
            location.push(("entry_id".to_string(), JsonValue::str(entry_id)));
        }
    }
    JsonValue::obj(vec![
        (
            "finding_id",
            JsonValue::str(format!("{}:{}@{}", ACCEPTANCE_ORGAN, rule_id, path)),
        ),
        ("organ", JsonValue::str(ACCEPTANCE_ORGAN)),
        ("rule_id", JsonValue::str(rule_id)),
        ("severity", JsonValue::str("error")),
        ("blocking", JsonValue::Bool(true)),
        ("location", JsonValue::Object(location)),
        (
            "evidence",
            JsonValue::Object(
                evidence
                    .into_iter()
                    .map(|(k, v)| (k.to_string(), v))
                    .collect(),
            ),
        ),
    ])
}

fn summary_text(
    status: &str,
    entry_total: usize,
    entry_checked: usize,
    auditor_total: usize,
    auditor_checked: usize,
    counts: &[usize; 3],
    blocking_reasons: &[String],
    incomplete_reasons: &[String],
) -> String {
    let head = format!(
        "必需条目 {}/{}、必需器官 {}/{}",
        entry_checked, entry_total, auditor_checked, auditor_total
    );
    let tail = format!(
        "findings error={} warn={} info={}",
        counts[0], counts[1], counts[2]
    );
    if status == "accepted" {
        return format!("accepted：{}，{}", head, tail);
    }
    if status == "rejected" {
        return format!(
            "rejected：{}；阻断原因 {}；{}",
            head,
            blocking_reasons.join(","),
            tail
        );
    }
    format!(
        "incomplete：{}；未检原因 {}",
        head,
        incomplete_reasons.join(",")
    )
}

#[allow(clippy::too_many_arguments)]
pub fn accept_core(
    artifact: &str,
    manifest: &JsonValue,
    manifest_sha256: &str,
    profile: &JsonValue,
    profile_sha256: &str,
    baseline: Option<&str>,
    party: &str,
    reading: Option<&Reading>,
) -> Result<(JsonValue, String), OrganError> {
    if !SIDES.contains(&party) {
        return Err(input(format!(
            "--party 只允许 sender/receiver：{}",
            py_repr_str(party)
        )));
    }
    let manifest_delivery = g(manifest, "delivery_id").as_str().unwrap_or("").to_string();
    let profile_delivery = g(profile, "delivery_id").as_str().unwrap_or("").to_string();
    if manifest_delivery != profile_delivery {
        return Err(breach(format!(
            "manifest.delivery_id 与 profile.delivery_id 不一致：{} != {}",
            manifest_delivery, profile_delivery
        )));
    }
    let fmt = g(g(profile, "scope"), "artifact_format")
        .as_str()
        .unwrap_or("")
        .to_string();
    let manifest_fmt = g(g(manifest, "artifact"), "format")
        .as_str()
        .unwrap_or("")
        .to_string();
    if manifest_fmt != fmt {
        return Err(breach(format!(
            "manifest 与 profile 的 artifact_format 不一致：{} != {}",
            manifest_fmt, fmt
        )));
    }

    let source = Path::new(artifact);
    if !source.is_file() {
        return Err(input(format!("工件不存在或不是文件：{}", artifact)));
    }
    let (observed_sha, observed_size) = match reading {
        None => (
            reader::file_sha256(artifact)?,
            std::fs::metadata(source).map(|m| m.len()).unwrap_or(0),
        ),
        Some(r) => (r.sha256.clone(), r.size_bytes),
    };
    let manifest_sha = g(g(manifest, "artifact"), "sha256")
        .as_str()
        .unwrap_or("")
        .to_string();
    if observed_sha != manifest_sha {
        return Err(breach(format!(
            "工件整件 sha256 与 manifest 不一致（identity 违约）：{} != {}",
            observed_sha, manifest_sha
        )));
    }
    let manifest_size_text = match as_pyint(g(g(manifest, "artifact"), "size_bytes")) {
        Some(v) => v.to_py_string(),
        None => py_str(g(g(manifest, "artifact"), "size_bytes")),
    };
    if observed_size as i64 != g(g(manifest, "artifact"), "size_bytes").as_i64().unwrap_or(-1) {
        return Err(breach(format!(
            "工件整件字节数与 manifest 不一致：{} != {}",
            observed_size, manifest_size_text
        )));
    }

    let mut incomplete_reasons: Vec<String> = Vec::new();
    let mut blocking_reasons: Vec<String> = Vec::new();
    let manifest_cov_status = g(g(manifest, "coverage"), "status")
        .as_str()
        .unwrap_or("")
        .to_string();
    if manifest_cov_status != "complete" {
        add_reason(&mut incomplete_reasons, "manifest_incomplete");
    }

    let reader_ready = SUPPORTED_FORMATS.contains(&fmt.as_str());
    let profile_limits = Limits::from_json(g(profile, "budget"));
    let mut observed_owned: Option<Reading> = None;
    let mut baseline_reading: Option<Reading> = None;
    if reader_ready {
        let observed = match reading {
            Some(r) => r.clone(),
            None => reader::read_entries(artifact, Some(&profile_limits))?,
        };
        if observed.format != fmt {
            return Err(breach(format!(
                "工件容器格式与 profile 不一致：文件名判定 {}，profile={}",
                observed.format, fmt
            )));
        }
        for region in observed.unread_regions.iter().chain(observed.unsupported.iter()) {
            let kind = g(region, "kind").as_str().unwrap_or("");
            let reason = if BUDGET_REGIONS.contains(&kind) {
                "budget_exceeded"
            } else {
                "unsupported_region"
            };
            add_reason(&mut incomplete_reasons, reason);
        }
        if let Some(baseline_path) = baseline {
            let base = reader::read_entries(baseline_path, Some(&profile_limits))?;
            if base.format != fmt {
                return Err(input(format!(
                    "--baseline 容器格式与 profile 不一致：{} != {}",
                    base.format, fmt
                )));
            }
            if !base.unread_regions.is_empty() || !base.unsupported.is_empty() {
                add_reason(&mut incomplete_reasons, "unsupported_region");
            }
            baseline_reading = Some(base);
        }
        observed_owned = Some(observed);
    } else {
        add_reason(&mut incomplete_reasons, "reader_missing");
    }

    let observed = observed_owned;
    let manifest_by_path: Vec<(String, &JsonValue)> = g(manifest, "entries")
        .as_array()
        .unwrap_or(&[])
        .iter()
        .map(|entry| {
            (
                g(entry, "path").as_str().unwrap_or("").to_string(),
                entry,
            )
        })
        .collect();
    let observed_by_path: Vec<(String, &ReadingEntry)> = match &observed {
        Some(obs) => obs
            .entries
            .iter()
            .map(|entry| (entry.path.clone(), entry))
            .collect(),
        None => Vec::new(),
    };
    let observed_complete = observed
        .as_ref()
        .map(|obs| obs.coverage_status == "complete")
        .unwrap_or(false);
    if observed_complete {
        let mut left: Vec<&str> = manifest_by_path.iter().map(|(p, _)| p.as_str()).collect();
        let mut right: Vec<&str> = observed_by_path.iter().map(|(p, _)| p.as_str()).collect();
        left.sort_unstable();
        right.sort_unstable();
        if left != right {
            return Err(breach(
                "manifest 条目集合与重读不一致（manifest 不是本工件的读取结果）",
            ));
        }
        for (path, entry) in observed_by_path.iter() {
            let claimed = match manifest_by_path.iter().find(|(p, _)| p == path) {
                Some((_, claimed)) => *claimed,
                None => continue,
            };
            let claimed_sha = g(claimed, "sha256").as_str().unwrap_or("");
            if claimed_sha != entry.sha256 {
                return Err(breach(format!(
                    "manifest 条目 {} 的 sha256 与重读不一致（不得信任 manifest 数字）",
                    path
                )));
            }
            let claimed_size = as_pyint(g(claimed, "size_bytes"))
                .and_then(|v| v.to_i64())
                .unwrap_or(-1);
            if claimed_size != entry.size_bytes as i64 {
                return Err(breach(format!(
                    "manifest 条目 {} 的 size_bytes 与重读不一致",
                    path
                )));
            }
        }
    }
    let baseline_ok = match (&baseline_reading, baseline) {
        (_, None) => true,
        (Some(base), Some(_)) => base.unread_regions.is_empty() && base.unsupported.is_empty(),
        (None, Some(_)) => false,
    };
    let entries_ready = reader_ready
        && manifest_cov_status == "complete"
        && observed_complete
        && baseline_ok;

    let make_entry_id = |path: &str| -> String {
        format!("{}:{}!/{}", fmt, observed_sha, path)
    };

    let mut findings: Vec<JsonValue> = Vec::new();
    let mut coverage_entries: Vec<JsonValue> = Vec::new();
    for required in g(g(profile, "scope"), "required_entries")
        .as_array()
        .unwrap_or(&[])
    {
        let path = g(required, "path").as_str().unwrap_or("").to_string();
        let expected = g(required, "sha256").as_str().unwrap_or("").to_string();
        if !entries_ready {
            coverage_entries.push(coverage_entry(&path, &expected, None, "not_checked"));
            add_reason(&mut incomplete_reasons, "required_entry_unchecked");
            continue;
        }
        let entry = observed
            .as_ref()
            .and_then(|obs| obs.entries.iter().find(|e| e.path == path));
        match entry {
            None => {
                coverage_entries.push(coverage_entry(&path, &expected, None, "missing"));
                add_reason(&mut blocking_reasons, "required_entry_missing");
                findings.push(acceptance_finding(
                    "required-entry-missing",
                    &path,
                    None,
                    "path",
                    vec![
                        ("expected_sha256", JsonValue::str(expected)),
                        (
                            "reason",
                            JsonValue::str("必需条目在工件中不存在"),
                        ),
                    ],
                ));
            }
            Some(entry) if entry.sha256 != expected => {
                coverage_entries.push(coverage_entry(
                    &path,
                    &expected,
                    Some(&entry.sha256),
                    "hash_mismatch",
                ));
                add_reason(&mut blocking_reasons, "required_entry_hash_mismatch");
                let entry_id = make_entry_id(&path);
                findings.push(acceptance_finding(
                    "required-entry-hash-mismatch",
                    &path,
                    Some(&entry_id),
                    "sha256",
                    vec![
                        ("expected_sha256", JsonValue::str(expected)),
                        (
                            "observed_sha256",
                            JsonValue::str(entry.sha256.clone()),
                        ),
                    ],
                ));
            }
            Some(_) => {
                coverage_entries.push(coverage_entry(
                    &path,
                    &expected,
                    Some(&expected),
                    "checked",
                ));
            }
        }
    }

    let artifact_name = reader::base_name(artifact);
    let mut auditors: Vec<JsonValue> = Vec::new();
    {
        let mut ctx = Ctx {
            entries_ready,
            reader_ready,
            manifest,
            observed: observed.as_ref(),
            baseline_reading: baseline_reading.as_ref(),
            profile,
            artifact_path: artifact,
            artifact_name: &artifact_name,
            artifact_sha: &observed_sha,
            findings: &mut findings,
            blocking_reasons: &mut blocking_reasons,
            incomplete_reasons: &mut incomplete_reasons,
        };
        for required in g(g(profile, "scope"), "required_auditors")
            .as_array()
            .unwrap_or(&[])
        {
            auditors.push(evaluate_auditor(required, &mut ctx)?);
        }
    }
    for optional in g(g(profile, "scope"), "optional_auditors")
        .as_array()
        .unwrap_or(&[])
    {
        auditors.push(JsonValue::obj(vec![
            (
                "organ",
                JsonValue::str(g(optional, "organ").as_str().unwrap_or("")),
            ),
            (
                "version",
                JsonValue::str(g(optional, "version").as_str().unwrap_or("")),
            ),
            ("required", JsonValue::Bool(false)),
            ("status", JsonValue::str("not_required")),
            ("records", JsonValue::Int(0)),
            (
                "notes",
                JsonValue::Array(vec![JsonValue::str(
                    "optional_auditors 未在本批调用，不进入验收分母",
                )]),
            ),
        ]));
    }

    findings.sort_by(|a, b| {
        g(a, "finding_id")
            .as_str()
            .unwrap_or("")
            .cmp(g(b, "finding_id").as_str().unwrap_or(""))
    });
    let mut counts = [0usize; 3];
    let mut blocking_count = 0usize;
    for finding in &findings {
        match g(finding, "severity").as_str().unwrap_or("") {
            "error" => counts[0] += 1,
            "warn" => counts[1] += 1,
            _ => counts[2] += 1,
        }
        if g(finding, "blocking").as_bool() == Some(true) {
            blocking_count += 1;
        }
    }

    let checked_entries = coverage_entries
        .iter()
        .filter(|item| g(item, "status").as_str() == Some("checked"))
        .count();
    let required_auditor_rows = auditors
        .iter()
        .filter(|item| g(item, "required").as_bool() == Some(true))
        .count();
    let checked_auditors = auditors
        .iter()
        .filter(|item| {
            g(item, "required").as_bool() == Some(true)
                && g(item, "status").as_str() == Some("checked")
        })
        .count();
    let entry_total = coverage_entries.len();
    let coverage_status = if manifest_cov_status == "complete"
        && checked_entries == entry_total
        && checked_auditors == required_auditor_rows
    {
        "complete"
    } else {
        "incomplete"
    };
    let coverage = JsonValue::obj(vec![
        (
            "manifest_status",
            JsonValue::str(manifest_cov_status.clone()),
        ),
        ("required_entries", JsonValue::Array(coverage_entries)),
        ("auditors", JsonValue::Array(auditors)),
        (
            "summary",
            JsonValue::obj(vec![
                (
                    "required_entry_total",
                    JsonValue::Int(entry_total as i64),
                ),
                (
                    "required_entry_checked",
                    JsonValue::Int(checked_entries as i64),
                ),
                (
                    "required_auditor_total",
                    JsonValue::Int(required_auditor_rows as i64),
                ),
                (
                    "required_auditor_checked",
                    JsonValue::Int(checked_auditors as i64),
                ),
                ("status", JsonValue::str(coverage_status)),
            ]),
        ),
    ]);

    let status = if !incomplete_reasons.is_empty() {
        "incomplete"
    } else if !blocking_reasons.is_empty() {
        "rejected"
    } else {
        "accepted"
    };

    let identity = JsonValue::obj(vec![
        (
            "artifact",
            JsonValue::obj(vec![
                ("filename", JsonValue::str(artifact_name.clone())),
                ("format", JsonValue::str(fmt.clone())),
                ("size_bytes", JsonValue::Int(observed_size as i64)),
                ("sha256", JsonValue::str(observed_sha.clone())),
            ]),
        ),
        (
            "profile",
            JsonValue::obj(vec![
                ("delivery_id", JsonValue::str(profile_delivery.clone())),
                ("sha256", JsonValue::str(profile_sha256.to_string())),
            ]),
        ),
        (
            "manifest",
            JsonValue::obj(vec![
                ("delivery_id", JsonValue::str(manifest_delivery.clone())),
                ("sha256", JsonValue::str(manifest_sha256.to_string())),
                ("status", JsonValue::str(manifest_cov_status.clone())),
            ]),
        ),
    ]);
    let tool = format!("byteproof {}", PRODUCT_VERSION);
    let parties = JsonValue::obj(vec![
        (
            "sender",
            JsonValue::obj(vec![
                ("party_id", JsonValue::str("sender")),
                ("tool", JsonValue::str(tool.clone())),
            ]),
        ),
        (
            "receiver",
            JsonValue::obj(vec![
                ("party_id", JsonValue::str("receiver")),
                ("tool", JsonValue::str(tool.clone())),
            ]),
        ),
    ]);
    let findings_json = JsonValue::Array(findings);
    let mut blocking_sorted = blocking_reasons.clone();
    blocking_sorted.sort();
    let mut incomplete_sorted = incomplete_reasons.clone();
    incomplete_sorted.sort();
    let summary = summary_text(
        status,
        entry_total,
        checked_entries,
        required_auditor_rows,
        checked_auditors,
        &counts,
        &blocking_reasons,
        &incomplete_reasons,
    );
    let result_json = JsonValue::obj(vec![
        ("error_count", JsonValue::Int(counts[0] as i64)),
        ("warn_count", JsonValue::Int(counts[1] as i64)),
        ("info_count", JsonValue::Int(counts[2] as i64)),
        ("blocking_count", JsonValue::Int(blocking_count as i64)),
        (
            "blocking_reasons",
            JsonValue::Array(
                blocking_sorted
                    .into_iter()
                    .map(JsonValue::str)
                    .collect(),
            ),
        ),
        (
            "incomplete_reasons",
            JsonValue::Array(
                incomplete_sorted
                    .into_iter()
                    .map(JsonValue::str)
                    .collect(),
            ),
        ),
        ("summary", JsonValue::str(summary)),
    ]);
    let digest = contract::digest_of(&identity, &coverage, &findings_json, &result_json);
    let exit_code = if status == "accepted" { 0 } else { 1 };
    let counterpart_side = if party == "sender" { "receiver" } else { "sender" };
    let receipt = JsonValue::obj(vec![
        ("schema", JsonValue::str(contract::RECEIPT_SCHEMA)),
        ("delivery_id", JsonValue::str(profile_delivery.clone())),
        ("status", JsonValue::str(status)),
        ("identity", identity),
        ("parties", parties),
        (
            "party",
            JsonValue::obj(vec![
                ("side", JsonValue::str(party)),
                ("party_id", JsonValue::str(party)),
                ("tool", JsonValue::str(tool)),
            ]),
        ),
        ("coverage", coverage),
        ("findings", findings_json),
        ("result", result_json),
        (
            "comparison",
            JsonValue::obj(vec![
                (
                    "counterpart",
                    JsonValue::obj(vec![
                        ("side", JsonValue::str(counterpart_side)),
                        ("receipt_digest", JsonValue::str(digest.clone())),
                        ("status", JsonValue::str(status)),
                    ]),
                ),
                ("agreement", JsonValue::str("not_compared")),
                ("first_divergence", JsonValue::Null),
            ]),
        ),
        ("exit_code", JsonValue::Int(exit_code)),
        ("receipt_digest", JsonValue::str(digest.clone())),
    ]);
    contract::validate_receipt(&receipt, true)?;
    Ok((receipt, digest))
}
