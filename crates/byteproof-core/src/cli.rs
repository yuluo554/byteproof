//! The single byteproof command surface: `byteproof list|check|pack|receipt`.
//!
//! Mirrors the legacy `byteproof/cli.py`:
//!
//! * `list [--json]`
//! * `check <slug> --input <file|-> [--basis <file>] [--json]`
//! * `pack inspect --artifact .. --delivery-id .. --out .. [--source-label ..] [--build-command ..] [--json]`
//! * `pack accept --artifact .. --manifest .. --profile .. --out .. [--baseline ..] [--party sender|receiver] [--json]`
//! * `receipt verify --artifact .. --manifest .. --profile .. --receipt .. --out .. [--party-id ..] [--json]`
//!
//! Exit codes: 0 ok / 1 blocked (or R2 rejected/incomplete/mismatch) / 2 input
//! invalid / 3 contract breach.

use crate::data::shipped_basis;
use crate::records::{ERROR, INFO, WARN};
use crate::registry::registry;
use crate::{PRODUCT, PRODUCT_VERSION};
use organ_core::basis::Basis;
use organ_core::cli::ParsedArgs;
use organ_core::exit::{OrganError, EXIT_CONTRACT, EXIT_INPUT, EXIT_OK};
use organ_core::io;
use organ_core::json::{self, py_repr_str, py_str, JsonValue};
use organ_core::ledger::{Record, Report};
use std::io::Write;

fn write_err(e: std::io::Error) -> OrganError {
    OrganError::os_error(e.to_string())
}

/// CLI entry: runs the command into a buffer and writes it to `out` with the
/// same newline translation Python's text-mode stdout does on Windows
/// (`\n` -> `\r\n`), so stdout bytes match the legacy CLI.
pub fn run(argv: &[String], out: &mut dyn Write) -> Result<i32, OrganError> {
    let mut buf: Vec<u8> = Vec::with_capacity(4096);
    let code = run_inner(argv, &mut buf)?;
    out.write_all(&organ_core::cli::crlf_translate(&buf))
        .map_err(write_err)?;
    Ok(code)
}

const USAGE: &str = "usage: byteproof [-h] [--version] {list,check,pack,receipt} ...\n\
\n\
字节层缺陷取证引擎：给定工件与规则包，输出可复算的缺陷账本\n";

fn run_inner(argv: &[String], out: &mut dyn Write) -> Result<i32, OrganError> {
    if argv.is_empty() {
        out.write_all(USAGE.as_bytes()).map_err(write_err)?;
        return Ok(EXIT_OK);
    }
    match argv[0].as_str() {
        "-h" | "--help" => {
            out.write_all(USAGE.as_bytes()).map_err(write_err)?;
            Ok(EXIT_OK)
        }
        "--version" => {
            writeln!(out, "{} {}", PRODUCT, PRODUCT_VERSION).map_err(write_err)?;
            Ok(EXIT_OK)
        }
        "list" => cmd_list(&argv[1..], out),
        "check" => cmd_check(&argv[1..], out),
        "pack" => cmd_pack(&argv[1..], out),
        "receipt" => cmd_receipt(&argv[1..], out),
        other => Err(OrganError::input(
            "ArgumentError",
            format!(
                "argument command: invalid choice: {} (choose from 'list', 'check', 'pack', 'receipt')",
                py_repr_str(other)
            ),
        )),
    }
}

fn no_positional(parsed: &ParsedArgs) -> Result<(), OrganError> {
    if !parsed.positional.is_empty() {
        return Err(OrganError::input(
            "ArgumentError",
            format!("unrecognized arguments: {}", parsed.positional.join(" ")),
        ));
    }
    Ok(())
}

fn cmd_list(args: &[String], out: &mut dyn Write) -> Result<i32, OrganError> {
    let parsed = ParsedArgs::parse(args, &[], &["--json"])?;
    no_positional(&parsed)?;
    if parsed.flag("--json") {
        out.write_all(registry().list_json().to_python_line().as_bytes())
            .map_err(write_err)?;
    } else {
        for line in registry().list_lines() {
            writeln!(out, "{}", line).map_err(write_err)?;
        }
    }
    Ok(EXIT_OK)
}

