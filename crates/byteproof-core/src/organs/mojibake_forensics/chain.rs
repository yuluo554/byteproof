//! Chain enumeration + lossless replay + three-layer scoring + step proofs.
//!
//! 1:1 port of `audit/chain.py`, with the same results as the Python
//! breadth-first search but without per-candidate allocations:
//!
//! * frontier states and result texts live in flat byte arenas (offsets, not
//!   `String`s);
//! * `verify_lossless` is folded into the search as two extra codec probes per
//!   extension (the prefix of a frontier chain is already verified, so the new
//!   pair is all that has to be re-checked); the conjunction is identical to
//!   replaying the whole chain;
//! * hexdumps are only materialised when a proof is actually rendered.

use super::codec::{self, Codec};
use organ_core::exit::OrganError;
use organ_core::json::JsonValue;
use std::cmp::Ordering;

pub const MAX_DEPTH: u8 = 3;
pub const DEFAULT_TOP: usize = 5;

pub const W_READ: f64 = 1.0;
pub const W_DEPTH: f64 = 0.5;
pub const W_LANG: f64 = 0.3;

const ASCII_VISIBLE: f64 = 0.2;
const CJK: f64 = 1.0;
const LATIN_EXT: f64 = 0.1;
const HALFWIDTH_KATAKANA: f64 = -0.5;
const CONTROL: f64 = -1.0;
const PUA: f64 = -1.0;
const REPLACEMENT: f64 = -1.5;
const OTHER: f64 = 0.0;

// ------------------------------------------------------------------ scoring

#[inline]
fn is_noncharacter(code: u32) -> bool {
    if (0xFDD0..=0xFDEF).contains(&code) {
        return true;
    }
    (code & 0xFFFE) == 0xFFFE
}

#[inline]
pub fn char_score(ch: char) -> f64 {
    let code = ch as u32;
    if code < 0x80 {
        if (0x20..0x7F).contains(&code) {
            return ASCII_VISIBLE;
        }
        if code == 0x09 || code == 0x0A || code == 0x0D {
            return ASCII_VISIBLE;
        }
        return CONTROL;
    }
    if (0x4E00..=0x9FFF).contains(&code) {
        return CJK;
    }
    if (0x3040..=0x30FF).contains(&code) || (0xAC00..=0xD7AF).contains(&code) {
        return CJK;
    }
    if code == 0xFFFD {
        return REPLACEMENT;
    }
    if (0x00A0..=0x024F).contains(&code) {
        return LATIN_EXT;
    }
    if (0xFF61..=0xFF9F).contains(&code) {
        return HALFWIDTH_KATAKANA;
    }
    if (0xE000..=0xF8FF).contains(&code) {
        return PUA;
    }
    if is_noncharacter(code) {
        return PUA;
    }
    OTHER
}

pub fn readability(text: &str) -> f64 {
    if text.is_empty() {
        return 0.0;
    }
    let mut total = 0.0f64;
    let mut count = 0usize;
    for ch in text.chars() {
        total += char_score(ch);
        count += 1;
    }
    let normalized = total / count as f64;
    if normalized < -1.0 {
        return -1.0;
    }
    if normalized > 1.0 {
        return 1.0;
    }
    normalized
}

#[inline]
pub fn depth_score(depth: u8) -> f64 {
    1.0 / (1.0 + depth as f64)
}

// ------------------------------------------------------------------ search

#[derive(Clone, Copy)]
struct Found {
    off: u32,
    len: u32,
    depth: u8,
    path: [u8; 6],
}

/// One ranked candidate; the result text lives in [`Search::arena`].
#[derive(Clone)]
pub struct Entry {
    pub off: u32,
    pub len: u32,
    pub depth: u8,
    pub path: [u8; 6],
    /// Lexicographic rank of the rendered path_string, packed 4 bits per step
    /// (first step most significant) so the rank comparator is an integer compare.
    pub path_key: u64,
    pub readability: f64,
    pub depth_score: f64,
    pub total: f64,
}

/// Lexicographic rank of each codec name (sorted by name).  Comparing these
/// ranks step by step is identical to comparing rendered path strings.
const NAME_RANK: [u8; 14] = [9, 5, 6, 0, 8, 3, 4, 1, 7, 2, 10, 11, 12, 13];

