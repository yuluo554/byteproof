//! Organ `image-oracle`: 图像呈现预言机 -> 缺陷账本。
//!
//! 1:1 port of `src/byteproof/auditors/image_oracle/{spec,judge,audit}.py`.
//! 五个模式 = 旧仓五个判决器：orientation / double-rotate / color / container / consumers。

use crate::records::{make_record, ERROR, INFO, WARN};
use organ_core::basis::Basis;
use organ_core::exit::OrganError;
use organ_core::json::{py_repr_str, py_str, JsonValue};
use organ_core::ledger::Record;

// ---------------------------------------------------------------- 口径表
const MODES: [&str; 5] = [
    "orientation",
    "double-rotate",
    "color",
    "container",
    "consumers",
];

const CONSUMERS: [&str; 9] = [
    "chrome",
    "safari",
    "firefox",
    "macos_preview",
    "windows_photos",
    "imagemagick",
    "libvips",
    "sharp",
    "exiftran",
];
const COLUMNS: [&str; 5] = [
    "applies_orientation",
    "applies_icc",
    "dropped_chunks",
    "double_rotate_risk",
    "frame_duration",
];
const CONFIDENCES: [&str; 3] = ["certain", "single-source", "gray"];

const COLOR_BEFORE: [&str; 6] = ["cHRM", "cICP", "gAMA", "iCCP", "sBIT", "sRGB"];
const PRE_IDAT: [&str; 4] = ["acTL", "eXIf", "pHYs", "sPLT"];
const AFTER_PLTE_BEFORE_IDAT: [&str; 3] = ["bKGD", "hIST", "tRNS"];

const KNOWN_CLASSES: [&str; 3] = ["mntr", "scnr", "prtr"];
const OTHER_LEGAL_CLASSES: [&str; 3] = ["spac", "abst", "nmcl"];
const KNOWN_SPACES: [&str; 5] = ["RGB ", "CMYK", "GRAY", "XYZ ", "Lab "];

const RULE_ORIENTATION_TYPE: &str = "io-orientation-type";
const RULE_ORIENTATION_RANGE: &str = "io-orientation-range";
const RULE_ORIENTATION_ABSENT: &str = "io-orientation-absent";
const RULE_ORIENTATION_XMP: &str = "io-orientation-xmp";
const RULE_DOUBLE_IFD1: &str = "io-double-ifd1";
const RULE_DOUBLE_XMP: &str = "io-double-xmp";
const RULE_DOUBLE_BIGEDGE: &str = "io-double-bigedge";
const RULE_COLOR_ICC: &str = "io-color-icc";
const RULE_COLOR_ICC_GAP: &str = "io-color-icc-gap";
const RULE_COLOR_ICC_HEADER: &str = "io-color-icc-header";
const RULE_COLOR_ICC_CLASS: &str = "io-color-icc-class";
const RULE_COLOR_ICC_SPACE: &str = "io-color-icc-space";
const RULE_COLOR_ICC_UNKNOWN: &str = "io-color-icc-unknown";
const RULE_COLOR_ICCP_SRGB: &str = "io-color-iccp-srgb";
const RULE_COLOR_MARKERS: &str = "io-color-markers";
const RULE_COLOR_BITDEPTH: &str = "io-color-bitdepth";
const RULE_COLOR_CMYK: &str = "io-color-cmyk";
const RULE_COLOR_DEFAULTS: &str = "io-color-defaults";
const RULE_CONTAINER_PNG_ORDER: &str = "io-container-png-order";
const RULE_CONTAINER_PNG_CRC: &str = "io-container-png-crc";
const RULE_CONTAINER_APNG: &str = "io-container-apng";
const RULE_CONTAINER_FRAME: &str = "io-container-frame";
const RULE_CONTAINER_JPEG: &str = "io-container-jpeg";
const RULE_CONTAINER_WEBP: &str = "io-container-webp";
const RULE_CONTAINER_GIF: &str = "io-container-gif";
const RULE_CONSUMERS_MATRIX: &str = "io-consumers-matrix";
const RULE_CONSUMERS_RISK: &str = "io-consumers-risk";
const RULE_CONSUMERS_DIFF: &str = "io-consumers-diff";
const RULE_SUMMARY: &str = "io-summary";
const RULE_GATE: &str = "io-gate";

// ---------------------------------------------------------------- Python 语义助手

fn py_int(v: &JsonValue) -> Option<i128> {
    match v {
        JsonValue::Int(i) => Some(*i as i128),
        JsonValue::Bool(b) => Some(if *b { 1 } else { 0 }),
        JsonValue::Float(f) => Some(*f as i128),
        JsonValue::BigInt(s) => s.parse::<i128>().ok(),
        JsonValue::Str(s) => s.trim().parse::<i128>().ok(),
        _ => None,
    }
}

fn as_int(v: &JsonValue) -> Option<i128> {
    match v {
        JsonValue::Int(i) => Some(*i as i128),
        JsonValue::Bool(b) => Some(if *b { 1 } else { 0 }),
        JsonValue::BigInt(s) => s.parse::<i128>().ok(),
        _ => None,
    }
}

fn json_int(x: i128) -> JsonValue {
    if x >= i64::MIN as i128 && x <= i64::MAX as i128 {
        JsonValue::Int(x as i64)
    } else {
        JsonValue::BigInt(x.to_string())
    }
}

fn get_or_null(obj: &JsonValue, key: &str) -> JsonValue {
    obj.get(key).cloned().unwrap_or(JsonValue::Null)
}

fn truthy_opt(v: Option<&JsonValue>) -> bool {
    v.map(|x| x.truthy()).unwrap_or(false)
}

fn arr(v: Option<&JsonValue>) -> &[JsonValue] {
    match v {
        Some(JsonValue::Array(items)) => items,
        _ => &[],
    }
}

fn py_repr_opt(v: Option<&JsonValue>) -> String {
    v.map(|x| x.py_repr()).unwrap_or_else(|| "None".to_string())
}

fn py_str_opt(v: Option<&JsonValue>) -> String {
    v.map(py_str).unwrap_or_else(|| "None".to_string())
}

fn num_eq_int(v: Option<&JsonValue>, target: i128) -> bool {
    match v {
        Some(JsonValue::Int(i)) => *i as i128 == target,
        Some(JsonValue::Bool(b)) => (if *b { 1 } else { 0 }) == target,
        Some(JsonValue::Float(f)) => *f == target as f64,
        Some(JsonValue::BigInt(s)) => s.parse::<i128>().map(|n| n == target).unwrap_or(false),
        _ => false,
    }
}

fn num_eq_any(v: Option<&JsonValue>, targets: &[i128]) -> bool {
    targets.iter().any(|t| num_eq_int(v, *t))
}

fn contains_name(chunks: &[JsonValue], name: &str) -> bool {
    chunks.iter().any(|c| c.as_str() == Some(name))
}

fn index_of(chunks: &[JsonValue], name: &str) -> Option<usize> {
    chunks.iter().position(|c| c.as_str() == Some(name))
}

fn list_repr_ints(values: &[i128]) -> String {
    let parts: Vec<String> = values.iter().map(|v| v.to_string()).collect();
    format!("[{}]", parts.join(", "))
}

fn severity_order(s: &str) -> i32 {
    match s {
        "warning" => 1,
        "error" | "unknown" => 2,
        _ => 0,
    }
}

// ---------------------------------------------------------------- finding

struct Finding {
    rule_id: &'static str,
    code: &'static str,
    severity: &'static str,
    confidence: &'static str,
    message: String,
    evidence: JsonValue,
    module: &'static str,
}