/// Rule-pack resolution priority (legacy `io/inputs.py`): `--basis` >
/// shipped `data/<slug>.basis.json` > empty rule pack.
fn default_basis(slug: &str) -> Result<Basis, OrganError> {
    match shipped_basis(slug) {
        Some(text) => {
            let value = json::parse(text).map_err(|e| OrganError::json_error(&e))?;
            Basis::from_rules_json(&value)
        }
        None => Ok(Basis::empty()),
    }
}

fn cmd_check(args: &[String], out: &mut dyn Write) -> Result<i32, OrganError> {
    let parsed = ParsedArgs::parse(args, &["--input", "--basis"], &["--json"])?;
    let slug = parsed.positional(0).ok_or_else(|| {
        OrganError::input(
            "ArgumentError",
            "the following arguments are required: slug",
        )
    })?;
    let input = parsed.required("--input")?;
    let pack = registry().get(slug)?;
    let subject = io::read_json_object(input)?;
    let missing: Vec<&str> = pack
        .input_fields
        .iter()
        .filter(|name| !subject.contains_key(name))
        .map(|name| name.as_str())
        .collect();
    if !missing.is_empty() {
        return Err(OrganError::value_error(format!(
            "输入缺少必填字段：{}",
            missing.join(", ")
        )));
    }
    let basis = match parsed.value("--basis") {
        Some(path) if !path.is_empty() => io::load_rule_basis(path)?,
        _ => default_basis(&pack.slug)?,
    };
    let records = (pack.evaluate)(&subject, &basis)?;
    let report = Report::byteproof(
        PRODUCT,
        &pack.slug,
        &pack.version,
        &io::subject_label(input),
        records,
    )?;
    if parsed.flag("--json") {
        out.write_all(report.json_text().as_bytes())
            .map_err(write_err)?;
    } else {
        let where_of = |r: &Record| -> String {
            let path = match r
                .extra
                .iter()
                .find(|(k, _)| k == "path")
                .and_then(|(_, v)| v.as_str())
            {
                Some(p) if !p.is_empty() => p.to_string(),
                _ => "无位置".to_string(),
            };
            if r.basis_ref.is_some() {
                format!(
                    "{} ({}@{})",
                    path,
                    r.basis_field_text(0),
                    r.basis_field_text(1)
                )
            } else {
                format!("{} (-@-)", path)
            }
        };
        let summary = format!(
            "合计 {} 条，阻断 {} 条（error={} warn={} info={}）",
            report.total(),
            report.blocking().len(),
            report.count(ERROR),
            report.count(WARN),
            report.count(INFO)
        );
        for line in report.lines(&where_of, &summary) {
            writeln!(out, "{}", line).map_err(write_err)?;
        }
    }
    Ok(report.exit_code())
}

// --------------------------------------------------------------------- R2 CLI

fn usage_stderr(text: &str) -> i32 {
    eprint!(
        "{}",
        organ_core::cli::crlf_translate_str(&format!("{}\n", text))
    );
    EXIT_INPUT
}

fn jget<'a>(v: &'a JsonValue, path: &[&str]) -> Option<&'a JsonValue> {
    let mut cur = v;
    for key in path {
        cur = cur.get(key)?;
    }
    Some(cur)
}

fn jtext(v: &JsonValue, path: &[&str]) -> String {
    jget(v, path).map(py_str).unwrap_or_default()
}

fn jint(v: &JsonValue, path: &[&str]) -> i64 {
    jget(v, path).and_then(|x| x.as_i64()).unwrap_or(0)
}

fn jbool(v: &JsonValue, path: &[&str]) -> bool {
    jget(v, path).and_then(|x| x.as_bool()).unwrap_or(false)
}