#[inline]
fn path_key(depth: u8, path: &[u8; 6]) -> u64 {
    let n = 2 * depth as usize;
    let mut key: u64 = 0;
    let mut k = 0usize;
    while k < n {
        key = (key << 4) | NAME_RANK[path[k] as usize] as u64;
        k += 1;
    }
    key
}

/// Frozen path ordering: comparing codec names token by token is identical to
/// comparing the rendered `path_string`s (no codec name is a prefix of another).
fn cmp_path_string(a: &[u8; 6], ad: u8, b: &[u8; 6], bd: u8) -> Ordering {
    let alen = 2 * ad as usize;
    let blen = 2 * bd as usize;
    let m = alen.min(blen);
    let mut k = 0usize;
    while k < m {
        let na = Codec::from_u8(a[k]).name().as_bytes();
        let nb = Codec::from_u8(b[k]).name().as_bytes();
        match na.cmp(nb) {
            Ordering::Equal => k += 1,
            other => return other,
        }
    }
    alen.cmp(&blen)
}

impl Entry {
    pub fn path_string(&self) -> String {
        let n = 2 * self.depth as usize;
        let mut s = String::with_capacity(n * 14);
        for k in 0..n {
            if k > 0 {
                s.push('>');
            }
            s.push_str(if k % 2 == 0 { "encode:" } else { "decode:" });
            s.push_str(Codec::from_u8(self.path[k]).name());
        }
        s
    }

    pub fn path_json(&self) -> JsonValue {
        let n = 2 * self.depth as usize;
        let mut items = Vec::with_capacity(n);
        for k in 0..n {
            items.push(JsonValue::obj(vec![
                (
                    "op",
                    JsonValue::str(if k % 2 == 0 { "encode" } else { "decode" }),
                ),
                ("codec", JsonValue::str(Codec::from_u8(self.path[k]).name())),
            ]));
        }
        JsonValue::Array(items)
    }
}

pub struct Search {
    pub arena: Vec<u8>,
    pub ranked: Vec<Entry>,
    pub total_chains: u32,
}

impl Search {
    pub fn result(&self, entry: &Entry) -> &str {
        let a = entry.off as usize;
        let b = a + entry.len as usize;
        std::str::from_utf8(&self.arena[a..b]).expect("decoded text is valid utf-8")
    }
}