#[allow(clippy::too_many_arguments)]
fn nf(
    rule_id: &'static str,
    code: &'static str,
    severity: &'static str,
    confidence: &'static str,
    message: String,
    evidence: JsonValue,
    module: &'static str,
) -> Finding {
    Finding {
        rule_id,
        code,
        severity,
        confidence,
        message,
        evidence,
        module,
    }
}

// ---------------------------------------------------------------- 方向
fn orientation_matrix(value: i128) -> Option<(bool, bool, i128, bool)> {
    match value {
        1 => Some((false, false, 0, false)),
        2 => Some((true, false, 0, false)),
        3 => Some((false, false, 180, false)),
        4 => Some((false, true, 0, false)),
        5 => Some((true, false, 270, true)),
        6 => Some((false, false, 90, true)),
        7 => Some((true, false, 90, true)),
        8 => Some((false, false, 270, true)),
        _ => None,
    }
}

fn orientation_label(value: i128) -> &'static str {
    match value {
        1 => "Horizontal (normal)",
        2 => "Mirror horizontal",
        3 => "Rotate 180",
        4 => "Mirror vertical",
        5 => "Mirror horizontal and rotate 270 CW",
        6 => "Rotate 90 CW",
        7 => "Mirror horizontal and rotate 90 CW",
        _ => "Rotate 270 CW",
    }
}

fn transform_for(value: i128) -> JsonValue {
    let (flip_h, flip_v, rotate, swap) =
        orientation_matrix(value).unwrap_or((false, false, 0, false));
    JsonValue::obj(vec![
        ("flip_h", JsonValue::Bool(flip_h)),
        ("flip_v", JsonValue::Bool(flip_v)),
        ("rotate_cw_deg", json_int(rotate)),
        ("swap_wh", JsonValue::Bool(swap)),
        ("label", JsonValue::str(orientation_label(value))),
    ])
}

/// 两种 XMP 写法（唯一实现点）：`tiff:Orientation="N"` 与 `<tiff:Orientation>N</tiff:Orientation>`。
fn scan_attr_form(chars: &[char]) -> Option<i128> {
    let needle: Vec<char> = "tiff:Orientation".chars().collect();
    if chars.len() < needle.len() {
        return None;
    }
    for start in 0..=(chars.len() - needle.len()) {
        if chars[start..start + needle.len()] != needle[..] {
            continue;
        }
        let mut j = start + needle.len();
        while j < chars.len() && chars[j].is_whitespace() {
            j += 1;
        }
        if j >= chars.len() || chars[j] != '=' {
            continue;
        }
        j += 1;
        while j < chars.len() && chars[j].is_whitespace() {
            j += 1;
        }
        if j >= chars.len() || (chars[j] != '"' && chars[j] != '\'') {
            continue;
        }
        j += 1;
        let start_digits = j;
        while j < chars.len() && chars[j].is_ascii_digit() {
            j += 1;
        }
        if j == start_digits {
            continue;
        }
        if j < chars.len() && (chars[j] == '"' || chars[j] == '\'') {
            let digits: String = chars[start_digits..j].iter().collect();
            if let Ok(v) = digits.parse::<i128>() {
                return Some(v);
            }
            continue;
        }
    }
    None
}

fn scan_elem_form(chars: &[char]) -> Option<i128> {
    let open: Vec<char> = "<tiff:Orientation>".chars().collect();
    let close: Vec<char> = "</tiff:Orientation>".chars().collect();
    if chars.len() < open.len() {
        return None;
    }
    for start in 0..=(chars.len() - open.len()) {
        if chars[start..start + open.len()] != open[..] {
            continue;
        }
        let mut j = start + open.len();
        while j < chars.len() && chars[j].is_whitespace() {
            j += 1;
        }
        let start_digits = j;
        while j < chars.len() && chars[j].is_ascii_digit() {
            j += 1;
        }
        if j == start_digits {
            continue;
        }
        let digits: String = chars[start_digits..j].iter().collect();
        while j < chars.len() && chars[j].is_whitespace() {
            j += 1;
        }
        if j + close.len() <= chars.len() && chars[j..j + close.len()] == close[..] {
            if let Ok(v) = digits.parse::<i128>() {
                return Some(v);
            }
            continue;
        }
    }
    None
}

fn read_xmp_orientation(text: Option<&JsonValue>) -> Option<i128> {
    let s = text.and_then(|t| t.as_str())?;
    let chars: Vec<char> = s.chars().collect();
    if let Some(value) = scan_attr_form(&chars) {
        return if (1..=8).contains(&value) {
            Some(value)
        } else {
            None
        };
    }
    if let Some(value) = scan_elem_form(&chars) {
        return if (1..=8).contains(&value) {
            Some(value)
        } else {
            None
        };
    }
    None
}

struct Source {
    name: String,
    state: &'static str,
    raw: Option<JsonValue>,
}

struct OrientationResult {
    findings: Vec<Finding>,
    sources: Vec<Source>,
    primary: Option<JsonValue>,
    primary_num: Option<i128>,
    effective_width: i128,
    effective_height: i128,
}

fn analyze_orientation(facts: &JsonValue) -> Result<OrientationResult, OrganError> {
    let mut findings: Vec<Finding> = Vec::new();
    let mut sources: Vec<Source> = Vec::new();
    let exif_rows: &[JsonValue] = match facts.get("exif") {
        None | Some(JsonValue::Null) => &[],
        Some(JsonValue::Array(items)) => items,
        Some(other) if other.truthy() => {
            return Err(OrganError::value_error("facts.exif 的每一项必须是对象"));
        }
        _ => &[],
    };
    for row in exif_rows {
        if row.as_object().is_none() {
            return Err(OrganError::value_error("facts.exif 的每一项必须是对象"));
        }
        let ifd_v = match row.get("ifd") {
            Some(v) => v.clone(),
            None => JsonValue::str("ifd0"),
        };
        let ifd_text = py_str(&ifd_v);
        let row_type = row.get("type");
        if !num_eq_int(row_type, 3) {
            findings.push(nf(
                RULE_ORIENTATION_TYPE,
                "orientation_not_int16u",
                "error",
                "certain",
                format!(
                    "{} 的 274 类型是 {}（需要 3/int16u）",
                    ifd_text,
                    py_repr_opt(row_type)
                ),
                JsonValue::obj(vec![
                    ("ifd", ifd_v.clone()),
                    ("type", row.get("type").cloned().unwrap_or(JsonValue::Null)),
                    ("offset", get_or_null(row, "offset")),
                ]),
                "orientation",
            ));
            sources.push(Source {
                name: format!("exif.{}", ifd_text),
                state: "not_int16u",
                raw: None,
            });
            continue;
        }
        let value_v = match row.get("value") {
            None | Some(JsonValue::Null) => {
                sources.push(Source {
                    name: format!("exif.{}", ifd_text),
                    state: "absent",
                    raw: None,
                });
                continue;
            }
            Some(v) => v,
        };
        if !(1..=8).any(|n| num_eq_int(Some(value_v), n)) {
            findings.push(nf(
                RULE_ORIENTATION_RANGE,
                "orientation_out_of_range",
                "error",
                "certain",
                format!("{} = {}，超出 1..8", ifd_text, value_v.py_repr()),
                JsonValue::obj(vec![
                    ("ifd", ifd_v.clone()),
                    ("value", value_v.clone()),
                    ("offset", get_or_null(row, "offset")),
                ]),
                "orientation",
            ));
            sources.push(Source {
                name: format!("exif.{}", ifd_text),
                state: "out_of_range",
                raw: None,
            });
            continue;
        }
        sources.push(Source {
            name: format!("exif.{}", ifd_text),
            state: "present",
            raw: Some(value_v.clone()),
        });
    }

    let xmp_value = read_xmp_orientation(facts.get("xmp"));
    if let Some(value) = xmp_value {
        sources.push(Source {
            name: "xmp.tiff:Orientation".to_string(),
            state: "present",
            raw: Some(json_int(value)),
        });
    }

    let mut primary: Option<JsonValue> = None;
    for source in &sources {
        if source.name == "exif.ifd0" && source.state == "present" {
            primary = source.raw.clone();
        }
    }
    if primary.is_none() {
        primary = xmp_value.map(json_int);
    }
    let primary_num = primary.as_ref().and_then(py_int);

    if !sources.iter().any(|s| s.name == "exif.ifd0") {
        findings.push(nf(
            RULE_ORIENTATION_ABSENT,
            "orientation_absent",
            "info",
            "certain",
            "容器没有 EXIF Orientation（absent 不等于 =1）".to_string(),
            JsonValue::obj(vec![("kind", get_or_null(facts, "kind"))]),
            "orientation",
        ));
    }
    if let Some(value) = xmp_value {
        findings.push(nf(
            RULE_ORIENTATION_XMP,
            "orientation_xmp_present",
            "info",
            "certain",
            format!("XMP 携带 tiff:Orientation={}", value),
            JsonValue::obj(vec![("value", json_int(value))]),
            "orientation",
        ));
    }
    let width = facts.get("width").and_then(as_int);
    let height = facts.get("height").and_then(as_int);
    let (width, height) = match (width, height) {
        (Some(w), Some(h)) => (w, h),
        _ => {
            return Err(OrganError::value_error(
                "facts.width / facts.height 必须是整数",
            ))
        }
    };
    let swap = primary_num
        .and_then(orientation_matrix)
        .map(|(_, _, _, swap)| swap)
        .unwrap_or(false);
    let (effective_width, effective_height) = if swap {
        (height, width)
    } else {
        (width, height)
    };
    Ok(OrientationResult {
        findings,
        sources,
        primary,
        primary_num,
        effective_width,
        effective_height,
    })
}