fn jlen(v: &JsonValue, path: &[&str]) -> usize {
    jget(v, path)
        .and_then(|x| x.as_array())
        .map(|a| a.len())
        .unwrap_or(0)
}

fn jjoin(v: &JsonValue, path: &[&str], sep: &str) -> String {
    match jget(v, path).and_then(|x| x.as_array()) {
        Some(items) => items.iter().map(py_str).collect::<Vec<_>>().join(sep),
        None => String::new(),
    }
}

fn lb(b: bool) -> &'static str {
    if b {
        "true"
    } else {
        "false"
    }
}

fn cmd_pack(args: &[String], out: &mut dyn Write) -> Result<i32, OrganError> {
    match args.first().map(|s| s.as_str()) {
        Some("inspect") => cmd_pack_inspect(&args[1..], out),
        Some("accept") => cmd_pack_accept(&args[1..], out),
        _ => Ok(usage_stderr("用法：byteproof pack {inspect,accept} ...")),
    }
}

fn cmd_receipt(args: &[String], out: &mut dyn Write) -> Result<i32, OrganError> {
    match args.first().map(|s| s.as_str()) {
        Some("verify") => cmd_receipt_verify(&args[1..], out),
        _ => Ok(usage_stderr("用法：byteproof receipt {verify} ...")),
    }
}

fn cmd_pack_inspect(args: &[String], out: &mut dyn Write) -> Result<i32, OrganError> {
    let parsed = ParsedArgs::parse(
        args,
        &[
            "--artifact",
            "--delivery-id",
            "--out",
            "--source-label",
            "--build-command",
        ],
        &["--json"],
    )?;
    no_positional(&parsed)?;
    let artifact = parsed.required("--artifact")?;
    let delivery_id = parsed.required("--delivery-id")?;
    let out_dir = parsed.required("--out")?;
    let outcome = crate::r2::inspect_artifact(
        artifact,
        delivery_id,
        out_dir,
        parsed.value("--source-label"),
        parsed.value("--build-command"),
    )?;
    let manifest = &outcome.manifest;
    if parsed.flag("--json") {
        out.write_all(manifest.to_python_line().as_bytes())
            .map_err(write_err)?;
        return Ok(outcome.exit_code);
    }
    writeln!(out, "manifest :: {}", jtext(manifest, &["delivery_id"])).map_err(write_err)?;
    writeln!(
        out,
        "artifact  {} ({}, {} B)",
        jtext(manifest, &["artifact", "filename"]),
        jtext(manifest, &["artifact", "format"]),
        jint(manifest, &["artifact", "size_bytes"])
    )
    .map_err(write_err)?;
    writeln!(
        out,
        "sha256    {}",
        jtext(manifest, &["artifact", "sha256"])
    )
    .map_err(write_err)?;
    writeln!(
        out,
        "reader    {} {} ({}, {}) unchanged={}",
        jtext(manifest, &["reader", "id"]),
        jtext(manifest, &["reader", "version"]),
        jtext(manifest, &["reader", "implementation"]),
        jtext(manifest, &["reader", "mode"]),
        lb(jbool(manifest, &["reader", "artifact_unchanged"]))
    )
    .map_err(write_err)?;
    writeln!(
        out,
        "coverage  {} {}/{} entries, {} B",
        jtext(manifest, &["coverage", "status"]),
        jint(manifest, &["coverage", "entries_read"]),
        jint(manifest, &["coverage", "entries_total"]),
        jint(manifest, &["coverage", "uncompressed_bytes_read"])
    )
    .map_err(write_err)?;
    let facts = manifest.get("format_facts");
    if let Some(facts) = facts {
        if facts.contains_key("wheel.record_verified") {
            writeln!(
                out,
                "record    verified={} rows={} mismatches={}",
                lb(jbool(facts, &["wheel.record_verified"])),
                jget(facts, &["wheel.record_rows"])
                    .map(py_str)
                    .unwrap_or_else(|| "0".to_string()),
                jlen(facts, &["wheel.record_mismatches"])
            )
            .map_err(write_err)?;
        }
    }
    writeln!(out, "entries   {}", jlen(manifest, &["entries"])).map_err(write_err)?;
    writeln!(out, "out       {}", out_name(&outcome.final_name)).map_err(write_err)?;
    Ok(outcome.exit_code)
}