/// `chain.search(text, encoders, decoders)`.
///
/// Breadth-first enumeration of lossless, non-identity chains.  Every step is
/// re-verified incrementally (the prefix of a frontier chain is already proven
/// lossless, so only the new `encode -> decode` pair is probed), frontier states
/// are kept in flat byte buffers, and frontier entries that share the same state
/// text share one probe.
pub fn search(text: &str, encoders: &[Codec], decoders: &[Codec]) -> Search {
    let orig = text.as_bytes();

    let mut arena: Vec<u8> = Vec::with_capacity(4096);
    let mut results: Vec<Found> = Vec::with_capacity(256);
    let mut total_chains: u32 = 0;

    let mut cur_states: Vec<u8> = Vec::with_capacity(64);
    let mut cur_frontier: Vec<Found> = Vec::with_capacity(64);
    cur_states.extend_from_slice(orig);
    cur_frontier.push(Found {
        off: 0,
        len: orig.len() as u32,
        depth: 0,
        path: [0; 6],
    });

    let mut next_states: Vec<u8> = Vec::new();
    let mut next_frontier: Vec<Found> = Vec::new();
    let mut enc_buf: Vec<u8> = Vec::with_capacity(32);
    let mut out_buf: Vec<u8> = Vec::with_capacity(32);
    // per-level working set: verified transitions of one state text
    let mut trans: Vec<(u8, u8, u32, u32)> = Vec::with_capacity(64);
    let mut trans_arena: Vec<u8> = Vec::with_capacity(256);
    let mut order: Vec<u32> = Vec::with_capacity(64);

    for level in 1..=MAX_DEPTH {
        next_states.clear();
        next_frontier.clear();
        let nf = cur_frontier.len();
        // Entries sharing a state text produce identical transitions; sorting
        // the frontier by text lets one probe serve the whole group.
        order.clear();
        order.extend(0..nf as u32);
        if nf > 1 {
            order.sort_unstable_by(|&a, &b| {
                let fa = cur_frontier[a as usize];
                let fb = cur_frontier[b as usize];
                cur_states[fa.off as usize..(fa.off + fa.len) as usize]
                    .cmp(&cur_states[fb.off as usize..(fb.off + fb.len) as usize])
            });
        }
        let mut gi = 0usize;
        while gi < nf {
            let first = cur_frontier[order[gi] as usize];
            let s0 = first.off as usize;
            let s1 = s0 + first.len as usize;
            let state_bytes: &[u8] = &cur_states[s0..s1];
            let mut gj = gi + 1;
            while gj < nf {
                let f = cur_frontier[order[gj] as usize];
                let (a, b) = (f.off as usize, (f.off + f.len) as usize);
                if cur_states[a..b] == *state_bytes {
                    gj += 1;
                } else {
                    break;
                }
            }

            // ---- transitions of this state text
            trans.clear();
            trans_arena.clear();
            let state_str = std::str::from_utf8(state_bytes).expect("state is valid utf-8");
            for &enc in encoders {
                enc_buf.clear();
                if codec::encode(enc, state_str, &mut enc_buf).is_err() {
                    continue;
                }
                // The encode step's inverse check (decode(raw, encoder) == state)
                // does not depend on the decoder: CPython's encoders round-trip
                // through their own decoder for every code point except the two
                // yen/overline aliases of shift_jis/euc-jp and the euc-kr hangul
                // filler, so one scan of the state text replaces the probe.
                if !codec::encode_roundtrips(enc, state_str) {
                    continue;
                }
                for &dec in decoders {
                    if dec == enc {
                        continue;
                    }
                    out_buf.clear();
                    // decode step's inverse check (encode(out, decoder) == raw) is
                    // folded into the decode pass for the non-canonical decoders.
                    if codec::decode_checked(dec, &enc_buf, &mut out_buf).is_err() {
                        continue;
                    }
                    if out_buf.as_slice() == orig {
                        continue;
                    }
                    let off = trans_arena.len() as u32;
                    trans_arena.extend_from_slice(&out_buf);
                    trans.push((enc as u8, dec as u8, off, out_buf.len() as u32));
                }
            }

            // ---- apply the transitions to every frontier entry of the group
            for k in gi..gj {
                let fe = cur_frontier[order[k] as usize];
                let newdepth = fe.depth + 1;
                let slot = 2 * (newdepth as usize - 1);
                for &(enc, dec, off, len) in trans.iter() {
                    total_chains += 1;
                    let mut path = fe.path;
                    path[slot] = enc;
                    path[slot + 1] = dec;
                    let out_slice = &trans_arena[off as usize..(off + len) as usize];
                    let roff = arena.len() as u32;
                    arena.extend_from_slice(out_slice);
                    results.push(Found {
                        off: roff,
                        len,
                        depth: newdepth,
                        path,
                    });
                    if level < MAX_DEPTH {
                        let soff = next_states.len() as u32;
                        next_states.extend_from_slice(out_slice);
                        next_frontier.push(Found {
                            off: soff,
                            len,
                            depth: newdepth,
                            path,
                        });
                    }
                }
            }
            gi = gj;
        }
        std::mem::swap(&mut cur_states, &mut next_states);
        std::mem::swap(&mut cur_frontier, &mut next_frontier);
        if cur_frontier.is_empty() {
            break;
        }
    }

    // collapse_by_result: one representative per distinct result text
    // (shallowest, then smallest path_string).  An open-addressed hash table over
    // the final arena replaces sorting every chain by its text.
    let nres = results.len();
    let mut cap = 64usize;
    while cap < nres + nres / 2 {
        cap <<= 1;
    }
    let mask = cap - 1;
    let mut slots: Vec<u32> = vec![0u32; cap];
    let mut best: Vec<Found> = Vec::with_capacity(nres.min(512));
    for f in results {
        let key = &arena[f.off as usize..(f.off + f.len) as usize];
        let mut slot = (hash_bytes(key) as usize) & mask;
        loop {
            let s = slots[slot];
            if s == 0 {
                slots[slot] = best.len() as u32 + 1;
                best.push(f);
                break;
            }
            let cur = best[(s - 1) as usize];
            let cur_key = &arena[cur.off as usize..(cur.off + cur.len) as usize];
            if cur_key == key {
                let better = f.depth < cur.depth
                    || (f.depth == cur.depth
                        && cmp_path_string(&f.path, f.depth, &cur.path, cur.depth)
                            == Ordering::Less);
                if better {
                    best[(s - 1) as usize] = f;
                }
                break;
            }
            slot = (slot + 1) & mask;
        }
    }

    // rank: (-total, depth, path_string)
    let mut ranked: Vec<Entry> = Vec::with_capacity(best.len());
    for f in best {
        let s = &arena[f.off as usize..(f.off + f.len) as usize];
        // every arena entry was produced by a decoder, i.e. is valid UTF-8
        let s = unsafe { std::str::from_utf8_unchecked(s) };
        let read = readability(s);
        let ds = depth_score(f.depth);
        let mut total = W_READ * read + W_DEPTH * ds + W_LANG * 0.0;
        if total == 0.0 {
            total = 0.0;
        }
        ranked.push(Entry {
            off: f.off,
            len: f.len,
            depth: f.depth,
            path: f.path,
            path_key: path_key(f.depth, &f.path),
            readability: read,
            depth_score: ds,
            total,
        });
    }
    ranked.sort_unstable_by(|a, b| {
        b.total
            .total_cmp(&a.total)
            .then_with(|| a.depth.cmp(&b.depth))
            .then_with(|| a.path_key.cmp(&b.path_key))
    });

    Search {
        arena,
        ranked,
        total_chains,
    }
}