// ---------------------------------------------------------------- 双重旋转
fn consumer_chains(number: i128) -> Vec<(&'static str, &'static str, Option<&'static str>)> {
    let mut out = Vec::new();
    match number {
        1 => out.push((
            "jpegtran -copy all -rotate 90",
            "jpegtran 不读方向；-copy all 时缩略图原样复制",
            Some("主图被转过而 IFD1 缩略图原样复制 → 缩略图仍按旧方向显示"),
        )),
        2 => {
            out.push((
                "sharp.autoOrient()",
                "只按 EXIF tag 274 归一",
                Some("EXIF 归 1 但 XMP 未改写 → 下游读 XMP 的软件再转一次"),
            ));
            out.push((
                "ImageMagick -auto-orient",
                "读并重置 EXIF Orientation；已修正但 tag 未重置的图照转",
                Some("XMP 侧仍留旧值，可能被第二次旋转"),
            ));
        }
        3 => {
            out.push((
                "sharp.autoOrient()",
                "只按 EXIF tag 274 归一",
                Some("像素已转正而 tag 未重置时，autoOrient() 会再转一次"),
            ));
            out.push((
                "ImageMagick -auto-orient",
                "读并重置 EXIF Orientation；已修正但 tag 未重置的图照转",
                Some("已修正但 tag 未重置，可能被第二次旋转"),
            ));
        }
        _ => {}
    }
    out
}

fn condition_finding(number: i128, message: String, evidence: JsonValue) -> Finding {
    let rule = match number {
        1 => RULE_DOUBLE_IFD1,
        2 => RULE_DOUBLE_XMP,
        _ => RULE_DOUBLE_BIGEDGE,
    };
    let code = match number {
        1 => "double_rotate_ifd1_unsynced",
        2 => "double_rotate_xmp_conflict",
        _ => "double_rotate_bigedge_mismatch",
    };
    let severity = match number {
        3 => "suspicion",
        _ => "warning",
    };
    let confidence = match number {
        3 => "gray-heuristic",
        _ => "certain",
    };
    nf(
        rule,
        code,
        severity,
        confidence,
        message,
        evidence,
        "double-rotate",
    )
}

struct DoubleRotateResult {
    findings: Vec<Finding>,
    primary: Option<JsonValue>,
    verdicts: Vec<JsonValue>,
}

fn analyze_double_rotate(facts: &JsonValue) -> Result<DoubleRotateResult, OrganError> {
    let base = analyze_orientation(facts)?;
    let lookup_raw = |name: &str| -> Option<JsonValue> {
        base.sources
            .iter()
            .rfind(|s| s.state == "present" && s.name == name)
            .and_then(|s| s.raw.clone())
    };
    let lookup = |name: &str| -> Option<i128> { lookup_raw(name).as_ref().and_then(py_int) };
    let mut entries: Vec<(i128, Finding)> = Vec::new();
    let raw0 = lookup_raw("exif.ifd0");
    let raw1 = lookup_raw("exif.ifd1");
    let ifd0 = lookup("exif.ifd0");
    let ifd1 = lookup("exif.ifd1");
    if let (Some(v0), Some(v1)) = (ifd0, ifd1) {
        if v0 != v1 {
            entries.push((
                1,
                condition_finding(
                    1,
                    format!("IFD0={} 与 IFD1={} 不一致", v0, v1),
                    JsonValue::obj(vec![
                        ("ifd0", raw0.clone().unwrap_or(JsonValue::Null)),
                        ("ifd1", raw1.clone().unwrap_or(JsonValue::Null)),
                    ]),
                ),
            ));
        }
    }
    let raw_xmp = lookup_raw("xmp.tiff:Orientation");
    let xmp = lookup("xmp.tiff:Orientation");
    if let (Some(v0), Some(vx)) = (ifd0, xmp) {
        if v0 != vx {
            entries.push((
                2,
                condition_finding(
                    2,
                    format!("EXIF={} 与 XMP={} 不一致", v0, vx),
                    JsonValue::obj(vec![
                        ("exif", raw0.clone().unwrap_or(JsonValue::Null)),
                        ("xmp", raw_xmp.clone().unwrap_or(JsonValue::Null)),
                    ]),
                ),
            ));
        }
    }
    let primary = base.primary.clone();
    let primary_num = base.primary_num;
    let width = facts.get("width").and_then(as_int);
    let height = facts.get("height").and_then(as_int);
    if let Some(value) = primary_num {
        if (5..=8).contains(&value) {
            if let (Some(w), Some(h)) = (width, height) {
                if w > h {
                    entries.push((
                        3,
                        condition_finding(
                            3,
                            format!("声明 {}（旋转类）但存储宽 > 高（{}x{}）", value, w, h),
                            JsonValue::obj(vec![
                                ("value", primary.clone().unwrap_or(JsonValue::Null)),
                                ("width", json_int(w)),
                                ("height", json_int(h)),
                            ]),
                        ),
                    ));
                }
            }
        }
    }
    let mut verdicts: Vec<JsonValue> = Vec::new();
    for (number, _) in &entries {
        for (consumer, trigger, consequence) in consumer_chains(*number) {
            if let Some(consequence) = consequence {
                verdicts.push(JsonValue::obj(vec![
                    ("consumer", JsonValue::str(consumer)),
                    ("condition", json_int(*number)),
                    ("trigger_chain", JsonValue::str(trigger)),
                    ("consequence", JsonValue::str(consequence)),
                ]));
            }
        }
    }
    let mut findings = base.findings;
    for (_, entry) in entries {
        findings.push(entry);
    }
    Ok(DoubleRotateResult {
        findings,
        primary,
        verdicts,
    })
}