fn cmd_pack_accept(args: &[String], out: &mut dyn Write) -> Result<i32, OrganError> {
    let parsed = ParsedArgs::parse(
        args,
        &[
            "--artifact",
            "--manifest",
            "--profile",
            "--out",
            "--baseline",
            "--party",
        ],
        &["--json"],
    )?;
    no_positional(&parsed)?;
    let artifact = parsed.required("--artifact")?;
    let manifest = parsed.required("--manifest")?;
    let profile = parsed.required("--profile")?;
    let out_dir = parsed.required("--out")?;
    let party = parsed.value("--party").unwrap_or("sender");
    let outcome = crate::r2::accept_and_write(
        artifact,
        manifest,
        profile,
        out_dir,
        parsed.value("--baseline"),
        party,
    )?;
    let receipt = &outcome.receipt;
    if parsed.flag("--json") {
        out.write_all(receipt.to_python_line().as_bytes())
            .map_err(write_err)?;
        return Ok(outcome.exit_code);
    }
    writeln!(
        out,
        "receipt :: {} ({})",
        jtext(receipt, &["delivery_id"]),
        jtext(receipt, &["party", "side"])
    )
    .map_err(write_err)?;
    writeln!(
        out,
        "status  {} exit={}",
        jtext(receipt, &["status"]),
        jint(receipt, &["exit_code"])
    )
    .map_err(write_err)?;
    writeln!(
        out,
        "entries {}/{} checked",
        jint(receipt, &["coverage", "summary", "required_entry_checked"]),
        jint(receipt, &["coverage", "summary", "required_entry_total"])
    )
    .map_err(write_err)?;
    writeln!(
        out,
        "auditors {}/{} checked",
        jint(
            receipt,
            &["coverage", "summary", "required_auditor_checked"]
        ),
        jint(receipt, &["coverage", "summary", "required_auditor_total"])
    )
    .map_err(write_err)?;
    writeln!(
        out,
        "findings error={} warn={} info={}",
        jint(receipt, &["result", "error_count"]),
        jint(receipt, &["result", "warn_count"]),
        jint(receipt, &["result", "info_count"])
    )
    .map_err(write_err)?;
    let blocking = jlen(receipt, &["result", "blocking_reasons"]);
    if blocking > 0 {
        writeln!(
            out,
            "blocking {}",
            jjoin(receipt, &["result", "blocking_reasons"], ", ")
        )
        .map_err(write_err)?;
    }
    let incomplete = jlen(receipt, &["result", "incomplete_reasons"]);
    if incomplete > 0 {
        writeln!(
            out,
            "incomplete {}",
            jjoin(receipt, &["result", "incomplete_reasons"], ", ")
        )
        .map_err(write_err)?;
    }
    writeln!(out, "digest  {}", outcome.digest).map_err(write_err)?;
    writeln!(out, "out     {}", out_name(&outcome.final_name)).map_err(write_err)?;
    Ok(outcome.exit_code)
}