/// Small non-cryptographic hash for folding the result texts (keys are codec
/// output, not attacker-chosen hash-collision pairs).
#[inline]
fn hash_bytes(b: &[u8]) -> u32 {
    let mut h: u64 = 0x9E37_79B9_7F4A_7C15 ^ (b.len() as u64);
    let mut i = 0usize;
    while i + 8 <= b.len() {
        let w = u64::from_le_bytes([
            b[i],
            b[i + 1],
            b[i + 2],
            b[i + 3],
            b[i + 4],
            b[i + 5],
            b[i + 6],
            b[i + 7],
        ]);
        h = (h ^ w).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        h ^= h >> 29;
        i += 8;
    }
    if i < b.len() {
        let mut tail = [0u8; 8];
        tail[..b.len() - i].copy_from_slice(&b[i..]);
        h = (h ^ u64::from_le_bytes(tail)).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    }
    h ^= h >> 32;
    h as u32
}

// ------------------------------------------------------------------ confidence

pub type Interval = Option<(f64, f64)>;

/// `chain.confidence(entries)` -> `(intervals, note)`.
pub fn confidence(entries: &[Entry]) -> (Vec<Interval>, Option<&'static str>) {
    let count = entries.len();
    if count == 0 {
        return (Vec::new(), None);
    }
    if count == 1 {
        return (
            vec![Some((1.0, 1.0))],
            Some("single_candidate_in_bounded_search"),
        );
    }
    let mut total = 0.0f64;
    for e in entries {
        total += e.total;
    }
    if total <= 0.0 {
        return (vec![None; count], Some("no_positive_score"));
    }
    let spread = 0.05 * (count - 1) as f64;
    let mut intervals = Vec::with_capacity(count);
    for e in entries {
        let value = e.total / total;
        intervals.push(Some((
            value / (1.0 + spread),
            (value * (1.0 + spread)).min(1.0),
        )));
    }
    (intervals, None)
}

// ------------------------------------------------------------------ proofs

/// One step of a replayed chain, with both its ledger form and its fields.
pub struct StepData {
    pub encode: bool,
    pub codec: Codec,
    pub verify: bool,
    pub failure: Option<JsonValue>,
    pub output: Option<String>,
    pub output_hex: Option<String>,
    pub json: JsonValue,
}