// ---------------------------------------------------------------- 色彩
fn icc_findings(icc: Option<&JsonValue>) -> (Vec<Finding>, JsonValue) {
    let mut findings: Vec<Finding> = Vec::new();
    let icc_value = match icc {
        Some(v) if v.truthy() => v,
        _ => {
            findings.push(nf(
                RULE_COLOR_ICC,
                "icc_missing",
                "info",
                "certain",
                "没有 ICC profile".to_string(),
                JsonValue::obj(vec![("carrier", JsonValue::Null)]),
                "color",
            ));
            return (
                findings,
                JsonValue::obj(vec![("present", JsonValue::Bool(false))]),
            );
        }
    };
    findings.push(nf(
        RULE_COLOR_ICC,
        "icc_present",
        "info",
        "certain",
        format!(
            "ICC profile 存在（{}）",
            py_str_opt(icc_value.get("carrier"))
        ),
        JsonValue::obj(vec![(
            "carrier",
            icc_value.get("carrier").cloned().unwrap_or(JsonValue::Null),
        )]),
        "color",
    ));
    let declared = icc_value.get("declared_segments");
    let seen = arr(icc_value.get("segments_seen"));
    if let Some(declared) = declared.and_then(as_int) {
        if declared > 0 {
            let mut seen_ints: Vec<i128> = seen.iter().map(|v| py_int(v).unwrap_or(0)).collect();
            seen_ints.sort_unstable();
            let expected: Vec<i128> = (1..=declared).collect();
            if seen_ints != expected {
                findings.push(nf(
                    RULE_COLOR_ICC_GAP,
                    "icc_segment_gap",
                    "error",
                    "certain",
                    format!(
                        "APP2 分片不连续：声明 {} 段，实际 {}",
                        declared,
                        list_repr_ints(&seen_ints)
                    ),
                    JsonValue::obj(vec![
                        ("declared", json_int(declared)),
                        (
                            "seen",
                            JsonValue::Array(seen_ints.iter().map(|v| json_int(*v)).collect()),
                        ),
                    ]),
                    "color",
                ));
            }
        }
    }
    if truthy_opt(icc_value.get("compressed")) {
        findings.push(nf(
            RULE_COLOR_ICC_UNKNOWN,
            "compressed_profile_not_inspected",
            "unknown",
            "gray",
            "PNG iCCP 压缩流未解压（首期硬约束）".to_string(),
            JsonValue::obj(vec![(
                "carrier",
                icc_value.get("carrier").cloned().unwrap_or(JsonValue::Null),
            )]),
            "color",
        ));
        return (
            findings,
            JsonValue::obj(vec![
                ("present", JsonValue::Bool(true)),
                ("inspected", JsonValue::Bool(false)),
            ]),
        );
    }
    let header = match icc_value.get("header") {
        Some(h) if h.as_object().is_some() => h,
        _ => {
            findings.push(nf(
                RULE_COLOR_ICC_HEADER,
                "icc_header_truncated",
                "error",
                "certain",
                "ICC 头不足 128 字节".to_string(),
                JsonValue::Object(Vec::new()),
                "color",
            ));
            return (
                findings,
                JsonValue::obj(vec![
                    ("present", JsonValue::Bool(true)),
                    ("inspected", JsonValue::Bool(false)),
                ]),
            );
        }
    };
    let header_copy = || header.clone();
    if header.get("signature").and_then(|v| v.as_str()) != Some("acsp") {
        findings.push(nf(
            RULE_COLOR_ICC_HEADER,
            "icc_bad_signature",
            "error",
            "certain",
            "ICC 签名不是 acsp".to_string(),
            header_copy(),
            "color",
        ));
    }
    if let (Some(size), Some(declared_size)) = (
        header.get("size").and_then(as_int),
        header.get("declared_size").and_then(as_int),
    ) {
        if size != declared_size {
            findings.push(nf(
                RULE_COLOR_ICC_HEADER,
                "icc_size_mismatch",
                "error",
                "certain",
                format!("ProfileSize={} 与实际 {} 不符", size, declared_size),
                header_copy(),
                "color",
            ));
        }
    }
    let klass = header.get("class");
    let klass_s = klass.and_then(|v| v.as_str());
    if klass_s.map(|k| KNOWN_CLASSES.contains(&k)).unwrap_or(false) {
        findings.push(nf(
            RULE_COLOR_ICC_CLASS,
            "icc_class_legal",
            "info",
            "certain",
            format!("ProfileClass={} 在白名单内", py_repr_opt(klass)),
            header_copy(),
            "color",
        ));
    } else if klass_s
        .map(|k| OTHER_LEGAL_CLASSES.contains(&k))
        .unwrap_or(false)
    {
        findings.push(nf(
            RULE_COLOR_ICC_CLASS,
            "icc_class_legal",
            "info",
            "certain",
            format!("ProfileClass={} 合法但非首期白名单", py_repr_opt(klass)),
            header_copy(),
            "color",
        ));
    } else {
        findings.push(nf(
            RULE_COLOR_ICC_CLASS,
            "icc_unknown_class",
            "warning",
            "certain",
            format!("ProfileClass={} 未知", py_repr_opt(klass)),
            header_copy(),
            "color",
        ));
    }
    if !header
        .get("space")
        .and_then(|v| v.as_str())
        .map(|s| KNOWN_SPACES.contains(&s))
        .unwrap_or(false)
    {
        findings.push(nf(
            RULE_COLOR_ICC_SPACE,
            "icc_unknown_space",
            "warning",
            "certain",
            format!("ColorSpaceData={} 未知", py_repr_opt(header.get("space"))),
            header_copy(),
            "color",
        ));
    }
    if !header
        .get("pcs")
        .and_then(|v| v.as_str())
        .map(|s| KNOWN_SPACES.contains(&s))
        .unwrap_or(false)
    {
        findings.push(nf(
            RULE_COLOR_ICC_SPACE,
            "icc_unknown_space",
            "warning",
            "certain",
            format!("PCS={} 未知", py_repr_opt(header.get("pcs"))),
            header_copy(),
            "color",
        ));
    }
    let intent = header.get("intent");
    if !num_eq_any(intent, &[0, 1, 2, 3]) {
        findings.push(nf(
            RULE_COLOR_ICC_HEADER,
            "icc_bad_intent",
            "warning",
            "certain",
            format!("RenderingIntent={} 不在 0..3", py_repr_opt(intent)),
            header_copy(),
            "color",
        ));
    }
    (
        findings,
        JsonValue::obj(vec![
            ("present", JsonValue::Bool(true)),
            ("inspected", JsonValue::Bool(true)),
        ]),
    )
}

fn default_assumptions() -> Vec<(&'static str, &'static str, &'static str)> {
    vec![
        ("chrome", "sRGB", "Chrome 色彩文档"),
        ("safari", "Display P3（未取到第一方文档）", "single-source"),
        ("firefox", "unknown", "未取到第一方文档"),
        ("macos_preview", "Display P3", "Apple 文档"),
        ("windows_photos", "sRGB", "Microsoft 文档"),
        ("imagemagick", "sRGB", "ImageMagick 文档"),
        (
            "libvips",
            "不假设 sRGB（从内置 profile 选兼容者）",
            "libvips icc_import",
        ),
    ]
}

fn default_assumptions_json() -> Vec<JsonValue> {
    default_assumptions()
        .into_iter()
        .map(|(consumer, assumption, source)| {
            JsonValue::obj(vec![
                ("consumer", JsonValue::str(consumer)),
                ("assumption", JsonValue::str(assumption)),
                ("source", JsonValue::str(source)),
            ])
        })
        .collect()
}

struct ColorResult {
    findings: Vec<Finding>,
    icc: JsonValue,
    defaults: Vec<JsonValue>,
}

