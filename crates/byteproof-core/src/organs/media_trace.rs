//! Organ `media-trace`: MP4 时间轴自洽审计账本（结构 / 时长 / 时间戳 / 偏移 / 显示）。
//!
//! 1:1 port of `src/byteproof/auditors/media_trace/{spec,judge,audit}.py`.
//! 判定的数值口径（TickTolerance=1、TimescaleSuspectBelow=100、
//! MatrixOrthoTolerance=1、DTSRegressionTolerance=0）照搬 legacy `internal/policy`。

use crate::records::{make_record, ERROR, INFO, WARN};
use organ_core::basis::Basis;
use organ_core::exit::OrganError;
use organ_core::json::{py_repr_str, py_str, JsonValue};
use organ_core::ledger::Record;

// ---------------------------------------------------------------- 口径常量
const MODULES: [&str; 5] = ["M1", "M2", "M3", "M4", "M5"];

const TICK_TOLERANCE: i128 = 1;
const TIMESCALE_SUSPECT_BELOW: i128 = 100;
const MATRIX_ORTHO_TOLERANCE: i128 = 1;
const DTS_REGRESSION_TOLERANCE: i128 = 0;
const RATE_ONE: i128 = 0x0001_0000;
const Q16_ONE: i128 = 1 << 16;
const STTS_WIDTH_MAX: i128 = (1 << 32) - 1;
const TFDT_V0_WIDTH_MAX: i128 = (1 << 32) - 1;

const STATUS_FAIL: &str = "fail";
const STATUS_GRAY: &str = "gray";

fn known_priming(codec: &str) -> Option<i128> {
    match codec {
        "mp4a" | "aac" => Some(1024),
        "alac" | "opus" => Some(0),
        _ => None,
    }
}

fn is_roll_distance_codec(codec: &str) -> bool {
    matches!(codec, "ac-3" | "ec-3" | "dtsc" | "dtsh" | "dtsl")
}

fn is_codec_brand(brand: &str) -> bool {
    matches!(brand, "avc1" | "hvc1" | "hev1" | "mp4a" | "vp09" | "av01")
}

/// legacy `spec.CODE_RULE`
fn code_rule(code: &str) -> &'static str {
    match code {
        "too_small_size" => "mt-too-small-size",
        "child_overruns_parent" => "mt-child-overruns-parent",
        "duplicate_moov" => "mt-duplicate-moov",
        "duplicate_mdat" => "mt-duplicate-mdat",
        "stco_out_of_mdat" => "mt-stco-out-of-mdat",
        "truncated_mdat" => "mt-truncated-mdat",
        "ftyp_brand_mismatch" => "mt-ftyp-brand-mismatch",
        "max_depth_exceeded" => "mt-max-depth-exceeded",
        "duration_mismatch" => "mt-duration-mismatch",
        "elst_item_rate_not_one" => "mt-elst-item-rate-not-one",
        "elst_item_order_suspect" => "mt-elst-item-order-suspect",
        "empty_edit" => "mt-empty-edit",
        "first_pts_outside_media" => "mt-first-pts-outside-media",
        "duration_unknown" => "mt-duration-unknown",
        "tfdt_regression" => "mt-tfdt-regression",
        "zero_duration_entry" => "mt-zero-duration-entry",
        "dts_overflow_risk" => "mt-dts-overflow-risk",
        "dts_regression" => "mt-dts-regression",
        "timescale_suspect" => "mt-timescale-suspect",
        "vfr_detected" => "mt-vfr-detected",
        "priming_undeclared" => "mt-priming-undeclared",
        "start_trim" => "mt-start-trim",
        "priming_mismatch" => "mt-priming-mismatch",
        "no_roll_distance" => "mt-no-roll-distance",
        "no_edts_but_nonzero_start" => "mt-no-edts-but-nonzero-start",
        "unknown_codec_priming" => "mt-unknown-codec-priming",
        "matrix_not_orthogonal" => "mt-matrix-not-orthogonal",
        "rotation_dimension_conflict" => "mt-rotation-dimension-conflict",
        "sar_dar_conflict" => "mt-sar-dar-conflict",
        "colr_multi_instance" => "mt-colr-multi-instance",
        "hdr_metadata_missing" => "mt-hdr-metadata-missing",
        "hdr_range_suspect" => "mt-hdr-range-suspect",
        _ => "mt-gate",
    }
}

// ---------------------------------------------------------------- Python 语义助手

/// Python `int(value)`（None / 容器在 Python 里抛 TypeError）。
fn py_int(v: &JsonValue) -> Option<i128> {
    match v {
        JsonValue::Int(i) => Some(*i as i128),
        JsonValue::Bool(b) => Some(if *b { 1 } else { 0 }),
        JsonValue::Float(f) => Some(*f as i128),
        JsonValue::BigInt(s) => s.parse::<i128>().ok(),
        JsonValue::Str(s) => parse_int_str(s),
        _ => None,
    }
}