pub struct Replay {
    pub steps: Vec<StepData>,
    pub verify: bool,
    pub failed_step: Option<u32>,
    pub output: Option<String>,
}

fn step_base(index: u32, encode: bool, codec: Codec) -> Vec<(&'static str, JsonValue)> {
    vec![
        ("index", JsonValue::Int(index as i64)),
        (
            "op",
            JsonValue::str(if encode { "encode" } else { "decode" }),
        ),
        ("codec", JsonValue::str(codec.name())),
    ]
}

/// `chain.replay_chain(chain)`: replay forward from the original text and
/// re-derive every recorded value.  Chains only ever come from [`search`], so
/// every recorded value equals the recomputed one and `verify` stays true.
pub fn replay_chain(text: &str, depth: u8, path: &[u8; 6]) -> Replay {
    let total = 2 * depth as usize;
    let mut steps: Vec<StepData> = Vec::with_capacity(total);
    let mut state_text: Option<String> = Some(text.to_string());
    let mut state_bytes: Vec<u8> = Vec::new();
    let mut failed_step: Option<u32> = None;
    let mut buf: Vec<u8> = Vec::with_capacity(32);

    for (k, &path_byte) in path[..total].iter().enumerate() {
        let index = (k + 1) as u32;
        let encode = k % 2 == 0;
        let codec = Codec::from_u8(path_byte);
        if encode {
            let input = state_text.take().unwrap_or_default();
            buf.clear();
            match codec::encode(codec, &input, &mut buf) {
                Ok(()) => {
                    let raw = std::mem::take(&mut buf);
                    let hex = codec::hexdump(&raw);
                    let mut pairs = step_base(index, true, codec);
                    pairs.push(("input", JsonValue::str(input.clone())));
                    pairs.push(("output_hex", JsonValue::str(hex.clone())));
                    pairs.push(("verify", JsonValue::Bool(true)));
                    steps.push(StepData {
                        encode: true,
                        codec,
                        verify: true,
                        failure: None,
                        output: None,
                        output_hex: Some(hex),
                        json: JsonValue::obj(pairs),
                    });
                    state_bytes = raw;
                }
                Err(offset) => {
                    let failure = JsonValue::obj(vec![
                        ("reason", JsonValue::str("encode_error")),
                        ("char_offset", JsonValue::Int(offset as i64)),
                    ]);
                    let mut pairs = step_base(index, true, codec);
                    pairs.push(("input", JsonValue::str(input.clone())));
                    pairs.push(("verify", JsonValue::Bool(false)));
                    pairs.push(("failure", failure.clone()));
                    steps.push(StepData {
                        encode: true,
                        codec,
                        verify: false,
                        failure: Some(failure),
                        output: None,
                        output_hex: None,
                        json: JsonValue::obj(pairs),
                    });
                    failed_step = Some(index);
                    state_text = None;
                    break;
                }
            }
        } else {
            let input_hex = codec::hexdump(&state_bytes);
            buf.clear();
            match codec::decode(codec, &state_bytes, &mut buf) {
                Ok(()) => {
                    let text_out = String::from_utf8(std::mem::take(&mut buf)).expect("utf-8");
                    let mut pairs = step_base(index, false, codec);
                    pairs.push(("input_hex", JsonValue::str(input_hex.clone())));
                    pairs.push(("output", JsonValue::str(text_out.clone())));
                    pairs.push(("verify", JsonValue::Bool(true)));
                    steps.push(StepData {
                        encode: false,
                        codec,
                        verify: true,
                        failure: None,
                        output: Some(text_out.clone()),
                        output_hex: None,
                        json: JsonValue::obj(pairs),
                    });
                    state_text = Some(text_out);
                }
                Err(offset) => {
                    let failure = JsonValue::obj(vec![
                        ("reason", JsonValue::str("decode_error")),
                        ("byte_offset", JsonValue::Int(offset as i64)),
                    ]);
                    let mut pairs = step_base(index, false, codec);
                    pairs.push(("input_hex", JsonValue::str(input_hex.clone())));
                    pairs.push(("verify", JsonValue::Bool(false)));
                    pairs.push(("failure", failure.clone()));
                    steps.push(StepData {
                        encode: false,
                        codec,
                        verify: false,
                        failure: Some(failure),
                        output: None,
                        output_hex: None,
                        json: JsonValue::obj(pairs),
                    });
                    failed_step = Some(index);
                    state_text = None;
                    break;
                }
            }
        }
    }

    Replay {
        steps,
        verify: failed_step.is_none(),
        failed_step,
        output: state_text,
    }
}