fn analyze_color(facts: &JsonValue) -> ColorResult {
    let (mut findings, icc_facts) = icc_findings(facts.get("icc"));
    let png_chunks = arr(facts.get("png").and_then(|p| p.get("chunks")));
    if contains_name(png_chunks, "iCCP") && contains_name(png_chunks, "sRGB") {
        findings.push(nf(
            RULE_COLOR_ICCP_SRGB,
            "iccp_srgb_conflict",
            "warning",
            "certain",
            "iCCP 与 sRGB 同时存在".to_string(),
            JsonValue::obj(vec![("chunks", JsonValue::Array(png_chunks.to_vec()))]),
            "color",
        ));
    }
    let markers: Vec<&str> = ["gAMA", "cHRM", "sRGB", "iCCP"]
        .iter()
        .filter(|name| contains_name(png_chunks, name))
        .copied()
        .collect();
    if !markers.is_empty() {
        findings.push(nf(
            RULE_COLOR_MARKERS,
            "color_markers",
            "info",
            "certain",
            format!("色彩 chunk：{}", markers.join(", ")),
            JsonValue::obj(vec![(
                "markers",
                JsonValue::Array(markers.iter().map(|m| JsonValue::str(*m)).collect()),
            )]),
            "color",
        ));
    }
    let depth = facts.get("bit_depth");
    match depth {
        None | Some(JsonValue::Null) => findings.push(nf(
            RULE_COLOR_BITDEPTH,
            "color_bit_depth_unknown",
            "unknown",
            "gray",
            "位深不在可读字段内".to_string(),
            JsonValue::obj(vec![("kind", get_or_null(facts, "kind"))]),
            "color",
        )),
        Some(d) => findings.push(nf(
            RULE_COLOR_BITDEPTH,
            "color_bit_depth",
            "info",
            "certain",
            format!("位深 {} bit", py_str(d)),
            JsonValue::obj(vec![("bit_depth", d.clone())]),
            "color",
        )),
    }
    if truthy_opt(facts.get("cmyk")) {
        findings.push(nf(
            RULE_COLOR_CMYK,
            "cmyk_jpeg",
            "warning",
            "certain",
            "四分量 JPEG（CMYK）".to_string(),
            JsonValue::obj(vec![("components", json_int(4))]),
            "color",
        ));
    }
    let defaults = default_assumptions_json();
    for row in &defaults {
        findings.push(nf(
            RULE_COLOR_DEFAULTS,
            "color_default_assumption",
            "info",
            "certain",
            format!(
                "{} 无 profile 时默认 {}",
                py_str_opt(row.get("consumer")),
                py_str_opt(row.get("assumption"))
            ),
            row.clone(),
            "color",
        ));
    }
    ColorResult {
        findings,
        icc: icc_facts,
        defaults,
    }
}

// ---------------------------------------------------------------- 容器
fn frame_unit(kind: &str) -> &'static str {
    match kind {
        "gif" => "1/100s",
        "png" => "num/den",
        "webp" => "ms",
        "avif" => "not-in-band",
        _ => "ms",
    }
}

fn png_order_findings(chunks: &[JsonValue]) -> Vec<Finding> {
    let mut findings: Vec<Finding> = Vec::new();
    let violation = |findings: &mut Vec<Finding>, rule: &str, detail: String, index: usize| {
        findings.push(nf(
            RULE_CONTAINER_PNG_ORDER,
            "png_chunk_order",
            "error",
            "certain",
            format!("{}（位置 {}）", detail, index),
            JsonValue::obj(vec![
                ("rule", JsonValue::str(rule)),
                ("index", json_int(index as i128)),
                ("chunks", JsonValue::Array(chunks.to_vec())),
            ]),
            "container",
        ));
    };
    if chunks.is_empty() {
        return findings;
    }
    if chunks[0].as_str() != Some("IHDR") {
        violation(&mut findings, "ihdr_first", "IHDR 不是首块".to_string(), 0);
    }
    if chunks[chunks.len() - 1].as_str() != Some("IEND") {
        violation(
            &mut findings,
            "iend_last",
            "IEND 不是末块".to_string(),
            chunks.len() - 1,
        );
    }
    if let (Some(plte), Some(idat)) = (index_of(chunks, "PLTE"), index_of(chunks, "IDAT")) {
        if plte > idat {
            violation(
                &mut findings,
                "plte_before_idat",
                "PLTE 在 IDAT 之后".to_string(),
                plte,
            );
        }
    }
    let idat_positions: Vec<usize> = chunks
        .iter()
        .enumerate()
        .filter(|(_, name)| name.as_str() == Some("IDAT"))
        .map(|(i, _)| i)
        .collect();
    if !idat_positions.is_empty() {
        let first = idat_positions[0];
        let expected: Vec<usize> = (first..first + idat_positions.len()).collect();
        if idat_positions != expected {
            violation(
                &mut findings,
                "idat_consecutive",
                "IDAT 不连续".to_string(),
                first,
            );
        }
    }
    let first_idat = index_of(chunks, "IDAT").unwrap_or(chunks.len());
    for name in COLOR_BEFORE {
        if let Some(index) = index_of(chunks, name) {
            if index > first_idat {
                violation(
                    &mut findings,
                    "color_before_idat",
                    format!("{} 在 IDAT 之后", name),
                    index,
                );
            }
        }
    }
    for name in PRE_IDAT {
        if let Some(index) = index_of(chunks, name) {
            if index > first_idat {
                violation(
                    &mut findings,
                    "pre_idat",
                    format!("{} 在 IDAT 之后", name),
                    index,
                );
            }
        }
    }
    let plte = index_of(chunks, "PLTE").map(|i| i as isize).unwrap_or(-1);
    for name in AFTER_PLTE_BEFORE_IDAT {
        if let Some(index) = index_of(chunks, name) {
            if plte >= 0 && (index as isize) < plte {
                violation(
                    &mut findings,
                    "after_plte",
                    format!("{} 在 PLTE 之前", name),
                    index,
                );
            }
            if index > first_idat {
                violation(
                    &mut findings,
                    "before_idat",
                    format!("{} 在 IDAT 之后", name),
                    index,
                );
            }
        }
    }
    let fctl: Vec<usize> = chunks
        .iter()
        .enumerate()
        .filter(|(_, name)| name.as_str() == Some("fcTL"))
        .map(|(i, _)| i)
        .collect();
    if !fctl.is_empty() {
        let before: Vec<usize> = fctl.iter().copied().filter(|i| *i < first_idat).collect();
        let after: Vec<usize> = fctl.iter().copied().filter(|i| *i > first_idat).collect();
        if before.len() > 1 {
            violation(
                &mut findings,
                "fctl_before_idat",
                "IDAT 前出现多个 fcTL".to_string(),
                before[1],
            );
        }
        if !after.is_empty() && before.is_empty() {
            violation(
                &mut findings,
                "fctl_after_idat",
                "没有 IDAT 前的 fcTL".to_string(),
                after[0],
            );
        }
    }
    for (index, name) in chunks.iter().enumerate() {
        if name.as_str() == Some("fdAT") && index < first_idat {
            violation(
                &mut findings,
                "fdat_after_idat",
                "fdAT 在 IDAT 之前".to_string(),
                index,
            );
        }
    }
    findings
}

struct ContainerResult {
    findings: Vec<Finding>,
    kind: String,
    frames: i128,
}