fn parse_int_str(raw: &str) -> Option<i128> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    let mut chars = s.chars().peekable();
    let mut sign: i128 = 1;
    match chars.peek() {
        Some('+') => {
            chars.next();
        }
        Some('-') => {
            sign = -1;
            chars.next();
        }
        _ => {}
    }
    let mut digits = String::new();
    let mut after_digit = false;
    for c in chars {
        if c == '_' {
            if !after_digit {
                return None;
            }
            after_digit = false;
            continue;
        }
        if c.is_ascii_digit() {
            digits.push(c);
            after_digit = true;
        } else {
            return None;
        }
    }
    if digits.is_empty() || !after_digit {
        return None;
    }
    digits.parse::<i128>().ok().map(|n| sign * n)
}

/// Python `isinstance(v, int)`（bool 是 int 的子类）。
fn as_int(v: &JsonValue) -> Option<i128> {
    match v {
        JsonValue::Int(i) => Some(*i as i128),
        JsonValue::Bool(b) => Some(if *b { 1 } else { 0 }),
        JsonValue::BigInt(s) => s.parse::<i128>().ok(),
        _ => None,
    }
}

/// `int(obj.get(key, default))`
fn get_int(obj: &JsonValue, key: &str, default: i128) -> i128 {
    match obj.get(key) {
        Some(v) => py_int(v).unwrap_or(default),
        None => default,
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

fn get_or_str(obj: &JsonValue, key: &str, default: &str) -> JsonValue {
    match obj.get(key) {
        Some(v) => v.clone(),
        None => JsonValue::Str(default.to_string()),
    }
}

fn truthy_opt(v: Option<&JsonValue>) -> bool {
    v.map(|x| x.truthy()).unwrap_or(false)
}

/// `x or []` 的宽松版本：非数组一律当空（Python 里会 AttributeError / TypeError）。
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

fn py_str_default(v: Option<&JsonValue>, default: &str) -> String {
    match v {
        Some(x) => py_str(x),
        None => default.to_string(),
    }
}

/// `"%d" % value`
fn py_d(v: &JsonValue) -> String {
    match v {
        JsonValue::Int(i) => i.to_string(),
        JsonValue::Bool(b) => if *b { "1" } else { "0" }.to_string(),
        JsonValue::BigInt(s) => s.clone(),
        JsonValue::Float(f) => (*f as i128).to_string(),
        other => py_str(other),
    }
}

/// Python `v == <int>`（bool / float 按数值比较）
fn num_eq_int(v: Option<&JsonValue>, target: i128) -> bool {
    match v {
        Some(JsonValue::Int(i)) => *i as i128 == target,
        Some(JsonValue::Bool(b)) => (if *b { 1 } else { 0 }) == target,
        Some(JsonValue::Float(f)) => *f == target as f64,
        Some(JsonValue::BigInt(s)) => s.parse::<i128>().map(|n| n == target).unwrap_or(false),
        _ => false,
    }
}

fn py_floordiv(a: i128, b: i128) -> i128 {
    let q = a / b;
    if a % b != 0 && ((a < 0) != (b < 0)) {
        q - 1
    } else {
        q
    }
}

/// `(facts.get("movie") or {}).get("tracks") or []`
fn tracks_of(facts: &JsonValue) -> &[JsonValue] {
    match facts.get("movie") {
        Some(m) if m.truthy() => arr(m.get("tracks")),
        _ => &[],
    }
}

// ---------------------------------------------------------------- finding

struct Finding {
    code: &'static str,
    status: &'static str,
    module: &'static str,
    message: String,
    values: Vec<JsonValue>,
    delta: JsonValue,
    offset: JsonValue,
    path: JsonValue,
}

fn mk(code: &'static str, status: &'static str, message: String, module: &'static str) -> Finding {
    Finding {
        code,
        status,
        module,
        message,
        values: Vec::new(),
        delta: JsonValue::Null,
        offset: JsonValue::Null,
        path: JsonValue::Str(String::new()),
    }
}

impl Finding {
    fn values(mut self, values: Vec<JsonValue>) -> Finding {
        self.values = values;
        self
    }
    fn delta(mut self, delta: i128) -> Finding {
        self.delta = json_int(delta);
        self
    }
    fn offset(mut self, offset: JsonValue) -> Finding {
        self.offset = offset;
        self
    }
    fn path(mut self, path: JsonValue) -> Finding {
        self.path = path;
        self
    }
}

fn nv(name: &str, value: JsonValue) -> JsonValue {
    JsonValue::obj(vec![("name", JsonValue::str(name)), ("value", value)])
}

// ================================================================== M1 结构
fn audit_structure(facts: &JsonValue) -> Result<Vec<Finding>, OrganError> {
    let mut findings: Vec<Finding> = Vec::new();
    for anomaly in arr(facts.get("anomalies")) {
        let kind = anomaly.get("kind").and_then(|k| k.as_str());
        if kind == Some("too_small_size") {
            findings.push(
                mk(
                    "too_small_size",
                    STATUS_FAIL,
                    format!(
                        "box {} 声明 size {}（< 8 字节最小头）",
                        py_repr_opt(anomaly.get("box_type")),
                        py_str_opt(anomaly.get("declared"))
                    ),
                    "M1",
                )
                .values(vec![nv("declared_size", get_or_null(anomaly, "declared"))])
                .offset(get_or_null(anomaly, "offset"))
                .path(get_or_str(anomaly, "parent_path", "")),
            );
        } else if kind == Some("max_depth") {
            findings.push(
                mk(
                    "max_depth_exceeded",
                    STATUS_FAIL,
                    format!(
                        "盒子嵌套达到深度 {}（上限 {}）",
                        py_str_opt(anomaly.get("depth")),
                        py_str_default(anomaly.get("max_depth"), "32")
                    ),
                    "M1",
                )
                .values(vec![nv("observed_depth", get_or_null(anomaly, "depth"))])
                .offset(get_or_null(anomaly, "offset")),
            );
        }
    }

    let file_size = facts.get("file_size").and_then(as_int);
    let boxes: &[JsonValue] = match facts.get("boxes") {
        None | Some(JsonValue::Null) => &[],
        Some(JsonValue::Array(items)) => items,
        Some(other) if other.truthy() => {
            return Err(OrganError::value_error("facts.boxes 的每一项必须是对象"));
        }
        _ => &[],
    };
    let mut mdats: Vec<(i128, i128)> = Vec::new();
    for boxv in boxes {
        if boxv.as_object().is_none() {
            return Err(OrganError::value_error("facts.boxes 的每一项必须是对象"));
        }
        let offset = boxv.get("offset").and_then(as_int);
        let size = boxv.get("size").and_then(as_int);
        let (offset, size) = match (offset, size) {
            (Some(o), Some(s)) => (o, s),
            _ => return Err(OrganError::value_error("box.offset / box.size 必须是整数")),
        };
        let box_type = boxv.get("type");
        let is_mdat = box_type.and_then(|t| t.as_str()) == Some("mdat");
        if is_mdat {
            mdats.push((offset, size));
        }
        if is_mdat
            && num_eq_int(boxv.get("depth"), 1)
            && file_size.map(|fs| offset + size > fs).unwrap_or(false)
        {
            let fs = file_size.expect("checked above");
            findings.push(
                mk(
                    "truncated_mdat",
                    STATUS_FAIL,
                    format!(
                        "顶层 mdat 声明长度越过文件尾（需要 {} 字节，实际 {}）",
                        size,
                        fs - offset
                    ),
                    "M1",
                )
                .values(vec![nv("declared_size", json_int(size))])
                .delta(offset + size - fs)
                .offset(json_int(offset))
                .path(get_or_str(boxv, "path", "mdat")),
            );
            continue;
        }
        if let Some(parent_end) = boxv.get("parent_end").and_then(as_int) {
            if offset + size > parent_end {
                let path = match boxv.get("path") {
                    Some(v) => v.clone(),
                    None => get_or_str(boxv, "type", ""),
                };
                findings.push(
                    mk(
                        "child_overruns_parent",
                        STATUS_FAIL,
                        format!(
                            "子盒 {} 越过父盒末端（父末端 {}，子末端 {}）",
                            py_repr_opt(box_type),
                            parent_end,
                            offset + size
                        ),
                        "M1",
                    )
                    .values(vec![nv("child_end", json_int(offset + size))])
                    .delta(offset + size - parent_end)
                    .offset(json_int(offset))
                    .path(path),
                );
            }
        }
    }

    let moov_count = match facts.get("moov_count") {
        None => 0,
        Some(v) => py_int(v).unwrap_or(0),
    };
    if moov_count > 1 {
        findings.push(mk(
            "duplicate_moov",
            STATUS_FAIL,
            format!("文件出现 {} 个 moov", moov_count),
            "M1",
        ));
    } else if mdats.len() > 1 {
        findings.push(mk(
            "duplicate_mdat",
            STATUS_FAIL,
            format!("文件出现 {} 个 mdat", mdats.len()),
            "M1",
        ));
    } else {
        let stco: &[JsonValue] = match facts.get("stco") {
            None | Some(JsonValue::Null) => &[],
            Some(JsonValue::Array(items)) => items,
            Some(other) if other.truthy() => {
                return Err(OrganError::value_error("facts.stco 的每一项必须是整数"));
            }
            _ => &[],
        };
        for off_v in stco {
            let offset = match as_int(off_v) {
                Some(n) => n,
                None => return Err(OrganError::value_error("facts.stco 的每一项必须是整数")),
            };
            if !mdats
                .iter()
                .any(|(o, sz)| *o <= offset && offset < *o + *sz)
            {
                findings.push(
                    mk(
                        "stco_out_of_mdat",
                        STATUS_FAIL,
                        format!("stco 偏移 {} 不在任何 mdat 内", offset),
                        "M1",
                    )
                    .values(vec![nv("chunk_offset", json_int(offset))])
                    .offset(json_int(offset)),
                );
                break;
            }
        }
    }

    let empty_ftyp = JsonValue::Object(Vec::new());
    let ftyp: &JsonValue = match facts.get("ftyp") {
        Some(v) if v.truthy() => v,
        _ => &empty_ftyp,
    };
    let major = ftyp.get("major");
    let brands = arr(ftyp.get("compatible_brands"));
    if let Some(m) = major.and_then(|x| x.as_str()) {
        let generic = brands.iter().any(|b| {
            matches!(
                b.as_str(),
                Some("isom") | Some("iso2") | Some("mp41") | Some("mp42")
            )
        });
        if is_codec_brand(m) && !generic {
            findings.push(
                mk(
                    "ftyp_brand_mismatch",
                    STATUS_FAIL,
                    format!(
                        "major_brand={} 是编码品牌，但兼容品牌里没有通用容器品牌",
                        py_repr_str(m)
                    ),
                    "M1",
                )
                .values(vec![nv("major_brand", JsonValue::str(m))]),
            );
        }
    }
    Ok(findings)
}

// ================================================================== M2 时长
fn movie_ticks(track: &JsonValue, movie_timescale: i128) -> i128 {
    if !truthy_opt(track.get("timescale")) || movie_timescale == 0 {
        return 0;
    }
    let duration = get_int(track, "duration", 0);
    let timescale = get_int(track, "timescale", 0);
    py_floordiv(duration * movie_timescale, timescale)
}

fn presentation_ticks(track: &JsonValue, movie_timescale: i128) -> i128 {
    let mut values = vec![
        get_int(track, "tkhd_duration", 0),
        movie_ticks(track, movie_timescale),
    ];
    let elst = arr(track.get("elst"));
    if !elst.is_empty() {
        let mut total: i128 = 0;
        for item in elst {
            total += get_int(item, "segment_duration", 0);
        }
        values.push(total);
    }
    *values.iter().max().expect("non-empty")
}

fn elst_intervals(track: &JsonValue) -> Vec<(i128, i128, i128, i128)> {
    let mut intervals = Vec::new();
    let mut start: i128 = 0;
    for item in arr(track.get("elst")) {
        let seg = get_int(item, "segment_duration", 0);
        let media = get_int(item, "media_time", 0);
        if media >= 0 {
            intervals.push((start, start + seg, media, media + seg));
        }
        start += seg;
    }
    intervals
}

fn audit_duration(facts: &JsonValue) -> Result<Vec<Finding>, OrganError> {
    let movie = match facts.get("movie") {
        Some(m) if m.as_object().is_some() => m,
        _ => return Err(OrganError::value_error("facts.movie 必须是对象")),
    };
    let tracks = arr(movie.get("tracks"));
    let duration = get_int(movie, "duration", 0);
    let movie_timescale = get_int(movie, "timescale", 0);
    let mut findings: Vec<Finding> = Vec::new();

    let has_samples = tracks.iter().any(|track| {
        truthy_opt(track.get("stts"))
            || (!truthy_opt(track.get("stts")) && truthy_opt(track.get("fragments")))
    });
    if duration == 0 && !has_samples {
        findings.push(mk(
            "duration_unknown",
            STATUS_GRAY,
            "mvhd.duration=0 且没有可推导样本时长".to_string(),
            "M2",
        ));
        return Ok(findings);
    }
    let presentation = tracks
        .iter()
        .map(|t| presentation_ticks(t, movie_timescale))
        .max()
        .unwrap_or(0);
    if !tracks.is_empty() && (duration - presentation).abs() > TICK_TOLERANCE {
        findings.push(
            mk(
                "duration_mismatch",
                STATUS_FAIL,
                format!(
                    "mvhd.duration {} 与放映时长 {} 相差 {} tick（容差 {}）",
                    duration,
                    presentation,
                    (duration - presentation).abs(),
                    TICK_TOLERANCE
                ),
                "M2",
            )
            .values(vec![
                nv("mvhd_duration", json_int(duration)),
                nv("presentation", json_int(presentation)),
            ])
            .delta(duration - presentation),
        );
    }
    for track in tracks {
        edit_rules(&mut findings, track, movie_timescale);
    }
    Ok(findings)
}

fn edit_rules(findings: &mut Vec<Finding>, track: &JsonValue, movie_timescale: i128) {
    let elst = arr(track.get("elst"));
    if elst.is_empty() {
        return;
    }
    let mut seen_media = false;
    for (index, item) in elst.iter().enumerate() {
        let rate = get_int(item, "rate", RATE_ONE);
        if rate != RATE_ONE {
            findings.push(
                mk(
                    "elst_item_rate_not_one",
                    STATUS_FAIL,
                    format!("elst 第 {} 条 media_rate={}（16.16）≠ 1.0", index, rate),
                    "M2",
                )
                .values(vec![
                    nv("elst_item", json_int(index as i128)),
                    nv("media_rate", json_int(rate)),
                ])
                .delta(rate - RATE_ONE),
            );
        }
        let media = get_int(item, "media_time", 0);
        let seg = get_int(item, "segment_duration", 0);
        if media < 0 {
            if seen_media || seg == 0 {
                let why = if seen_media {
                    "空 edit 出现在媒体段之后"
                } else {
                    "空 edit 的 segment_duration 为 0"
                };
                findings.push(
                    mk(
                        "empty_edit",
                        STATUS_FAIL,
                        format!("空 edit（media_time=-1）：{}", why),
                        "M2",
                    )
                    .values(vec![
                        nv("elst_item", json_int(index as i128)),
                        nv("segment_duration", json_int(seg)),
                    ])
                    .delta(seg),
                );
            }
        } else {
            seen_media = true;
        }
    }
    let intervals = elst_intervals(track);
    let first_pts_v = match track.get("first_pts") {
        None | Some(JsonValue::Null) => return,
        Some(v) => v,
    };
    if intervals.is_empty() {
        return;
    }
    if !elst.iter().any(|item| get_int(item, "media_time", 0) >= 0) {
        return;
    }
    let first_pts = match py_int(first_pts_v) {
        Some(n) => n,
        None => return,
    };
    for (index, (_lo, _hi, media_lo, media_hi)) in intervals.iter().enumerate() {
        if index == 0 {
            continue;
        }
        if *media_lo <= first_pts && first_pts < *media_hi {
            findings.push(
                mk(
                    "elst_item_order_suspect",
                    STATUS_FAIL,
                    format!("首帧 PTS {} 落在第 {} 段而非首个媒体段", first_pts, index),
                    "M2",
                )
                .values(vec![
                    nv("first_pts", first_pts_v.clone()),
                    nv("containing_item", json_int(index as i128)),
                ])
                .delta(index as i128),
            );
            return;
        }
    }
    let span: i128 = intervals.iter().map(|(lo, hi, _, _)| hi - lo).sum();
    let media_duration = get_int(track, "duration", 0);
    let timescale = match track.get("timescale") {
        Some(v) if v.truthy() => py_int(v).unwrap_or(1),
        _ => 1,
    };
    let media_movie = py_floordiv(media_duration * movie_timescale, timescale);
    if (span - media_movie).abs() <= TICK_TOLERANCE {
        return;
    }
    if !intervals
        .iter()
        .any(|(_, _, media_lo, media_hi)| *media_lo <= first_pts && first_pts < *media_hi)
    {
        let lo = intervals[0].2;
        let hi = intervals[0].3;
        let delta = if first_pts < lo {
            lo - first_pts
        } else {
            first_pts - hi + 1
        };
        findings.push(
            mk(
                "first_pts_outside_media",
                STATUS_FAIL,
                format!(
                    "首帧 PTS {} 不在任何编辑媒体区间内（期望 [{},{})）",
                    first_pts, lo, hi
                ),
                "M2",
            )
            .values(vec![
                nv("first_pts", first_pts_v.clone()),
                nv("media_start", json_int(lo)),
            ])
            .delta(delta),
        );
    }
}

// ================================================================== M3 时间戳
fn audit_timestamps(facts: &JsonValue) -> Vec<Finding> {
    let mut findings: Vec<Finding> = Vec::new();
    for track in tracks_of(facts) {
        let entries = arr(track.get("stts"));
        let mut cum: i128 = 0;
        let mut overflowed = false;
        let nominal = entries
            .iter()
            .filter_map(|item| item.get_idx(1).and_then(py_int))
            .find(|delta| *delta != 0)
            .unwrap_or(0);
        for (index, entry) in entries.iter().enumerate() {
            let count = entry.get_idx(0).and_then(py_int).unwrap_or(0);
            let delta = entry.get_idx(1).and_then(py_int).unwrap_or(0);
            let end = cum + count * delta;
            if end > STTS_WIDTH_MAX {
                findings.push(
                    mk(
                        "dts_overflow_risk",
                        STATUS_FAIL,
                        format!(
                            "stts 第 {} 条累计 DTS {} 越过 32 位上限 {}",
                            index, end, STTS_WIDTH_MAX
                        ),
                        "M3",
                    )
                    .values(vec![nv("cumulative_dts", json_int(end))])
                    .delta(end - STTS_WIDTH_MAX),
                );
                overflowed = true;
                break;
            }
            if delta == 0 {
                findings.push(
                    mk(
                        "zero_duration_entry",
                        STATUS_FAIL,
                        format!(
                            "stts 第 {} 条声明 duration=0（{} 个样本落在同一时刻）",
                            index, count
                        ),
                        "M3",
                    )
                    .values(vec![
                        nv("samples", json_int(count)),
                        nv("nominal", json_int(nominal)),
                    ])
                    .delta(nominal),
                );
            }
            cum = end;
        }
        if entries.len() > 1 {
            findings.push(mk(
                "vfr_detected",
                STATUS_GRAY,
                format!("stts 有 {} 条，恒帧率推断不可用", entries.len()),
                "M3",
            ));
        }
        if let Some(timescale) = track.get("timescale").and_then(as_int) {
            if timescale > 0 && timescale < TIMESCALE_SUSPECT_BELOW && !overflowed {
                findings.push(mk(
                    "timescale_suspect",
                    STATUS_GRAY,
                    format!(
                        "mdhd.timescale {} 低于精度下限 {}（溢出风险前兆）",
                        timescale, TIMESCALE_SUSPECT_BELOW
                    ),
                    "M3",
                ));
            }
        }
        let mut previous: Option<i128> = None;
        for fragment in arr(track.get("fragments")) {
            let tfdt = get_int(fragment, "tfdt", 0);
            if let Some(prev) = previous {
                if tfdt < prev - DTS_REGRESSION_TOLERANCE {
                    findings.push(
                        mk(
                            "tfdt_regression",
                            STATUS_FAIL,
                            format!(
                                "分片 #{} 的 tfdt {} 回退到 {} 之前",
                                py_str_default(fragment.get("index"), "None"),
                                tfdt,
                                prev
                            ),
                            "M3",
                        )
                        .values(vec![
                            nv("tfdt", json_int(tfdt)),
                            nv("previous", json_int(prev)),
                        ])
                        .delta(prev - tfdt),
                    );
                }
            }
            if !truthy_opt(fragment.get("version"))
                && tfdt + get_int(fragment, "duration", 0) > TFDT_V0_WIDTH_MAX
            {
                findings.push(mk(
                    "dts_overflow_risk",
                    STATUS_FAIL,
                    "tfdt v0 与分片时长越过 32 位上限".to_string(),
                    "M3",
                ));
            }
            previous = Some(tfdt);
        }
    }
    findings
}

// ================================================================== M4 偏移
fn audit_offset(facts: &JsonValue) -> Vec<Finding> {
    let mut findings: Vec<Finding> = Vec::new();
    for track in tracks_of(facts) {
        let codec_v: JsonValue = match track.get("codec") {
            Some(v) => v.clone(),
            None => JsonValue::Str(String::new()),
        };
        let codec_s = codec_v.as_str();
        let expected: Option<i128> = match codec_s {
            Some(c) => known_priming(c),
            None => None,
        };
        let declared_v = match track.get("declared_priming") {
            None | Some(JsonValue::Null) => None,
            Some(v) => Some(v),
        };
        if codec_v.truthy() && expected.is_none() {
            findings.push(mk(
                "unknown_codec_priming",
                STATUS_GRAY,
                format!("编码 {} 的 priming 未知", codec_v.py_repr()),
                "M4",
            ));
        } else if let Some(exp) = expected {
            if declared_v.is_none() && exp > 0 && !truthy_opt(track.get("has_edts")) {
                findings.push(
                    mk(
                        "priming_undeclared",
                        STATUS_FAIL,
                        format!(
                            "{} 的 priming 应为 {}，但未声明且没有 edts",
                            py_str(&codec_v),
                            exp
                        ),
                        "M4",
                    )
                    .values(vec![nv("expected_priming", json_int(exp))]),
                );
            } else if let Some(dv) = declared_v {
                let d = py_int(dv);
                if d != Some(exp) {
                    findings.push(
                        mk(
                            "priming_mismatch",
                            STATUS_FAIL,
                            format!(
                                "{} 声明 priming {}，期望 {}",
                                py_str(&codec_v),
                                py_d(dv),
                                exp
                            ),
                            "M4",
                        )
                        .values(vec![
                            nv("declared", dv.clone()),
                            nv("expected", json_int(exp)),
                        ])
                        .delta(d.unwrap_or(0) - exp),
                    );
                }
            }
        }
        let elst = arr(track.get("elst"));
        if let Some(first_media) = elst.iter().find(|item| get_int(item, "media_time", 0) > 0) {
            let media_time = get_or_null(first_media, "media_time");
            findings.push(
                mk(
                    "start_trim",
                    STATUS_FAIL,
                    format!("编辑表从 media_time={} 开始（起点裁剪）", py_d(&media_time)),
                    "M4",
                )
                .values(vec![nv("media_time", media_time)]),
            );
        }
        if let Some(c) = codec_s {
            if is_roll_distance_codec(c)
                && matches!(track.get("roll_distance"), None | Some(JsonValue::Null))
            {
                findings.push(mk(
                    "no_roll_distance",
                    STATUS_GRAY,
                    format!("{} 没有 roll_distance", c),
                    "M4",
                ));
            }
        }
        let start_time = get_int(track, "start_time", 0);
        if start_time != 0 && !truthy_opt(track.get("has_edts")) {
            findings.push(mk(
                "no_edts_but_nonzero_start",
                STATUS_GRAY,
                format!("start_time={} 但没有 edts", start_time),
                "M4",
            ));
        }
    }
    findings
}

// ================================================================== M5 显示
fn dot(left: &[i128], right: &[i128]) -> i128 {
    left.iter().zip(right.iter()).map(|(a, b)| a * b).sum()
}

fn audit_display(facts: &JsonValue) -> Vec<Finding> {
    let mut findings: Vec<Finding> = Vec::new();
    for track in tracks_of(facts) {
        let display = match track.get("display") {
            Some(d) if d.as_object().is_some() => d,
            _ => continue,
        };
        if let Some(JsonValue::Array(matrix)) = display.get("matrix") {
            if matrix.len() == 9 {
                let values: Vec<i128> = matrix.iter().map(|m| py_int(m).unwrap_or(0)).collect();
                let row0 = &values[0..3];
                let row1 = &values[3..6];
                let product = dot(row0, row1);
                let norm0 = dot(row0, row0);
                if product.abs() > MATRIX_ORTHO_TOLERANCE * Q16_ONE
                    || (norm0 - Q16_ONE * Q16_ONE).abs() > MATRIX_ORTHO_TOLERANCE * Q16_ONE
                {
                    findings.push(
                        mk(
                            "matrix_not_orthogonal",
                            STATUS_FAIL,
                            format!("display matrix 非正交（点积 {}，范数 {}）", product, norm0),
                            "M5",
                        )
                        .values(vec![
                            nv("dot", json_int(product)),
                            nv("norm", json_int(norm0)),
                        ])
                        .delta(product),
                    );
                }
                let a = row0[0];
                let b = row0[1];
                let c = row1[0];
                let d = row1[1];
                let rotation = a.abs() < MATRIX_ORTHO_TOLERANCE
                    && d.abs() < MATRIX_ORTHO_TOLERANCE
                    && (b.abs() - Q16_ONE).abs() <= MATRIX_ORTHO_TOLERANCE
                    && (c.abs() - Q16_ONE).abs() <= MATRIX_ORTHO_TOLERANCE;
                if rotation {
                    let width = display.get("width").and_then(as_int);
                    let height = display.get("height").and_then(as_int);
                    if let (Some(w), Some(h)) = (width, height) {
                        let stored_w = display.get("stored_width");
                        let stored_h = display.get("stored_height");
                        let same = num_eq_int(stored_w, w) && num_eq_int(stored_h, h);
                        if same && w != h {
                            findings.push(
                                mk(
                                    "rotation_dimension_conflict",
                                    STATUS_FAIL,
                                    format!("±90° 旋转但呈现宽高未互换（{}x{}）", w, h),
                                    "M5",
                                )
                                .values(vec![nv("width", json_int(w)), nv("height", json_int(h))]),
                            );
                        }
                    }
                }
            }
        }
        if let Some(JsonValue::Array(sar)) = display.get("sar") {
            if sar.len() == 2 {
                let h = py_int(&sar[0]).unwrap_or(0);
                let v = py_int(&sar[1]).unwrap_or(0);
                if h <= 0 || v <= 0 {
                    findings.push(mk(
                        "sar_dar_conflict",
                        STATUS_FAIL,
                        format!("SAR {} 含非正数", JsonValue::Array(sar.clone()).py_repr()),
                        "M5",
                    ));
                }
            }
        }
        if truthy_opt(display.get("dar_conflict")) {
            findings.push(mk(
                "sar_dar_conflict",
                STATUS_FAIL,
                "SAR 与 DAR 不一致".to_string(),
                "M5",
            ));
        }
        let colr = arr(display.get("colr"));
        if colr.len() > 1 {
            let names: Vec<String> = colr
                .iter()
                .map(|item| py_str_default(item.get("type"), "?"))
                .collect();
            findings.push(
                mk(
                    "colr_multi_instance",
                    STATUS_FAIL,
                    format!("colr 出现 {} 次（{}）", colr.len(), names.join(", ")),
                    "M5",
                )
                .values(vec![nv("colr_count", json_int(colr.len() as i128))]),
            );
        }
        let hdr = truthy_opt(display.get("hdr"));
        if hdr && !truthy_opt(display.get("hdr_metadata")) {
            findings.push(mk(
                "hdr_metadata_missing",
                STATUS_GRAY,
                "HDR 标记存在但缺少 HDR 元数据".to_string(),
                "M5",
            ));
        }
        if hdr
            && display
                .get("hdr_range_ok")
                .map(|v| matches!(v, JsonValue::Bool(false)))
                .unwrap_or(false)
        {
            findings.push(mk(
                "hdr_range_suspect",
                STATUS_FAIL,
                "HDR 范围字段可疑".to_string(),
                "M5",
            ));
        }
    }
    findings
}

// ================================================================== 入口
fn audit(facts: &JsonValue, modules: &[JsonValue]) -> Result<Vec<Finding>, OrganError> {
    if facts.as_object().is_none() {
        return Err(OrganError::value_error("subject.facts 必须是对象"));
    }
    let selected: Vec<String> = if modules.is_empty() {
        MODULES.iter().map(|s| s.to_string()).collect()
    } else {
        for item in modules {
            if !item.as_str().map(|s| MODULES.contains(&s)).unwrap_or(false) {
                return Err(OrganError::value_error(
                    "subject.modules 必须是 M1..M5 的子集",
                ));
            }
        }
        modules
            .iter()
            .filter_map(|i| i.as_str().map(|s| s.to_string()))
            .collect()
    };
    let mut findings: Vec<Finding> = Vec::new();
    for module in MODULES {
        if !selected.iter().any(|s| s == module) {
            continue;
        }
        match module {
            "M1" => findings.extend(audit_structure(facts)?),
            "M2" => findings.extend(audit_duration(facts)?),
            "M3" => findings.extend(audit_timestamps(facts)),
            "M4" => findings.extend(audit_offset(facts)),
            _ => findings.extend(audit_display(facts)),
        }
    }
    Ok(findings)
}

fn emit(
    records: &mut Vec<Record>,
    basis: &Basis,
    rule_id: &str,
    verdict: &str,
    message: String,
    path: JsonValue,
    evidence: Vec<(String, JsonValue)>,
) -> Result<(), OrganError> {
    let rule = basis.rule_ref(rule_id)?;
    let suffix = if path.truthy() {
        py_str(&path)
    } else {
        "-".to_string()
    };
    let mut record = make_record(rule, verdict, &message, "", evidence);
    record.id = format!("{}@{}", record.key, suffix);
    record.extra = vec![("path".to_string(), path)];
    records.push(record);
    Ok(())
}

fn finding_records(
    records: &mut Vec<Record>,
    basis: &Basis,
    findings: &[Finding],
) -> Result<(), OrganError> {
    for (index, item) in findings.iter().enumerate() {
        let verdict = if item.status == "info" { INFO } else { WARN };
        let message = format!(
            "{}（{}/{}）：{}",
            item.code, item.status, item.module, item.message
        );
        let evidence = vec![
            ("code".to_string(), JsonValue::str(item.code)),
            ("status".to_string(), JsonValue::str(item.status)),
            ("module".to_string(), JsonValue::str(item.module)),
            ("values".to_string(), JsonValue::Array(item.values.clone())),
            ("delta".to_string(), item.delta.clone()),
            ("offset".to_string(), item.offset.clone()),
            ("path".to_string(), item.path.clone()),
        ];
        emit(
            records,
            basis,
            code_rule(item.code),
            verdict,
            message,
            JsonValue::Str(format!("findings[{}]", index)),
            evidence,
        )?;
    }
    Ok(())
}

fn summary(
    records: &mut Vec<Record>,
    basis: &Basis,
    findings: &[Finding],
) -> Result<(i128, i128), OrganError> {
    let fails = findings.iter().filter(|f| f.status == STATUS_FAIL).count() as i128;
    let grays = findings.iter().filter(|f| f.status == STATUS_GRAY).count() as i128;
    let exit_code = if fails > 0 {
        1
    } else if grays > 0 {
        2
    } else {
        0
    };
    let verdict = if fails > 0 {
        "fail"
    } else if grays > 0 {
        "inconclusive"
    } else {
        "pass"
    };
    let evidence = vec![
        ("fail".to_string(), json_int(fails)),
        ("gray".to_string(), json_int(grays)),
        ("total".to_string(), json_int(findings.len() as i128)),
        ("verdict".to_string(), JsonValue::str(verdict)),
        ("source_exit_code".to_string(), json_int(exit_code)),
    ];
    emit(
        records,
        basis,
        "mt-summary",
        INFO,
        format!(
            "fail={} gray={} → {}（旧仓退出码 {}）",
            fails, grays, verdict, exit_code
        ),
        JsonValue::str("summary"),
        evidence,
    )?;
    Ok((fails, grays))
}

fn gate(
    records: &mut Vec<Record>,
    basis: &Basis,
    fails: i128,
    grays: i128,
) -> Result<(), OrganError> {
    if fails == 0 && grays == 0 {
        return Ok(());
    }
    let source_exit = if fails != 0 { 1 } else { 2 };
    let evidence = vec![
        ("fail".to_string(), json_int(fails)),
        ("gray".to_string(), json_int(grays)),
        ("source_exit_code".to_string(), json_int(source_exit)),
    ];
    emit(
        records,
        basis,
        "mt-gate",
        ERROR,
        format!(
            "阻断：fail={} gray={}（旧仓退出码 {} 映射为 1）",
            fails, grays, source_exit
        ),
        JsonValue::str("gate"),
        evidence,
    )
}

pub fn evaluate(subject: &JsonValue, basis: &Basis) -> Result<Vec<Record>, OrganError> {
    let mode: JsonValue = match subject.get("mode") {
        Some(v) => v.clone(),
        None => JsonValue::Str("audit".to_string()),
    };
    if mode.as_str() != Some("audit") {
        return Err(OrganError::value_error(format!(
            "subject.mode 必须是 audit（收到 {}）",
            mode.py_repr()
        )));
    }
    let facts = match subject.get("facts") {
        Some(v) if v.as_object().is_some() => v,
        _ => return Err(OrganError::value_error("subject.facts 必须是对象")),
    };
    let modules: Vec<JsonValue> = match subject.get("modules") {
        None | Some(JsonValue::Null) => Vec::new(),
        Some(JsonValue::Array(items)) => {
            for item in items {
                if !item.as_str().map(|s| MODULES.contains(&s)).unwrap_or(false) {
                    return Err(OrganError::value_error(
                        "subject.modules 必须是 M1..M5 的子集",
                    ));
                }
            }
            items.clone()
        }
        Some(_) => {
            return Err(OrganError::value_error(
                "subject.modules 必须是 M1..M5 的子集",
            ))
        }
    };
    let findings = audit(facts, &modules)?;
    let mut records: Vec<Record> = Vec::new();
    finding_records(&mut records, basis, &findings)?;
    let (fails, grays) = summary(&mut records, basis, &findings)?;
    gate(&mut records, basis, fails, grays)?;
    Ok(records)
}