fn bytes_from_hex(text: Option<&str>) -> Option<Vec<u8>> {
    let s = text?;
    let mut out = Vec::new();
    for token in s.split(' ') {
        if token.is_empty() {
            continue;
        }
        out.push(u8::from_str_radix(token, 16).ok()?);
    }
    Some(out)
}

fn first_byte_diff(left: &[u8], right: &[u8]) -> usize {
    let n = left.len().min(right.len());
    for i in 0..n {
        if left[i] != right[i] {
            return i;
        }
    }
    n
}

fn first_char_diff(left: &str, right: &str) -> usize {
    let mut li = left.chars();
    let mut ri = right.chars();
    let mut i = 0usize;
    loop {
        match (li.next(), ri.next()) {
            (Some(a), Some(b)) => {
                if a != b {
                    return i;
                }
                i += 1;
            }
            _ => return i,
        }
    }
}

fn codepoint(ch: Option<char>) -> JsonValue {
    match ch {
        None => JsonValue::Null,
        Some(c) => JsonValue::str(format!("U+{:04X}", c as u32)),
    }
}

fn py_opt_text(v: Option<&str>) -> String {
    match v {
        Some(s) => s.to_string(),
        None => "None".to_string(),
    }
}

/// `chain.compare_proofs(left_proof, right_proof, vs_rank, vs_entry)`.
pub fn compare_proofs(
    left: &Replay,
    right: &Replay,
    vs_rank: usize,
    vs_result: &str,
    vs_path_string: &str,
) -> JsonValue {
    let ls = &left.steps;
    let rs = &right.steps;
    let common = ls.len().min(rs.len());

    let mut at_step: Option<u32> = None;
    let mut kind = "none";
    let mut byte_offset: Option<usize> = None;
    let mut char_offset: Option<usize> = None;
    let mut left_v = JsonValue::Null;
    let mut right_v = JsonValue::Null;
    let mut statement = String::new();
    let mut settled = false;

    for index in 0..common {
        let l = &ls[index];
        let r = &rs[index];
        let step_no = (index + 1) as u32;
        if l.encode != r.encode || l.codec != r.codec {
            at_step = Some(step_no);
            kind = "step";
            let lop = if l.encode { "encode" } else { "decode" };
            let rop = if r.encode { "encode" } else { "decode" };
            left_v = JsonValue::obj(vec![
                ("op", JsonValue::str(lop)),
                ("codec", JsonValue::str(l.codec.name())),
            ]);
            right_v = JsonValue::obj(vec![
                ("op", JsonValue::str(rop)),
                ("codec", JsonValue::str(r.codec.name())),
            ]);
            statement = format!(
                "step {}: op/codec differs: {}:{} vs {}:{}",
                step_no,
                lop,
                l.codec.name(),
                rop,
                r.codec.name()
            );
            settled = true;
            break;
        }
        if !l.verify || !r.verify {
            at_step = Some(step_no);
            kind = "failed_step";
            left_v = JsonValue::obj(vec![
                ("verify", JsonValue::Bool(l.verify)),
                ("failure", l.failure.clone().unwrap_or(JsonValue::Null)),
            ]);
            right_v = JsonValue::obj(vec![
                ("verify", JsonValue::Bool(r.verify)),
                ("failure", r.failure.clone().unwrap_or(JsonValue::Null)),
            ]);
            statement = format!(
                "step {}: at least one proof fails verification there",
                step_no
            );
            settled = true;
            break;
        }
        if l.encode {
            let lb = bytes_from_hex(l.output_hex.as_deref());
            let rb = bytes_from_hex(r.output_hex.as_deref());
            if lb.is_some() != rb.is_some()
                || lb.as_deref().unwrap_or(&[]) != rb.as_deref().unwrap_or(&[])
            {
                let offset =
                    first_byte_diff(lb.as_deref().unwrap_or(&[]), rb.as_deref().unwrap_or(&[]));
                let left_byte = lb
                    .as_ref()
                    .filter(|b| offset < b.len())
                    .map(|b| format!("{:02X}", b[offset]));
                let right_byte = rb
                    .as_ref()
                    .filter(|b| offset < b.len())
                    .map(|b| format!("{:02X}", b[offset]));
                at_step = Some(step_no);
                kind = "bytes";
                byte_offset = Some(offset);
                left_v = JsonValue::obj(vec![
                    ("hex", opt_str_json(l.output_hex.as_deref())),
                    ("byte", opt_str_json(left_byte.as_deref())),
                ]);
                right_v = JsonValue::obj(vec![
                    ("hex", opt_str_json(r.output_hex.as_deref())),
                    ("byte", opt_str_json(right_byte.as_deref())),
                ]);
                statement = format!(
                    "step {}: byte offset {} (0-based) differs: {} vs {}",
                    step_no,
                    offset,
                    py_opt_text(left_byte.as_deref()),
                    py_opt_text(right_byte.as_deref())
                );
                settled = true;
                break;
            }
        } else {
            let lt = l.output.as_deref();
            let rt = r.output.as_deref();
            if lt != rt {
                let lts = lt.unwrap_or("");
                let rts = rt.unwrap_or("");
                let offset = first_char_diff(lts, rts);
                let left_char = lts.chars().nth(offset);
                let right_char = rts.chars().nth(offset);
                at_step = Some(step_no);
                kind = "text";
                char_offset = Some(offset);
                left_v = JsonValue::obj(vec![
                    ("char", opt_char_json(left_char)),
                    ("codepoint", codepoint(left_char)),
                ]);
                right_v = JsonValue::obj(vec![
                    ("char", opt_char_json(right_char)),
                    ("codepoint", codepoint(right_char)),
                ]);
                statement = format!(
                    "step {}: character offset {} (0-based) differs: {} vs {}",
                    step_no,
                    offset,
                    char_cp_text(left_char),
                    char_cp_text(right_char)
                );
                settled = true;
                break;
            }
        }
    }

    if !settled {
        if ls.len() != rs.len() {
            kind = "depth";
            at_step = Some(common as u32 + 1);
            left_v = JsonValue::obj(vec![("steps", JsonValue::Int(ls.len() as i64))]);
            right_v = JsonValue::obj(vec![("steps", JsonValue::Int(rs.len() as i64))]);
            statement = format!(
                "chain lengths differ after step {}: {} vs {} steps",
                common,
                ls.len(),
                rs.len()
            );
        } else {
            statement = "no divergence: same path and same outputs".to_string();
        }
    }

    JsonValue::obj(vec![
        ("vs_rank", JsonValue::Int(vs_rank as i64)),
        ("vs_result", JsonValue::str(vs_result)),
        ("vs_path_string", JsonValue::str(vs_path_string)),
        ("at_step", opt_int(at_step)),
        ("kind", JsonValue::str(kind)),
        ("byte_offset", opt_int(byte_offset.map(|v| v as u32))),
        ("char_offset", opt_int(char_offset.map(|v| v as u32))),
        ("left", left_v),
        ("right", right_v),
        ("statement", JsonValue::str(statement)),
    ])
}