fn analyze_container(facts: &JsonValue) -> Result<ContainerResult, OrganError> {
    let mut findings: Vec<Finding> = Vec::new();
    let kind = match facts.get("kind").and_then(|v| v.as_str()) {
        Some(k) => k.to_string(),
        None => return Err(OrganError::value_error("facts.kind 必须是字符串")),
    };
    if kind == "png" {
        let png = facts.get("png");
        let chunks = arr(png.and_then(|p| p.get("chunks")));
        findings.extend(png_order_findings(chunks));
        if png
            .and_then(|p| p.get("crc_ok"))
            .map(|v| matches!(v, JsonValue::Bool(false)))
            .unwrap_or(false)
        {
            findings.push(nf(
                RULE_CONTAINER_PNG_CRC,
                "png_crc_missing",
                "error",
                "certain",
                "PNG chunk 缺 CRC 或 CRC 不匹配".to_string(),
                JsonValue::obj(vec![("kind", JsonValue::str(kind.clone()))]),
                "container",
            ));
        }
        let sequences = arr(png.and_then(|p| p.get("fctl_sequences")));
        if !sequences.is_empty() {
            let is_range = sequences
                .iter()
                .enumerate()
                .all(|(i, v)| num_eq_int(Some(v), i as i128));
            if !is_range {
                findings.push(nf(
                    RULE_CONTAINER_APNG,
                    "apng_sequence",
                    "error",
                    "certain",
                    format!(
                        "fcTL 序号不连续：{}",
                        JsonValue::Array(sequences.to_vec()).py_repr()
                    ),
                    JsonValue::obj(vec![("sequences", JsonValue::Array(sequences.to_vec()))]),
                    "container",
                ));
            }
        }
    }
    if kind == "webp" && truthy_opt(facts.get("frames")) {
        let chunks = arr(facts.get("chunks"));
        if !contains_name(chunks, "ANIM") {
            findings.push(nf(
                RULE_CONTAINER_WEBP,
                "webp_anim_missing",
                "warning",
                "certain",
                "有帧但缺 ANIM 块".to_string(),
                JsonValue::obj(vec![("kind", JsonValue::str(kind.clone()))]),
                "container",
            ));
        }
    }
    if kind == "gif" && truthy_opt(facts.get("frames")) {
        let blocks = arr(facts.get("gif_blocks"));
        if !contains_name(blocks, "GCE") {
            findings.push(nf(
                RULE_CONTAINER_GIF,
                "gif_gce_missing",
                "warning",
                "certain",
                "帧没有图形控制扩展".to_string(),
                JsonValue::obj(vec![("kind", JsonValue::str(kind.clone()))]),
                "container",
            ));
        }
    }
    let frame_rows: &[JsonValue] = match facts.get("frames") {
        None | Some(JsonValue::Null) => &[],
        Some(JsonValue::Array(items)) => items,
        Some(other) if other.truthy() => {
            return Err(OrganError::value_error("facts.frames 的每一项必须是对象"));
        }
        _ => &[],
    };
    for frame in frame_rows {
        if frame.as_object().is_none() {
            return Err(OrganError::value_error("facts.frames 的每一项必须是对象"));
        }
        let expected = frame_unit(&kind);
        let raw_unit = frame.get("raw_unit");
        let duration = frame.get("duration_ms");
        if raw_unit.and_then(|v| v.as_str()) != Some(expected) {
            findings.push(nf(
                RULE_CONTAINER_FRAME,
                "frame_unit",
                "warning",
                "certain",
                format!(
                    "第 {} 帧单位 {} ≠ {}",
                    py_str_opt(frame.get("index")),
                    py_repr_opt(raw_unit),
                    expected
                ),
                JsonValue::obj(vec![
                    ("index", get_or_null(frame, "index")),
                    ("raw_unit", raw_unit.cloned().unwrap_or(JsonValue::Null)),
                    ("expected", JsonValue::str(expected)),
                ]),
                "container",
            ));
        }
        if matches!(duration, None | Some(JsonValue::Null)) {
            findings.push(nf(
                RULE_CONTAINER_FRAME,
                "frame_duration_unknown",
                "unknown",
                "gray",
                format!("第 {} 帧时长不在样本内", py_str_opt(frame.get("index"))),
                JsonValue::obj(vec![("index", get_or_null(frame, "index"))]),
                "container",
            ));
        }
    }
    if kind == "jpeg" {
        let markers = arr(facts.get("jpeg_markers"));
        if contains_name(markers, "APP1") && !contains_name(markers, "APP2") {
            findings.push(nf(
                RULE_CONTAINER_JPEG,
                "jpeg_no_icc",
                "info",
                "certain",
                "JPEG 有 APP1 但没有 APP2".to_string(),
                JsonValue::obj(vec![("markers", JsonValue::Array(markers.to_vec()))]),
                "container",
            ));
        }
    }
    Ok(ContainerResult {
        findings,
        kind,
        frames: arr(facts.get("frames")).len() as i128,
    })
}

// ---------------------------------------------------------------- 消费者
struct MatrixRow {
    consumer: &'static str,
    applies_orientation: &'static str,
    applies_icc: &'static str,
    dropped_chunks: &'static [&'static str],
    double_rotate_risk: &'static str,
    frame_duration: &'static str,
    confidence: &'static str,
}

const MATRIX: [MatrixRow; 9] = [
    MatrixRow {
        consumer: "chrome",
        applies_orientation: "partial",
        applies_icc: "yes",
        dropped_chunks: &[],
        double_rotate_risk: "medium",
        frame_duration: "per-container-unit",
        confidence: "single-source",
    },
    MatrixRow {
        consumer: "safari",
        applies_orientation: "partial",
        applies_icc: "yes",
        dropped_chunks: &[],
        double_rotate_risk: "medium",
        frame_duration: "per-container-unit",
        confidence: "single-source",
    },
    MatrixRow {
        consumer: "firefox",
        applies_orientation: "unknown",
        applies_icc: "unknown",
        dropped_chunks: &[],
        double_rotate_risk: "unknown",
        frame_duration: "per-container-unit",
        confidence: "gray",
    },
    MatrixRow {
        consumer: "macos_preview",
        applies_orientation: "unknown",
        applies_icc: "unknown",
        dropped_chunks: &[],
        double_rotate_risk: "unknown",
        frame_duration: "unknown",
        confidence: "gray",
    },
    MatrixRow {
        consumer: "windows_photos",
        applies_orientation: "partial",
        applies_icc: "yes",
        dropped_chunks: &[],
        double_rotate_risk: "medium",
        frame_duration: "per-container-unit",
        confidence: "single-source",
    },
    MatrixRow {
        consumer: "imagemagick",
        applies_orientation: "yes",
        applies_icc: "yes",
        dropped_chunks: &[],
        double_rotate_risk: "high",
        frame_duration: "per-container-unit",
        confidence: "certain",
    },
    MatrixRow {
        consumer: "libvips",
        applies_orientation: "yes",
        applies_icc: "yes",
        dropped_chunks: &[],
        double_rotate_risk: "medium",
        frame_duration: "per-container-unit",
        confidence: "certain",
    },
    MatrixRow {
        consumer: "sharp",
        applies_orientation: "yes",
        applies_icc: "yes",
        dropped_chunks: &[],
        double_rotate_risk: "high",
        frame_duration: "unknown",
        confidence: "certain",
    },
    MatrixRow {
        consumer: "exiftran",
        applies_orientation: "yes",
        applies_icc: "no",
        dropped_chunks: &["eXIf"],
        double_rotate_risk: "low",
        frame_duration: "unknown",
        confidence: "certain",
    },
];

fn matrix_rows_json() -> Vec<JsonValue> {
    MATRIX
        .iter()
        .map(|row| {
            JsonValue::obj(vec![
                ("consumer", JsonValue::str(row.consumer)),
                (
                    "applies_orientation",
                    JsonValue::str(row.applies_orientation),
                ),
                ("applies_icc", JsonValue::str(row.applies_icc)),
                (
                    "dropped_chunks",
                    JsonValue::Array(
                        row.dropped_chunks
                            .iter()
                            .map(|c| JsonValue::str(*c))
                            .collect(),
                    ),
                ),
                ("double_rotate_risk", JsonValue::str(row.double_rotate_risk)),
                ("frame_duration", JsonValue::str(row.frame_duration)),
                ("confidence", JsonValue::str(row.confidence)),
            ])
        })
        .collect()
}