fn cmd_receipt_verify(args: &[String], out: &mut dyn Write) -> Result<i32, OrganError> {
    let parsed = ParsedArgs::parse(
        args,
        &[
            "--artifact",
            "--manifest",
            "--profile",
            "--receipt",
            "--out",
            "--party-id",
        ],
        &["--json"],
    )?;
    no_positional(&parsed)?;
    let artifact = parsed.required("--artifact")?;
    let manifest = parsed.required("--manifest")?;
    let profile = parsed.required("--profile")?;
    let receipt = parsed.required("--receipt")?;
    let out_dir = parsed.required("--out")?;
    let party_id = parsed.value("--party-id").unwrap_or("verifier");
    let outcome =
        crate::r2::verify_artifact(artifact, manifest, profile, receipt, out_dir, party_id)?;
    let verify = &outcome.verify;
    if parsed.flag("--json") {
        out.write_all(verify.to_python_line().as_bytes())
            .map_err(write_err)?;
        return Ok(outcome.exit_code);
    }
    writeln!(
        out,
        "verify  :: {} ({})",
        jtext(verify, &["delivery_id"]),
        jtext(verify, &["verifier", "party_id"])
    )
    .map_err(write_err)?;
    writeln!(
        out,
        "artifact {} sha={} entries={}/{} unchanged={}",
        jtext(verify, &["artifact", "filename"]),
        jtext(verify, &["artifact", "sha256"]),
        jint(verify, &["reread", "entries_read"]),
        jint(verify, &["reread", "entries_total"]),
        lb(jbool(verify, &["reread", "artifact_unchanged"]))
    )
    .map_err(write_err)?;
    writeln!(
        out,
        "manifest claimed={} recomputed={} match={}",
        jtext(verify, &["reread", "claimed_manifest_sha256"]),
        jtext(verify, &["reread", "recomputed_manifest_sha256"]),
        lb(jbool(verify, &["reread", "manifest_match"]))
    )
    .map_err(write_err)?;
    writeln!(
        out,
        "recompute {} entries={}/{} auditors={}/{} findings error={} warn={} info={}",
        jtext(verify, &["recompute", "status"]),
        jint(
            verify,
            &["recompute", "coverage_summary", "required_entry_checked"]
        ),
        jint(
            verify,
            &["recompute", "coverage_summary", "required_entry_total"]
        ),
        jint(
            verify,
            &["recompute", "coverage_summary", "required_auditor_checked"]
        ),
        jint(
            verify,
            &["recompute", "coverage_summary", "required_auditor_total"]
        ),
        jint(verify, &["recompute", "finding_counts", "error"]),
        jint(verify, &["recompute", "finding_counts", "warn"]),
        jint(verify, &["recompute", "finding_counts", "info"])
    )
    .map_err(write_err)?;
    writeln!(
        out,
        "compare  {} exit={} mismatches={}",
        jtext(verify, &["comparison", "status"]),
        jint(verify, &["exit_code"]),
        jint(verify, &["comparison", "mismatch_count"])
    )
    .map_err(write_err)?;
    if let Some(first) = jget(verify, &["comparison", "first_divergence"]) {
        if !first.is_null() {
            let anchor = {
                let p = jget(first, &["path"]).map(py_str).unwrap_or_default();
                if !p.is_empty() {
                    p
                } else {
                    jget(first, &["entry_id"]).map(py_str).unwrap_or_default()
                }
            };
            let field = jget(first, &["field"]).map(py_str).unwrap_or_default();
            let tail = if anchor.is_empty() {
                String::new()
            } else {
                format!(" @{}", anchor)
            };
            writeln!(
                out,
                "first    #{} {} {}{}",
                jint(first, &["sequence"]),
                jtext(first, &["kind"]),
                field,
                tail
            )
            .map_err(write_err)?;
            let left = jget(first, &["left_value"])
                .map(|v| v.py_repr())
                .unwrap_or_else(|| "None".to_string());
            let right = jget(first, &["right_value"])
                .map(|v| v.py_repr())
                .unwrap_or_else(|| "None".to_string());
            writeln!(out, "  left   {}", left).map_err(write_err)?;
            writeln!(out, "  right  {}", right).map_err(write_err)?;
        }
    }
    writeln!(out, "out      {}", out_name(&outcome.final_name)).map_err(write_err)?;
    Ok(outcome.exit_code)
}

/// `os.path.basename` (both separators, like the legacy CLI on Windows).
fn out_name(path: &str) -> String {
    let trimmed = path.trim_end_matches(['/', '\\']);
    trimmed
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(trimmed)
        .to_string()
}

/// Unused today but keeps the contract exit code visible to readers of this module.
#[allow(dead_code)]
pub const CLI_CONTRACT_EXIT: i32 = EXIT_CONTRACT;