fn opt_int(v: Option<u32>) -> JsonValue {
    match v {
        None => JsonValue::Null,
        Some(n) => JsonValue::Int(n as i64),
    }
}

fn opt_str_json(v: Option<&str>) -> JsonValue {
    match v {
        None => JsonValue::Null,
        Some(s) => JsonValue::str(s),
    }
}

fn opt_char_json(v: Option<char>) -> JsonValue {
    match v {
        None => JsonValue::Null,
        Some(c) => JsonValue::str(c.to_string()),
    }
}

fn char_cp_text(v: Option<char>) -> String {
    match v {
        None => "None".to_string(),
        Some(c) => format!("U+{:04X}", c as u32),
    }
}

// ------------------------------------------------------------------ text helpers

/// Python `str.isspace()` for one char (adds the four C0 separators).
#[inline]
pub fn py_is_space(c: char) -> bool {
    c.is_whitespace() || matches!(c, '\u{1c}' | '\u{1d}' | '\u{1e}' | '\u{1f}')
}

/// Python `text.split()` (whitespace split, runs collapsed).
pub fn py_split_ws(text: &str) -> Vec<&str> {
    text.split(py_is_space).filter(|s| !s.is_empty()).collect()
}

/// Python `str.splitlines()` for the line patterns the organ feeds it.
pub fn py_splitlines(text: &str) -> Vec<&str> {
    let mut out: Vec<&str> = Vec::new();
    let bytes = text.as_bytes();
    let mut start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        let ch = text[i..].chars().next().unwrap();
        let w = ch.len_utf8();
        let is_break = matches!(
            ch,
            '\n' | '\r'
                | '\u{0b}'
                | '\u{0c}'
                | '\u{1c}'
                | '\u{1d}'
                | '\u{1e}'
                | '\u{85}'
                | '\u{2028}'
                | '\u{2029}'
        );
        if is_break {
            out.push(&text[start..i]);
            let mut next = i + w;
            if ch == '\r' && next < bytes.len() && text[next..].starts_with('\n') {
                next += 1;
            }
            start = next;
            i = next;
            continue;
        }
        i += w;
    }
    if start < bytes.len() {
        out.push(&text[start..]);
    }
    out
}