fn value_vocab(column: &str) -> &'static [&'static str] {
    match column {
        "applies_orientation" => &["yes", "partial", "no", "unknown"],
        "applies_icc" => &["yes", "no", "unknown"],
        "double_rotate_risk" => &["low", "medium", "high", "unknown"],
        "frame_duration" => &["per-container-unit", "unknown", "n/a"],
        _ => &[],
    }
}

fn validate_matrix(rows: &[JsonValue]) -> Vec<String> {
    let mut problems: Vec<String> = Vec::new();
    if rows.len() != CONSUMERS.len() {
        problems.push(format!("行数 {} ≠ {}", rows.len(), CONSUMERS.len()));
    }
    let mut seen: Vec<String> = Vec::new();
    for row in rows {
        let consumer_v = row.get("consumer");
        let consumer = py_str_opt(consumer_v);
        let key = py_repr_opt(consumer_v);
        if !seen.contains(&key) {
            seen.push(key);
        }
        for column in COLUMNS {
            let value = row.get(column);
            if column == "dropped_chunks" {
                if !matches!(value, Some(JsonValue::Array(_))) {
                    problems.push(format!("{}.{} 必须是数组", consumer, column));
                }
                continue;
            }
            let allowed = value_vocab(column);
            let ok = value
                .and_then(|v| v.as_str())
                .map(|s| allowed.contains(&s))
                .unwrap_or(false);
            if !ok {
                problems.push(format!(
                    "{}.{}={} 不在词表内",
                    consumer,
                    column,
                    py_repr_opt(value)
                ));
            }
        }
        if !row
            .get("confidence")
            .and_then(|v| v.as_str())
            .map(|s| CONFIDENCES.contains(&s))
            .unwrap_or(false)
        {
            problems.push(format!(
                "{}.confidence={} 不在词表内",
                consumer,
                py_repr_opt(row.get("confidence"))
            ));
        }
    }
    let mut seen_sorted = seen.clone();
    seen_sorted.sort();
    let mut expected_sorted: Vec<String> = CONSUMERS.iter().map(|c| py_repr_str(c)).collect();
    expected_sorted.sort();
    if seen_sorted != expected_sorted {
        problems.push("行集合与消费者集合不一致".to_string());
    }
    problems
}

fn risk_severity(risk: &str) -> &'static str {
    match risk {
        "low" => "suspicion",
        "medium" => "warning",
        "high" => "error",
        _ => "unknown",
    }
}

fn risk_rows(facts: &JsonValue) -> Result<Vec<JsonValue>, OrganError> {
    let double = analyze_double_rotate(facts)?;
    let mut conditions: Vec<String> = Vec::new();
    for entry in &double.findings {
        if entry.code.starts_with("double_rotate") && !conditions.iter().any(|c| c == entry.code) {
            conditions.push(entry.code.to_string());
        }
    }
    conditions.sort();
    let mut rows: Vec<JsonValue> = Vec::new();
    for consumer in MATRIX.iter() {
        let name = consumer.consumer;
        let risk: &'static str = if conditions.is_empty() {
            "low"
        } else if name == "sharp" || name == "imagemagick" {
            "high"
        } else if consumer.confidence == "gray" {
            "unknown"
        } else {
            "medium"
        };
        rows.push(JsonValue::obj(vec![
            ("consumer", JsonValue::str(name)),
            ("risk", JsonValue::str(risk)),
            ("severity", JsonValue::str(risk_severity(risk))),
            (
                "trigger",
                JsonValue::Array(
                    conditions
                        .iter()
                        .map(|c| JsonValue::str(c.clone()))
                        .collect(),
                ),
            ),
            ("confidence", JsonValue::str(consumer.confidence)),
        ]));
    }
    Ok(rows)
}

const PROCESSING_DROPS: [(&str, &[&str]); 6] = [
    ("oxipng --strip safe", &["eXIf", "iCCP", "tEXt"]),
    ("jpegtran -copy none", &["APP1", "APP2"]),
    ("jpegtran -copy all", &[]),
    ("exiftool -all=", &["APP1", "APP2", "eXIf", "iCCP"]),
    ("magick -strip", &["APP1", "APP2", "eXIf", "iCCP", "tEXt"]),
    (
        "sharp .withMetadata(false)",
        &["APP1", "APP2", "eXIf", "iCCP"],
    ),
];

struct ConsumersResult {
    findings: Vec<Finding>,
    matrix: Vec<JsonValue>,
    risks: Vec<JsonValue>,
}

fn analyze_consumers(facts: &JsonValue) -> Result<ConsumersResult, OrganError> {
    let mut findings: Vec<Finding> = Vec::new();
    let static_rows = matrix_rows_json();
    let mut rows: Vec<JsonValue> = static_rows.clone();
    let mut problems = validate_matrix(&static_rows);
    match facts.get("matrix") {
        None | Some(JsonValue::Null) => {}
        Some(value) => {
            rows = value.as_array().map(|a| a.to_vec()).unwrap_or_default();
            problems = validate_matrix(&rows);
        }
    }
    if !problems.is_empty() {
        findings.push(nf(
            RULE_CONSUMERS_MATRIX,
            "consumers_matrix_invalid",
            "error",
            "certain",
            format!("消费者矩阵不合法：{}", problems.join("; ")),
            JsonValue::obj(vec![(
                "problems",
                JsonValue::Array(problems.iter().map(|p| JsonValue::str(p.clone())).collect()),
            )]),
            "consumers",
        ));
    } else {
        findings.push(nf(
            RULE_CONSUMERS_MATRIX,
            "consumers_matrix",
            "info",
            "certain",
            "9×6 消费者矩阵（快照 2026-10-27）".to_string(),
            JsonValue::obj(vec![("rows", JsonValue::Array(rows.clone()))]),
            "consumers",
        ));
    }
    let risks = risk_rows(facts)?;
    for row in &risks {
        let risk = row.get("risk").and_then(|v| v.as_str()).unwrap_or("");
        if risk == "low" {
            continue;
        }
        let severity: &'static str = match row.get("severity").and_then(|v| v.as_str()) {
            Some("warning") => "warning",
            Some("error") => "error",
            Some("unknown") => "unknown",
            _ => "info",
        };
        let confidence = if row.get("confidence").and_then(|v| v.as_str()) == Some("certain") {
            "certain"
        } else {
            "single-source"
        };
        findings.push(nf(
            RULE_CONSUMERS_RISK,
            "consumer_risk",
            severity,
            confidence,
            format!(
                "{} 的双重旋转风险：{}",
                py_str_opt(row.get("consumer")),
                py_str_opt(row.get("risk"))
            ),
            row.clone(),
            "consumers",
        ));
    }
    let chunks = arr(facts.get("chunks"));
    for (command, dropped) in PROCESSING_DROPS.iter() {
        let gone: Vec<&str> = dropped
            .iter()
            .copied()
            .filter(|name| contains_name(chunks, name))
            .collect();
        let kept: Vec<&str> = chunks
            .iter()
            .filter_map(|c| c.as_str())
            .filter(|name| !gone.contains(name))
            .collect();
        findings.push(nf(
            RULE_CONSUMERS_DIFF,
            "processing_diff",
            "info",
            "certain",
            format!("{} 会丢掉 {} 个 chunk", command, gone.len()),
            JsonValue::obj(vec![
                ("command", JsonValue::str(*command)),
                (
                    "dropped",
                    JsonValue::Array(gone.iter().map(|g| JsonValue::str(*g)).collect()),
                ),
                (
                    "kept",
                    JsonValue::Array(kept.iter().map(|k| JsonValue::str(*k)).collect()),
                ),
            ]),
            "consumers",
        ));
    }
    Ok(ConsumersResult {
        findings,
        matrix: rows,
        risks,
    })
}