/// Python `chain.parse_hex(text)`.
pub fn parse_hex(text: &str) -> Result<Vec<u8>, OrganError> {
    let cleaned = text.replace(['\n', '\t'], " ");
    let mut tokens: Vec<String> = py_split_ws(&cleaned)
        .into_iter()
        .map(|s| s.to_string())
        .collect();
    if tokens.is_empty() {
        return Err(OrganError::value_error("bytes_hex 为空"));
    }
    if tokens.len() == 1 {
        let blob = &tokens[0];
        let chars: Vec<char> = blob.chars().collect();
        if chars.len() % 2 != 0 {
            return Err(OrganError::value_error(
                "bytes_hex 长度为奇数，无法按字节解析",
            ));
        }
        tokens = chars
            .chunks(2)
            .map(|c| c.iter().collect::<String>())
            .collect();
    }
    let mut out: Vec<u8> = Vec::with_capacity(tokens.len());
    for token in &tokens {
        if token.chars().count() != 2 {
            return Err(OrganError::value_error(format!(
                "bytes_hex 的每一段必须是两个十六进制字符：{}",
                super::pyrepr::py_repr_str(token)
            )));
        }
        match py_int_hex(token) {
            None => {
                return Err(OrganError::value_error(format!(
                    "bytes_hex 含非十六进制字符：{}",
                    super::pyrepr::py_repr_str(token)
                )))
            }
            Some(v) => {
                if !(0..=255).contains(&v) {
                    // Python: the append raises inside the same try block, so an
                    // out-of-range token is reported as a non-hex token.
                    return Err(OrganError::value_error(format!(
                        "bytes_hex 含非十六进制字符：{}",
                        super::pyrepr::py_repr_str(token)
                    )));
                }
                out.push(v as u8);
            }
        }
    }
    Ok(out)
}

/// Python `int(token, 16)` for the short tokens `parse_hex` passes in.
fn py_int_hex(token: &str) -> Option<i64> {
    let b: Vec<char> = token.chars().collect();
    let mut i = 0usize;
    let mut neg = false;
    if i < b.len() && (b[i] == '+' || b[i] == '-') {
        neg = b[i] == '-';
        i += 1;
    }
    if i >= b.len() {
        return None;
    }
    let mut value: i64 = 0;
    let mut prev_digit = false;
    let mut any_digit = false;
    while i < b.len() {
        let c = b[i];
        if c == '_' {
            if !prev_digit {
                return None;
            }
            prev_digit = false;
            i += 1;
            continue;
        }
        let d = c.to_digit(16)?;
        value = value.saturating_mul(16).saturating_add(d as i64);
        prev_digit = true;
        any_digit = true;
        i += 1;
    }
    if !any_digit || !prev_digit {
        return None;
    }
    Some(if neg { -value } else { value })
}