// ---------------------------------------------------------------- 记录构造
fn emit(
    records: &mut Vec<Record>,
    basis: &Basis,
    rule_id: &str,
    verdict: &str,
    message: String,
    path: String,
    evidence: Vec<(String, JsonValue)>,
) -> Result<(), OrganError> {
    let rule = basis.rule_ref(rule_id)?;
    let suffix = if path.is_empty() {
        "-".to_string()
    } else {
        path
    };
    let mut record = make_record(rule, verdict, &message, "", evidence);
    record.id = format!("{}@{}", record.key, suffix);
    record.extra = vec![("path".to_string(), JsonValue::str(suffix))];
    records.push(record);
    Ok(())
}

fn finding_records(
    records: &mut Vec<Record>,
    basis: &Basis,
    findings: &[Finding],
) -> Result<(), OrganError> {
    for (index, item) in findings.iter().enumerate() {
        let verdict = if item.severity == "info" || item.severity == "suspicion" {
            INFO
        } else {
            WARN
        };
        let message = format!(
            "{}（{}/{}）：{}",
            item.code, item.severity, item.confidence, item.message
        );
        let evidence = vec![
            ("code".to_string(), JsonValue::str(item.code)),
            ("severity".to_string(), JsonValue::str(item.severity)),
            ("confidence".to_string(), JsonValue::str(item.confidence)),
            ("module".to_string(), JsonValue::str(item.module)),
            ("evidence".to_string(), item.evidence.clone()),
        ];
        emit(
            records,
            basis,
            item.rule_id,
            verdict,
            message,
            format!("findings[{}]", index),
            evidence,
        )?;
    }
    Ok(())
}

fn worst_severity(findings: &[Finding]) -> &'static str {
    let mut worst: &'static str = "info";
    for item in findings {
        if severity_order(item.severity) > severity_order(worst) {
            worst = item.severity;
        }
    }
    worst
}

fn summary(
    records: &mut Vec<Record>,
    basis: &Basis,
    findings: &[Finding],
    extra: Vec<(String, JsonValue)>,
) -> Result<(), OrganError> {
    let mut counts: Vec<(String, i128)> = Vec::new();
    for item in findings {
        match counts.iter_mut().find(|(k, _)| k == item.severity) {
            Some(slot) => slot.1 += 1,
            None => counts.push((item.severity.to_string(), 1)),
        }
    }
    let count_of = |name: &str| -> i128 {
        counts
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| *v)
            .unwrap_or(0)
    };
    let worst = worst_severity(findings);
    let mut evidence: Vec<(String, JsonValue)> = vec![
        ("findings".to_string(), json_int(findings.len() as i128)),
        (
            "by_severity".to_string(),
            JsonValue::obj_owned(
                counts
                    .iter()
                    .map(|(k, v)| (k.clone(), json_int(*v)))
                    .collect(),
            ),
        ),
        ("worst_severity".to_string(), JsonValue::str(worst)),
    ];
    evidence.extend(extra);
    emit(
        records,
        basis,
        RULE_SUMMARY,
        INFO,
        format!(
            "合计 {} 条 finding（warning={} error={} unknown={}）",
            findings.len(),
            count_of("warning"),
            count_of("error"),
            count_of("unknown")
        ),
        "summary".to_string(),
        evidence,
    )
}

fn gate(records: &mut Vec<Record>, basis: &Basis, findings: &[Finding]) -> Result<(), OrganError> {
    let worst = worst_severity(findings);
    if severity_order(worst) < severity_order("warning") {
        return Ok(());
    }
    let source_exit = if worst == "error" || worst == "unknown" {
        2
    } else {
        1
    };
    let evidence = vec![
        ("worst_severity".to_string(), JsonValue::str(worst)),
        ("source_exit_code".to_string(), json_int(source_exit)),
    ];
    emit(
        records,
        basis,
        RULE_GATE,
        ERROR,
        format!(
            "最严重级别 {} 触发阻断（旧仓退出码 {} 映射为 1）",
            worst, source_exit
        ),
        "gate".to_string(),
        evidence,
    )
}

fn facts_of(subject: &JsonValue) -> Result<&JsonValue, OrganError> {
    match subject.get("facts") {
        Some(v) if v.as_object().is_some() => Ok(v),
        _ => Err(OrganError::value_error("subject.facts 必须是对象")),
    }
}

pub fn evaluate(subject: &JsonValue, basis: &Basis) -> Result<Vec<Record>, OrganError> {
    let mode_v = subject.get("mode");
    let mode = mode_v.and_then(|v| v.as_str());
    match mode {
        Some(m) if MODES.contains(&m) => {}
        _ => {
            return Err(OrganError::value_error(format!(
                "subject.mode 非法：{}（允许 {}）",
                py_repr_opt(mode_v),
                MODES.join(" / ")
            )));
        }
    }
    let mode = mode.expect("checked").to_string();
    let facts = facts_of(subject)?;
    let mut records: Vec<Record> = Vec::new();
    match mode.as_str() {
        "orientation" => {
            let result = analyze_orientation(facts)?;
            finding_records(&mut records, basis, &result.findings)?;
            let transform = match result.primary_num {
                Some(value) => transform_for(value),
                None => JsonValue::Null,
            };
            let extra = vec![
                (
                    "primary".to_string(),
                    result.primary.clone().unwrap_or(JsonValue::Null),
                ),
                (
                    "effective_width".to_string(),
                    json_int(result.effective_width),
                ),
                (
                    "effective_height".to_string(),
                    json_int(result.effective_height),
                ),
                ("transform".to_string(), transform),
            ];
            summary(&mut records, basis, &result.findings, extra)?;
            gate(&mut records, basis, &result.findings)?;
        }
        "double-rotate" => {
            let result = analyze_double_rotate(facts)?;
            finding_records(&mut records, basis, &result.findings)?;
            let extra = vec![
                (
                    "verdicts".to_string(),
                    JsonValue::Array(result.verdicts.clone()),
                ),
                (
                    "primary".to_string(),
                    result.primary.clone().unwrap_or(JsonValue::Null),
                ),
            ];
            summary(&mut records, basis, &result.findings, extra)?;
            gate(&mut records, basis, &result.findings)?;
        }
        "color" => {
            let result = analyze_color(facts);
            finding_records(&mut records, basis, &result.findings)?;
            let extra = vec![
                ("icc".to_string(), result.icc.clone()),
                (
                    "defaults".to_string(),
                    JsonValue::Array(result.defaults.clone()),
                ),
            ];
            summary(&mut records, basis, &result.findings, extra)?;
            gate(&mut records, basis, &result.findings)?;
        }
        "container" => {
            let result = analyze_container(facts)?;
            finding_records(&mut records, basis, &result.findings)?;
            let extra = vec![
                ("kind".to_string(), JsonValue::str(result.kind.clone())),
                ("frames".to_string(), json_int(result.frames)),
            ];
            summary(&mut records, basis, &result.findings, extra)?;
            gate(&mut records, basis, &result.findings)?;
        }
        _ => {
            let result = analyze_consumers(facts)?;
            finding_records(&mut records, basis, &result.findings)?;
            let extra = vec![
                (
                    "matrix".to_string(),
                    JsonValue::Array(result.matrix.clone()),
                ),
                ("risks".to_string(), JsonValue::Array(result.risks.clone())),
            ];
            summary(&mut records, basis, &result.findings, extra)?;
            gate(&mut records, basis, &result.findings)?;
        }
    }
    Ok(records)
}
