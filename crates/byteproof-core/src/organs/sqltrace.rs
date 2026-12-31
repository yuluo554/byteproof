//! Organ `sqltrace`: 列级血缘 / 写入者普查 / lineage diff。
//!
//! 1:1 port of `src/byteproof/auditors/sqltrace/{spec,catalogue,core,api}.py`.
//! 语句 AST 由输入层以 sqlglot 解析后按泛型树 dump 传入（器官零第三方依赖）；
//! 解析失败形态经 `ParseErrorStub` 显式传入。

use crate::records::{rec, ERROR, INFO, WARN};
use organ_core::basis::Basis;
use organ_core::exit::OrganError;
use organ_core::json::{py_str, JsonValue};
use organ_core::ledger::Record;
use std::cmp::Ordering;
use std::collections::HashMap;

// ---------------------------------------------------------------- 口径
const MODES: [&str; 3] = ["lineage", "census", "diff"];
const DEFAULT_MODE: &str = "lineage";

const KIND_VALUE: &str = "value";
const KIND_CONTROL: &str = "control";
const KIND_UNKNOWN: &str = "unknown";

const R_UNKNOWN_WILDCARD: &str = "unknown_wildcard";
const R_UNKNOWN_TYPE: &str = "unknown_type";
const R_UNSUPPORTED_WRITE_STATEMENT: &str = "unsupported_write_statement";
const R_PARSE_ERROR: &str = "parse_error";
const R_NO_SOURCE_COLUMNS: &str = "no_source_columns";

const WRITE_INSERT: &str = "insert";
const WRITE_CTAS: &str = "ctas";
const WRITE_MERGE: &str = "merge";

const UNSUPPORTED_CLASSES: [&str; 6] = [
    "Update",
    "Delete",
    "TruncateTable",
    "Copy",
    "Command",
    "Execute",
];

const AGGREGATE_CLASSES: [&str; 15] = [
    "Sum",
    "Count",
    "Avg",
    "Min",
    "Max",
    "Total",
    "ArrayAgg",
    "Stddev",
    "StddevPop",
    "StddevSamp",
    "Variance",
    "VarPop",
    "VarSamp",
    "Median",
    "ApproxQuantile",
];

const WINDOW_CLASS: &str = "Window";

const FUNC_CLASSES: [&str; 27] = [
    "Coalesce",
    "Greatest",
    "Least",
    "Nullif",
    "Concat",
    "ConcatWs",
    "Abs",
    "Round",
    "Floor",
    "Ceil",
    "Sqrt",
    "Pow",
    "Lower",
    "Upper",
    "Trim",
    "Substring",
    "Replace",
    "Length",
    "DateAdd",
    "DateDiff",
    "CurrentDate",
    "CurrentTimestamp",
    "Anonymous",
    "ConcatWs",
    "IfNull",
    "Nvl",
    "Coalesce",
];

// ---------------------------------------------------------------- 泛型树助手
fn is_node(obj: &JsonValue) -> bool {
    obj.get("t").and_then(|v| v.as_str()) == Some("e")
}

fn node_class(obj: &JsonValue) -> &str {
    obj.get("c").and_then(|v| v.as_str()).unwrap_or("")
}

fn node_class_opt(obj: Option<&JsonValue>) -> &str {
    match obj {
        Some(v) => node_class(v),
        None => "",
    }
}

fn arg<'a>(node: &'a JsonValue, key: &str) -> Option<&'a JsonValue> {
    // Python `args.get(key)` returns None for both a missing key and a null value.
    match node.get("args").and_then(|a| a.get(key)) {
        Some(v) if !v.is_null() => Some(v),
        _ => None,
    }
}

fn arg_opt<'a>(node: Option<&'a JsonValue>, key: &str) -> Option<&'a JsonValue> {
    node.and_then(|n| arg(n, key))
}

/// `arg(node, k1) or arg(node, k2)`
fn or_arg<'a>(node: Option<&'a JsonValue>, k1: &str, k2: &str) -> Option<&'a JsonValue> {
    match arg_opt(node, k1) {
        Some(v) if v.truthy() => Some(v),
        _ => arg_opt(node, k2),
    }
}

fn arr(v: Option<&JsonValue>) -> &[JsonValue] {
    match v {
        Some(JsonValue::Array(items)) => items,
        _ => &[],
    }
}

fn node_alias_str(obj: &JsonValue) -> Option<String> {
    match obj.get("alias") {
        Some(v) if v.truthy() => Some(py_str(v)),
        _ => None,
    }
}

fn node_name(obj: &JsonValue) -> String {
    if obj.as_object().is_none() {
        return String::new();
    }
    if let Some(name) = obj.get("name") {
        if name.truthy() {
            return py_str(name);
        }
    }
    if let Some(inner) = arg(obj, "this") {
        if inner.as_object().is_some() {
            if inner.get("t").and_then(|v| v.as_str()) == Some("s") {
                return inner
                    .get("v")
                    .map(py_str)
                    .unwrap_or_else(|| "None".to_string());
            }
            if node_class(inner) == "Identifier" {
                if let Some(id_inner) = arg(inner, "this") {
                    if id_inner.as_object().is_some()
                        && id_inner.get("t").and_then(|v| v.as_str()) == Some("s")
                    {
                        return id_inner
                            .get("v")
                            .map(py_str)
                            .unwrap_or_else(|| "None".to_string());
                    }
                }
            }
        }
    }
    String::new()
}

fn iter_nodes<'a>(root: Option<&'a JsonValue>, out: &mut Vec<&'a JsonValue>) {
    let root = match root {
        Some(r) => r,
        None => return,
    };
    if is_node(root) {
        out.push(root);
        if let Some(JsonValue::Object(args)) = root.get("args") {
            for (_, value) in args {
                iter_nodes(Some(value), out);
            }
        }
    } else if let Some(items) = root.as_array() {
        for item in items {
            iter_nodes(Some(item), out);
        }
    }
}

fn find_first<'a>(root: Option<&'a JsonValue>, cls: &str) -> Option<&'a JsonValue> {
    let mut nodes: Vec<&'a JsonValue> = Vec::new();
    iter_nodes(root, &mut nodes);
    nodes.into_iter().find(|n| node_class(n) == cls)
}

fn literal_str(value: &JsonValue) -> String {
    if value.as_object().is_some() {
        let t = value.get("t").and_then(|v| v.as_str());
        if t == Some("s") || t == Some("lit") {
            return value
                .get("v")
                .map(py_str)
                .unwrap_or_else(|| "None".to_string());
        }
        let name = node_name(value);
        if !name.is_empty() {
            return name;
        }
        return node_alias_str(value).unwrap_or_default();
    }
    if value.is_null() {
        return String::new();
    }
    py_str(value)
}

fn column_of(node: &JsonValue) -> String {
    match arg(node, "this") {
        None => String::new(),
        Some(inner) => {
            if inner.as_object().is_some() && node_class(inner) == "Star" {
                "*".to_string()
            } else {
                literal_str(inner)
            }
        }
    }
}

fn py_cmp(a: &JsonValue, b: &JsonValue) -> Ordering {
    let num = |v: &JsonValue| -> Option<f64> {
        match v {
            JsonValue::Int(i) => Some(*i as f64),
            JsonValue::Bool(x) => Some(if *x { 1.0 } else { 0.0 }),
            JsonValue::Float(f) => Some(*f),
            JsonValue::BigInt(s) => s.parse::<f64>().ok(),
            _ => None,
        }
    };
    match (a, b) {
        (JsonValue::Null, JsonValue::Null) => Ordering::Equal,
        (JsonValue::Str(x), JsonValue::Str(y)) => x.cmp(y),
        (JsonValue::Bool(x), JsonValue::Bool(y)) => x.cmp(y),
        _ => match (num(a), num(b)) {
            (Some(x), Some(y)) => x.partial_cmp(&y).unwrap_or(Ordering::Equal),
            _ => Ordering::Equal,
        },
    }
}

// ---------------------------------------------------------------- 边与诊断
#[derive(Clone)]
struct Edge {
    target: String,
    source: Option<String>,
    kind: &'static str,
    expr: String,
    statement_id: JsonValue,
    aggregation: Option<String>,
    window: Option<String>,
    reason_code: Option<String>,
    approximate: bool,
}

impl Edge {
    fn to_evidence(&self) -> Vec<(String, JsonValue)> {
        vec![
            ("target".to_string(), JsonValue::str(self.target.clone())),
            (
                "source".to_string(),
                match &self.source {
                    Some(s) => JsonValue::str(s.clone()),
                    None => JsonValue::Null,
                },
            ),
            ("kind".to_string(), JsonValue::str(self.kind)),
            ("expr".to_string(), JsonValue::str(self.expr.clone())),
            ("statement_id".to_string(), self.statement_id.clone()),
            (
                "aggregation".to_string(),
                match &self.aggregation {
                    Some(s) => JsonValue::str(s.clone()),
                    None => JsonValue::Null,
                },
            ),
            (
                "window".to_string(),
                match &self.window {
                    Some(s) => JsonValue::str(s.clone()),
                    None => JsonValue::Null,
                },
            ),
            (
                "reason_code".to_string(),
                match &self.reason_code {
                    Some(s) => JsonValue::str(s.clone()),
                    None => JsonValue::Null,
                },
            ),
            ("approximate".to_string(), JsonValue::Bool(self.approximate)),
        ]
    }
}

#[derive(Clone)]
struct Candidate {
    kind: &'static str,
    table: Option<String>,
    column: String,
    expr: String,
    reason: Option<&'static str>,
    aggregation: Option<String>,
    window: Option<String>,
}

#[allow(clippy::too_many_arguments)]
fn make_edge(
    target_table: &str,
    target_column: &str,
    kind: &'static str,
    source_table: Option<&str>,
    source_column: &str,
    expr: &str,
    statement_id: JsonValue,
    aggregation: Option<String>,
    window: Option<String>,
    reason_code: Option<&'static str>,
) -> Edge {
    Edge {
        target: format!("{}.{}", target_table, target_column),
        source: Some(match source_table {
            Some(t) if !t.is_empty() => format!("{}.{}", t, source_column),
            _ => "*".to_string(),
        }),
        kind,
        expr: expr.to_string(),
        statement_id,
        aggregation,
        window,
        reason_code: reason_code.map(|s| s.to_string()),
        approximate: kind == KIND_UNKNOWN,
    }
}

fn make_diag(file: &JsonValue, index: &JsonValue, reason_code: &str, message: String) -> JsonValue {
    JsonValue::obj(vec![
        ("file", file.clone()),
        ("statement_index", index.clone()),
        ("reason_code", JsonValue::str(reason_code)),
        ("message", JsonValue::Str(message)),
        ("approximate", JsonValue::Bool(false)),
    ])
}

// ---------------------------------------------------------------- 作用域解析
#[derive(Clone)]
enum Rel<'a> {
    Table(String),
    Select(Option<&'a JsonValue>),
}

struct RelMap<'a> {
    entries: Vec<(String, Rel<'a>)>,
}

impl<'a> RelMap<'a> {
    fn new() -> RelMap<'a> {
        RelMap {
            entries: Vec::new(),
        }
    }
    fn set(&mut self, key: String, value: Rel<'a>) {
        if let Some(slot) = self.entries.iter_mut().find(|(k, _)| *k == key) {
            slot.1 = value;
        } else {
            self.entries.push((key, value));
        }
    }
    fn get(&self, key: &str) -> Option<&Rel<'a>> {
        self.entries.iter().find(|(k, _)| k == key).map(|(_, v)| v)
    }
    fn contains(&self, key: &str) -> bool {
        self.entries.iter().any(|(k, _)| k == key)
    }
    fn len(&self) -> usize {
        self.entries.len()
    }
}

type Scope<'a> = HashMap<String, Option<&'a JsonValue>>;

fn add_rel<'a>(rels: &mut RelMap<'a>, node: Option<&'a JsonValue>, force_alias: Option<String>) {
    let node = match node {
        Some(n) => n,
        None => return,
    };
    let cls = node_class(node);
    if cls == "Table" {
        let name = node_name(node);
        let alias = force_alias
            .or_else(|| node_alias_str(node))
            .unwrap_or_else(|| name.clone());
        rels.set(alias.clone(), Rel::Table(name.clone()));
        if alias != name && !rels.contains(&name) {
            rels.set(name.clone(), Rel::Table(name));
        }
    } else if cls == "Subquery" {
        let alias = force_alias.or_else(|| node_alias_str(node));
        let inner = arg(node, "this");
        if let (Some(alias), Some(inner)) = (alias, inner) {
            if !alias.is_empty() {
                rels.set(alias, Rel::Select(Some(inner)));
            }
        }
    } else if cls == "Lateral" {
        let forced = force_alias.or_else(|| node_alias_str(node));
        add_rel(rels, arg(node, "this"), forced);
    }
}

fn relations<'a>(select: Option<&'a JsonValue>, scope: &Scope<'a>) -> RelMap<'a> {
    let mut rels = RelMap::new();
    let frm = or_arg(select, "from_", "from");
    if let Some(frm) = frm {
        add_rel(&mut rels, arg(frm, "this"), None);
        for extra in arr(arg(frm, "expressions")) {
            add_rel(&mut rels, Some(extra), None);
        }
    }
    for j in arr(arg_opt(select, "joins")) {
        add_rel(&mut rels, arg(j, "this"), None);
    }
    let snapshot = rels.entries.clone();
    for (alias, rel) in snapshot {
        if let Rel::Table(name) = rel {
            if let Some(target) = scope.get(&name) {
                rels.set(alias, Rel::Select(*target));
            }
        }
    }
    rels
}

fn cte_scope<'a>(select: Option<&'a JsonValue>, parent: &Scope<'a>) -> Scope<'a> {
    let mut scope = parent.clone();
    let with_ = or_arg(select, "with_", "with");
    let with_ = match with_ {
        Some(w) => w,
        None => return scope,
    };
    for cte in arr(arg(with_, "expressions")) {
        let alias = match node_alias_str(cte) {
            Some(a) => Some(a),
            None => {
                let name = node_name(arg(cte, "this").unwrap_or(&JsonValue::Null));
                if name.is_empty() {
                    None
                } else {
                    Some(name)
                }
            }
        };
        if let Some(alias) = alias {
            if !alias.is_empty() {
                scope.insert(alias, arg(cte, "this"));
            }
        }
    }
    scope
}

// ---------------------------------------------------------------- 表达式文本
fn expr_text(node: Option<&JsonValue>) -> String {
    let node = match node {
        Some(n) if !n.is_null() => n,
        _ => return String::new(),
    };
    if node.as_object().is_some() {
        let t = node.get("t").and_then(|v| v.as_str());
        if t == Some("s") || t == Some("lit") {
            return node
                .get("v")
                .map(py_str)
                .unwrap_or_else(|| "None".to_string());
        }
        let cls = node_class(node);
        if cls == "Column" {
            let table = arg(node, "table").map(literal_str).unwrap_or_default();
            let column = column_of(node);
            return if table.is_empty() {
                column
            } else {
                format!("{}.{}", table, column)
            };
        }
        if cls == "Star" {
            return "*".to_string();
        }
        let mut parts: Vec<String> = Vec::new();
        if let Some(JsonValue::Object(args)) = node.get("args") {
            for (key, value) in args {
                if key == "dialect" || key == "with_" || key == "with" {
                    continue;
                }
                let child = expr_text(Some(value));
                if !child.is_empty() {
                    parts.push(child);
                }
            }
        }
        if AGGREGATE_CLASSES.contains(&cls) {
            return format!("{}({})", cls.to_uppercase(), parts.join(", "));
        }
        if let Some(alias) = node_alias_str(node) {
            return alias;
        }
        let mut all = vec![cls.to_string()];
        all.extend(parts);
        return all
            .into_iter()
            .filter(|p| !p.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
    }
    if let Some(items) = node.as_array() {
        let parts: Vec<String> = items
            .iter()
            .map(|i| expr_text(Some(i)))
            .filter(|s| !s.is_empty())
            .collect();
        return parts.join(", ");
    }
    py_str(node)
}

struct State<'a> {
    pending_selects: Vec<(String, String, Option<&'a JsonValue>)>,
    wildcard: Vec<Option<String>>,
    in_aggregation: i64,
}

impl<'a> State<'a> {
    fn new() -> State<'a> {
        State {
            pending_selects: Vec::new(),
            wildcard: Vec::new(),
            in_aggregation: 0,
        }
    }
}

type NodePtr = *const JsonValue;

struct SelectIds {
    pairs: Vec<(NodePtr, usize)>,
}

impl SelectIds {
    fn new() -> SelectIds {
        SelectIds { pairs: Vec::new() }
    }
    fn id_for(&mut self, ptr: NodePtr) -> usize {
        if let Some((_, idx)) = self.pairs.iter().find(|(p, _)| *p == ptr) {
            return *idx;
        }
        let idx = self.pairs.len();
        self.pairs.push((ptr, idx));
        idx
    }
}

fn ptr_of(node: Option<&JsonValue>) -> NodePtr {
    match node {
        Some(v) => v as *const JsonValue,
        None => std::ptr::null(),
    }
}

fn collect_sources<'a>(
    expr: Option<&'a JsonValue>,
    rels: &RelMap<'a>,
    state: &mut State<'a>,
    ids: &mut SelectIds,
) -> Vec<Candidate> {
    let mut sources: Vec<Candidate> = Vec::new();
    let expr = match expr {
        Some(e) => e,
        None => return sources,
    };
    let cls = node_class(expr);

    if cls == "Column" {
        let column = column_of(expr);
        if column == "*" {
            state.wildcard.push(Some(literal_str(
                arg(expr, "table").unwrap_or(&JsonValue::Null),
            )));
            return sources;
        }
        let table_ref = arg(expr, "table");
        let table_alias = table_ref.map(literal_str);
        let mut resolved: Option<&Rel<'a>> = None;
        match &table_alias {
            Some(a) if !a.is_empty() => resolved = rels.get(a),
            _ => {
                if rels.len() == 1 {
                    resolved = rels.entries.first().map(|(_, v)| v);
                }
            }
        }
        let mut kind: &'static str = KIND_VALUE;
        let mut reason: Option<&'static str> = None;
        let mut table: Option<String> = None;
        match resolved {
            Some(Rel::Table(name)) => table = Some(name.clone()),
            Some(Rel::Select(node)) => {
                let index = ids.id_for(ptr_of(*node));
                let placeholder = format!("__select__{}", index);
                table = Some(placeholder.clone());
                state
                    .pending_selects
                    .push((placeholder, column.clone(), *node));
            }
            None => {
                kind = KIND_UNKNOWN;
                reason = Some(R_UNKNOWN_TYPE);
            }
        }
        sources.push(Candidate {
            kind,
            table,
            column,
            expr: expr_text(Some(expr)),
            reason,
            aggregation: None,
            window: None,
        });
        return sources;
    }

    if AGGREGATE_CLASSES.contains(&cls) {
        state.in_aggregation += 1;
        if let Some(child) = arg(expr, "this") {
            for mut sub in collect_sources(Some(child), rels, state, ids) {
                sub.aggregation = Some(expr_text(Some(expr)));
                sources.push(sub);
            }
        }
        state.in_aggregation -= 1;
        return sources;
    }

    if cls == WINDOW_CLASS {
        let partition = arr(arg(expr, "partition_by"));
        let order = arr(arg(expr, "order"));
        let order_expr: Option<&'a JsonValue> =
            order
                .first()
                .and_then(|o| if is_node(o) { arg(o, "this") } else { None });
        for part in partition {
            for mut sub in collect_sources(Some(part), rels, state, ids) {
                sub.kind = KIND_CONTROL;
                sub.window = Some(expr_text(Some(expr)));
                sources.push(sub);
            }
        }
        if let Some(order_node) = order_expr {
            for mut sub in collect_sources(Some(order_node), rels, state, ids) {
                sub.kind = KIND_CONTROL;
                sub.window = Some(expr_text(Some(expr)));
                sources.push(sub);
            }
        }
        if let Some(inner) = arg(expr, "this") {
            sources.extend(collect_sources(Some(inner), rels, state, ids));
        }
        return sources;
    }

    if cls == "Star" {
        state.wildcard.push(None);
        return sources;
    }

    if cls == "Alias" || cls == "Paren" || cls == "Neg" || cls == "Not" || cls == "Cast" {
        return collect_sources(arg(expr, "this"), rels, state, ids);
    }

    if cls == "Case" {
        for branch in arr(arg(expr, "ifs")) {
            sources.extend(collect_sources(Some(branch), rels, state, ids));
        }
        if let Some(default) = arg(expr, "default") {
            sources.extend(collect_sources(Some(default), rels, state, ids));
        }
        return sources;
    }

    if cls == "If" {
        for key in ["this", "true", "false"] {
            if let Some(child) = arg(expr, key) {
                sources.extend(collect_sources(Some(child), rels, state, ids));
            }
        }
        return sources;
    }

    if FUNC_CLASSES.contains(&cls) {
        if let Some(JsonValue::Object(args)) = expr.get("args") {
            for (key, value) in args {
                if key == "dialect" {
                    continue;
                }
                for sub in collect_sources(Some(value), rels, state, ids) {
                    sources.push(sub);
                }
            }
        }
        return sources;
    }

    if cls == "Literal" || cls == "Boolean" || cls == "Null" {
        return sources;
    }

    if let Some(items) = expr.as_array() {
        for item in items {
            sources.extend(collect_sources(Some(item), rels, state, ids));
        }
        return sources;
    }
    if expr.as_object().is_some() {
        if let Some(JsonValue::Object(args)) = expr.get("args") {
            for (key, value) in args {
                if key == "dialect" {
                    continue;
                }
                sources.extend(collect_sources(Some(value), rels, state, ids));
            }
        }
    }
    sources
}

// ---------------------------------------------------------------- 输出列
fn output_columns<'a>(select: Option<&'a JsonValue>) -> Vec<(String, Option<&'a JsonValue>)> {
    let mut outputs: Vec<(String, Option<&'a JsonValue>)> = Vec::new();
    for expr in arr(arg_opt(select, "expressions")) {
        let cls = node_class(expr);
        if cls == "Alias" {
            outputs.push((node_alias_str(expr).unwrap_or_default(), arg(expr, "this")));
        } else if cls == "Column" && column_of(expr) != "*" {
            outputs.push((column_of(expr), Some(expr)));
        } else if cls == "Star" {
            outputs.push(("*".to_string(), Some(expr)));
        } else {
            let text = expr_text(Some(expr));
            let name = if text.is_empty() {
                cls.to_string()
            } else {
                text
            };
            outputs.push((name, Some(expr)));
        }
    }
    outputs
}

fn lookup_output<'a>(
    outputs: &[(String, Option<&'a JsonValue>)],
    name: &str,
) -> Option<&'a JsonValue> {
    // dict comprehension: last writer wins
    let mut found: Option<&'a JsonValue> = None;
    for (key, value) in outputs {
        if key == name {
            found = *value;
        }
    }
    found
}

// ---------------------------------------------------------------- Resolver
struct Resolver {
    file: JsonValue,
    index: JsonValue,
    statement_id: String,
    diags: Vec<JsonValue>,
    edges: Vec<Edge>,
    seen_selects: Vec<NodePtr>,
    ids: SelectIds,
}

impl Resolver {
    fn new(file: JsonValue, index: JsonValue, statement_id: String) -> Resolver {
        Resolver {
            file,
            index,
            statement_id,
            diags: Vec::new(),
            edges: Vec::new(),
            seen_selects: Vec::new(),
            ids: SelectIds::new(),
        }
    }
}

fn resolve_write<'a>(
    r: &mut Resolver,
    target_table: &str,
    target_columns: &[String],
    select_node: Option<&'a JsonValue>,
) {
    let parent: Scope<'a> = HashMap::new();
    let scope = cte_scope(select_node, &parent);
    let rels = relations(select_node, &scope);
    let mut state = State::new();
    let outputs = output_columns(select_node);
    if outputs.is_empty() {
        let diag = make_diag(
            &r.file,
            &r.index,
            R_NO_SOURCE_COLUMNS,
            format!("no output columns to trace in {}", target_table),
        );
        r.diags.push(diag);
    }
    let expressions: Vec<&'a JsonValue> = arr(arg_opt(select_node, "expressions")).iter().collect();
    let columns: Vec<String> = if !target_columns.is_empty() {
        target_columns.to_vec()
    } else {
        outputs.iter().map(|(name, _)| name.clone()).collect()
    };
    for (position, column) in columns.iter().enumerate() {
        let expr: Option<&'a JsonValue> =
            if !target_columns.is_empty() && position < expressions.len() {
                Some(expressions[position])
            } else {
                match lookup_output(&outputs, column) {
                    Some(e) => Some(e),
                    None => expressions.first().copied(),
                }
            };
        let expr = match expr {
            Some(e) => e,
            None => continue,
        };
        resolve_column(r, target_table, column, expr, &rels, &mut state);
    }
    expand_pending(r, &mut state);
    if !state.wildcard.is_empty() {
        r.edges.push(Edge {
            target: format!("{}.*", target_table),
            source: None,
            kind: KIND_UNKNOWN,
            expr: "*".to_string(),
            statement_id: JsonValue::str(r.statement_id.clone()),
            aggregation: None,
            window: None,
            reason_code: Some(R_UNKNOWN_WILDCARD.to_string()),
            approximate: true,
        });
        let diag = make_diag(
            &r.file,
            &r.index,
            R_UNKNOWN_WILDCARD,
            format!(
                "unknown edge {}.* (*) carries reason_code=unknown_wildcard",
                target_table
            ),
        );
        r.diags.push(diag);
    } else if r.edges.is_empty() && r.diags.is_empty() {
        let diag = make_diag(
            &r.file,
            &r.index,
            R_NO_SOURCE_COLUMNS,
            format!("no edges produced for {}", target_table),
        );
        r.diags.push(diag);
    }
}

fn resolve_column<'a>(
    r: &mut Resolver,
    target_table: &str,
    column: &str,
    expr: &'a JsonValue,
    rels: &RelMap<'a>,
    state: &mut State<'a>,
) {
    let sources = collect_sources(Some(expr), rels, state, &mut r.ids);
    if sources.is_empty() {
        if state.wildcard.is_empty() {
            let diag = make_diag(
                &r.file,
                &r.index,
                R_NO_SOURCE_COLUMNS,
                format!("no source candidates for {}.{}", target_table, column),
            );
            r.diags.push(diag);
        }
        return;
    }
    for mut source in sources {
        if source.table.is_none() && source.kind != KIND_UNKNOWN {
            source.kind = KIND_UNKNOWN;
            source.reason = source.reason.or(Some(R_UNKNOWN_TYPE));
        }
        let edge = make_edge(
            target_table,
            column,
            source.kind,
            source.table.as_deref(),
            &source.column,
            &source.expr,
            JsonValue::str(r.statement_id.clone()),
            source.aggregation.clone(),
            source.window.clone(),
            source.reason,
        );
        r.edges.push(edge);
    }
}

fn expand_pending<'a>(r: &mut Resolver, state: &mut State<'a>) {
    let pending = std::mem::take(&mut state.pending_selects);
    for (placeholder, column, select_node) in pending {
        let key = ptr_of(select_node);
        if r.seen_selects.contains(&key) {
            continue;
        }
        r.seen_selects.push(key);
        let empty_scope: Scope<'a> = HashMap::new();
        let scope = cte_scope(select_node, &empty_scope);
        let rels = relations(select_node, &scope);
        let mut sub_state = State::new();
        let outputs = output_columns(select_node);
        let mut expr: Option<&'a JsonValue> = lookup_output(&outputs, &column);
        if expr.is_none() && !outputs.is_empty() {
            expr = outputs[0].1;
        }
        let expr = match expr {
            Some(e) => e,
            None => continue,
        };
        let mut edges = std::mem::take(&mut r.edges);
        for edge in edges.iter_mut() {
            let src = edge.source.clone().unwrap_or_default();
            let want_prefix = format!("{}.", placeholder);
            let want_exact = format!("{}.*", placeholder);
            if src.starts_with(&want_prefix) || src == want_exact {
                let sources = collect_sources(Some(expr), &rels, &mut sub_state, &mut r.ids);
                if let Some(first) = sources.first() {
                    let base = first.table.clone().unwrap_or_else(|| src.clone());
                    edge.source = Some(format!("{}.{}", base, first.column));
                    if first.kind != KIND_UNKNOWN {
                        edge.kind = first.kind;
                    }
                    edge.reason_code = first.reason.map(|s| s.to_string());
                }
            }
        }
        r.edges = edges;
        state.pending_selects.extend(sub_state.pending_selects);
    }
    if !state.pending_selects.is_empty() {
        expand_pending(r, state);
    }
}

// ---------------------------------------------------------------- 语句分类
fn classify_statement(root: &JsonValue) -> (&'static str, Option<&str>) {
    let cls = node_class(root);
    let raw_cls = root.get("c").and_then(|v| v.as_str());
    if cls == "Insert" {
        return (WRITE_INSERT, None);
    }
    if cls == "Create" {
        if find_first(Some(root), "Select").is_some() && arg(root, "expression").is_some() {
            return (WRITE_CTAS, None);
        }
        return ("other", raw_cls);
    }
    if cls == "Merge" {
        return (WRITE_MERGE, None);
    }
    if UNSUPPORTED_CLASSES.contains(&cls) {
        return ("unsupported", raw_cls);
    }
    ("other", raw_cls)
}

// ---------------------------------------------------------------- lineage
struct Lineage {
    edges: Vec<Edge>,
    diagnostics: Vec<JsonValue>,
    writes: Vec<JsonValue>,
    tables: Vec<String>,
    written: Vec<(String, Vec<String>)>,
    read_by: Vec<(String, Vec<String>)>,
}

fn first_segment(source: &str) -> String {
    match source.find('.') {
        Some(idx) => source[..idx].to_string(),
        None => source.to_string(),
    }
}

fn push_map(map: &mut Vec<(String, Vec<String>)>, key: &str, value: &str) {
    if let Some(slot) = map.iter_mut().find(|(k, _)| k == key) {
        slot.1.push(value.to_string());
    } else {
        map.push((key.to_string(), vec![value.to_string()]));
    }
}

fn push_unique(list: &mut Vec<String>, item: String) {
    if !list.contains(&item) {
        list.push(item);
    }
}

fn write_facts<'a>(
    root: &'a JsonValue,
    kind: &str,
) -> (Option<String>, Vec<String>, Option<&'a JsonValue>) {
    if kind == WRITE_INSERT {
        let schema = arg(root, "this");
        let table = schema.and_then(|s| arg(s, "this"));
        let target = table.map(node_name);
        let columns: Vec<String> = arr(schema.and_then(|s| arg(s, "expressions")))
            .iter()
            .map(literal_str)
            .collect();
        let expression = arg(root, "expression");
        let select = match expression {
            Some(expr) if expr.as_object().is_some() || expr.as_array().is_some() => {
                let base = if expr.truthy() { expr } else { root };
                find_first(Some(base), "Select")
            }
            _ => None,
        };
        return (target, columns, select);
    }
    if kind == WRITE_CTAS {
        let schema = arg(root, "this");
        let table = schema.and_then(|s| arg(s, "this"));
        let target = table.map(node_name);
        let mut select = arg(root, "expression");
        if node_class_opt(select) != "Select" {
            select = find_first(select, "Select");
        }
        return (target, Vec::new(), select);
    }
    if kind == WRITE_MERGE {
        let table = arg(root, "this");
        let target = table.map(node_name);
        let select = find_first(Some(root), "Select");
        return (target, Vec::new(), select);
    }
    (None, Vec::new(), None)
}

fn lineage(statements: &JsonValue, subject: &JsonValue) -> Lineage {
    let mut edges: Vec<Edge> = Vec::new();
    let mut diags: Vec<JsonValue> = Vec::new();
    let mut writes: Vec<JsonValue> = Vec::new();
    let mut tables: Vec<String> = Vec::new();
    let mut written: Vec<(String, Vec<String>)> = Vec::new();
    let mut read_by: Vec<(String, Vec<String>)> = Vec::new();

    for st in arr(Some(statements)) {
        let file: JsonValue = st
            .get("file")
            .cloned()
            .unwrap_or_else(|| JsonValue::str(""));
        let index: JsonValue = st.get("index").cloned().unwrap_or(JsonValue::Int(0));
        let sid_v: JsonValue = st
            .get("statement_id")
            .cloned()
            .unwrap_or_else(|| JsonValue::str(""));
        let sid = py_str(&sid_v);
        let ast = st.get("ast");
        let roots: Vec<&JsonValue> = match ast {
            Some(JsonValue::Array(items)) => items.iter().collect(),
            Some(v) => vec![v],
            None => vec![&JsonValue::Null],
        };
        for root in roots {
            if root.is_null() {
                continue;
            }
            if node_class(root) == "ParseErrorStub" {
                diags.push(make_diag(
                    &file,
                    &index,
                    R_PARSE_ERROR,
                    format!("parse error: {}", node_name(root)),
                ));
                continue;
            }
            let (kind, target_cls) = classify_statement(root);
            if kind == "other" {
                continue;
            }
            if kind == "unsupported" {
                diags.push(make_diag(
                    &file,
                    &index,
                    R_UNSUPPORTED_WRITE_STATEMENT,
                    format!(
                        "{} ({}) is not supported for column-level lineage; recorded as unsupported_write_statement",
                        target_cls.unwrap_or(""),
                        sid
                    ),
                ));
                continue;
            }
            let (target_table, target_columns, select_node) = write_facts(root, kind);
            let target_table = match target_table {
                Some(t) => t,
                None => {
                    diags.push(make_diag(
                        &file,
                        &index,
                        R_UNKNOWN_TYPE,
                        format!("no write target resolved for {}", sid),
                    ));
                    continue;
                }
            };
            writes.push(JsonValue::obj(vec![
                ("statement_id", sid_v.clone()),
                ("target_table", JsonValue::str(target_table.clone())),
                ("kind", JsonValue::str(kind)),
            ]));
            push_map(&mut written, &target_table, &sid);
            let mut resolver = Resolver::new(file.clone(), index.clone(), sid.clone());
            resolve_write(&mut resolver, &target_table, &target_columns, select_node);
            for edge in &resolver.edges {
                if let Some(source) = edge.source.as_ref() {
                    if !source.is_empty() && !source.starts_with("__select__") {
                        let source_table = first_segment(source);
                        if source_table != "*" {
                            push_map(&mut read_by, &source_table, &sid);
                        }
                    }
                    if !source.is_empty() {
                        push_unique(&mut tables, first_segment(source));
                    }
                }
            }
            edges.extend(resolver.edges);
            diags.extend(resolver.diags);
            push_unique(&mut tables, target_table.clone());
        }
    }

    for diag in arr(subject.get("loader_diagnostics")) {
        diags.push(diag.clone());
    }

    tables.sort();
    let mut written_sorted = written;
    written_sorted.sort_by(|a, b| a.0.cmp(&b.0));
    for entry in written_sorted.iter_mut() {
        entry.1.sort();
    }
    let mut read_by_sorted = read_by;
    read_by_sorted.sort_by(|a, b| a.0.cmp(&b.0));
    for entry in read_by_sorted.iter_mut() {
        entry.1.sort();
    }
    Lineage {
        edges,
        diagnostics: diags,
        writes,
        tables,
        written: written_sorted,
        read_by: read_by_sorted,
    }
}

// ---------------------------------------------------------------- census
struct Census {
    writers: Vec<JsonValue>,
    readers: Vec<JsonValue>,
    orphans: Vec<JsonValue>,
    conflicts: Vec<JsonValue>,
}

fn census(lineage: &Lineage) -> Census {
    let stat_list = |sids: &[String]| -> JsonValue {
        JsonValue::Array(sids.iter().map(|s| JsonValue::str(s.clone())).collect())
    };
    let writers: Vec<JsonValue> = lineage
        .written
        .iter()
        .map(|(t, sids)| {
            JsonValue::obj(vec![
                ("table", JsonValue::str(t.clone())),
                ("statements", stat_list(sids)),
            ])
        })
        .collect();
    let readers: Vec<JsonValue> = lineage
        .read_by
        .iter()
        .map(|(t, sids)| {
            JsonValue::obj(vec![
                ("table", JsonValue::str(t.clone())),
                ("statements", stat_list(sids)),
            ])
        })
        .collect();
    let conflicts: Vec<JsonValue> = lineage
        .written
        .iter()
        .filter(|(_, sids)| sids.len() > 1)
        .map(|(t, sids)| {
            JsonValue::obj(vec![
                ("table", JsonValue::str(t.clone())),
                ("statements", stat_list(sids)),
            ])
        })
        .collect();
    let orphans: Vec<JsonValue> = lineage
        .tables
        .iter()
        .filter(|t| {
            lineage.read_by.iter().any(|(k, _)| k == *t)
                && !lineage.written.iter().any(|(k, _)| k == *t)
        })
        .map(|t| JsonValue::str(t.clone()))
        .collect();
    Census {
        writers,
        readers,
        orphans,
        conflicts,
    }
}

// ---------------------------------------------------------------- diff
#[derive(Clone, PartialEq)]
struct EdgeKey {
    target: JsonValue,
    source: JsonValue,
    kind: JsonValue,
}

impl EdgeKey {
    fn cmp(&self, other: &EdgeKey) -> Ordering {
        py_cmp(&self.target, &other.target)
            .then_with(|| py_cmp(&self.source, &other.source))
            .then_with(|| py_cmp(&self.kind, &other.kind))
    }
}

struct DiffResult {
    dropped: Vec<EdgeKey>,
    added: Vec<EdgeKey>,
    destructive: Vec<EdgeKey>,
}

fn diff(lineage: &Lineage, base_edges: &JsonValue) -> DiffResult {
    let mut base: Vec<EdgeKey> = Vec::new();
    for e in arr(Some(base_edges)) {
        let key = EdgeKey {
            target: e.get("target").cloned().unwrap_or(JsonValue::Null),
            source: e.get("source").cloned().unwrap_or(JsonValue::Null),
            kind: e.get("kind").cloned().unwrap_or(JsonValue::Null),
        };
        if !base.contains(&key) {
            base.push(key);
        }
    }
    let mut current: Vec<EdgeKey> = Vec::new();
    for e in &lineage.edges {
        let key = EdgeKey {
            target: JsonValue::str(e.target.clone()),
            source: match &e.source {
                Some(s) => JsonValue::str(s.clone()),
                None => JsonValue::Null,
            },
            kind: JsonValue::str(e.kind),
        };
        if !current.contains(&key) {
            current.push(key);
        }
    }
    let mut dropped: Vec<EdgeKey> = base
        .iter()
        .filter(|k| !current.iter().any(|c| *c == **k))
        .cloned()
        .collect();
    dropped.sort_by(|a, b| a.cmp(b));
    let mut added: Vec<EdgeKey> = current
        .iter()
        .filter(|k| !base.iter().any(|b| *b == **k))
        .cloned()
        .collect();
    added.sort_by(|a, b| a.cmp(b));
    let destructive = dropped.clone();
    DiffResult {
        dropped,
        added,
        destructive,
    }
}

// ---------------------------------------------------------------- 记录构造
fn lineage_records(lineage: &Lineage, basis: &Basis) -> Result<Vec<Record>, OrganError> {
    let mut records: Vec<Record> = Vec::new();
    for edge in &lineage.edges {
        let (rule, verdict) = match edge.kind {
            KIND_VALUE => ("st-edge-value", INFO),
            KIND_CONTROL => ("st-edge-control", INFO),
            _ => ("st-edge-unknown", WARN),
        };
        let arrow = if edge.kind != KIND_UNKNOWN {
            "←"
        } else {
            "←(unknown)"
        };
        let source_value = match &edge.source {
            Some(s) => JsonValue::str(s.clone()),
            None => JsonValue::Null,
        };
        let window_part = if edge.window.is_some() {
            "; window"
        } else {
            ""
        };
        let reason_part = match &edge.reason_code {
            Some(rc) if !rc.is_empty() => format!("; reason={}", rc),
            _ => String::new(),
        };
        let message = format!(
            "{} {} ← {} ({}{}{})",
            edge.target,
            arrow,
            py_str(&source_value),
            edge.expr,
            window_part,
            reason_part
        );
        let path = format!("{}@{}", edge.target, py_str(&edge.statement_id));
        records.push(rec(
            basis,
            rule,
            verdict,
            &message,
            &path,
            edge.to_evidence(),
        )?);
    }
    for diag in &lineage.diagnostics {
        let code = py_str(diag.get("reason_code").unwrap_or(&JsonValue::Null));
        let (rule, verdict) = if code == R_UNSUPPORTED_WRITE_STATEMENT
            || code == R_PARSE_ERROR
            || code == R_NO_SOURCE_COLUMNS
        {
            ("st-zero-silence", ERROR)
        } else if code == R_UNKNOWN_WILDCARD {
            ("st-edge-unknown", WARN)
        } else {
            ("st-diag-approximate", WARN)
        };
        let message = format!(
            "{}: {}",
            code,
            py_str(diag.get("message").unwrap_or(&JsonValue::Null))
        );
        let path = format!(
            "{}#{}",
            py_str(diag.get("file").unwrap_or(&JsonValue::Null)),
            py_str(diag.get("statement_index").unwrap_or(&JsonValue::Null))
        );
        let evidence: Vec<(String, JsonValue)> = diag
            .as_object()
            .map(|pairs| pairs.to_vec())
            .unwrap_or_default();
        records.push(rec(basis, rule, verdict, &message, &path, evidence)?);
    }
    Ok(records)
}

fn census_records(c: &Census, basis: &Basis) -> Result<Vec<Record>, OrganError> {
    let mut records: Vec<Record> = Vec::new();
    for item in &c.writers {
        let table = py_str(item.get("table").unwrap_or(&JsonValue::Null));
        let count = arr(item.get("statements")).len();
        let message = format!("{} written by {} statement(s)", table, count);
        let evidence = item.as_object().map(|p| p.to_vec()).unwrap_or_default();
        records.push(rec(
            basis,
            "st-census-writer",
            INFO,
            &message,
            &table,
            evidence,
        )?);
    }
    for item in &c.conflicts {
        let table = py_str(item.get("table").unwrap_or(&JsonValue::Null));
        let count = arr(item.get("statements")).len();
        let message = format!("{} has {} writers (multi-write conflict)", table, count);
        let evidence = item.as_object().map(|p| p.to_vec()).unwrap_or_default();
        records.push(rec(
            basis,
            "st-census-conflict",
            WARN,
            &message,
            &table,
            evidence,
        )?);
    }
    for table in &c.orphans {
        let name = py_str(table);
        let message = format!("{} is read but never written in corpus", name);
        let evidence = vec![("table".to_string(), table.clone())];
        records.push(rec(
            basis,
            "st-census-orphan",
            INFO,
            &message,
            &name,
            evidence,
        )?);
    }
    Ok(records)
}

fn diff_records(result: &DiffResult, basis: &Basis) -> Result<Vec<Record>, OrganError> {
    let mut records: Vec<Record> = Vec::new();
    let mut counters: Vec<((&'static str, String), i64)> = Vec::new();
    for (group, rule, edges) in [
        ("destructive", "st-diff-destructive", &result.destructive),
        ("added", "st-diff-added", &result.added),
    ] {
        for edge in edges {
            let verdict = if group == "destructive" { ERROR } else { INFO };
            let base_path = py_str(&edge.target);
            let key = (rule, base_path.clone());
            let count = match counters.iter_mut().find(|(k, _)| *k == key) {
                Some(slot) => {
                    slot.1 += 1;
                    slot.1
                }
                None => {
                    counters.push((key, 1));
                    1
                }
            };
            let path = if count == 1 {
                base_path.clone()
            } else {
                format!("{}#{}", base_path, count)
            };
            let message = format!(
                "lineage edge {}: {} ← {} ({})",
                group,
                py_str(&edge.target),
                py_str(&edge.source),
                py_str(&edge.kind)
            );
            let evidence = vec![
                ("target".to_string(), edge.target.clone()),
                ("source".to_string(), edge.source.clone()),
                ("kind".to_string(), edge.kind.clone()),
            ];
            records.push(rec(basis, rule, verdict, &message, &path, evidence)?);
        }
    }
    Ok(records)
}

fn summary_record(
    mode: &str,
    counts: Vec<(&str, i128)>,
    records: &[Record],
    basis: &Basis,
) -> Result<Record, OrganError> {
    let errors = records.iter().filter(|r| r.verdict == ERROR).count() as i128;
    let warns = records.iter().filter(|r| r.verdict == WARN).count() as i128;
    let infos = records.iter().filter(|r| r.verdict == INFO).count() as i128;
    let evidence = vec![
        ("mode".to_string(), JsonValue::str(mode)),
        ("error".to_string(), JsonValue::Int(errors as i64)),
        ("warn".to_string(), JsonValue::Int(warns as i64)),
        ("info".to_string(), JsonValue::Int(infos as i64)),
        (
            "counts".to_string(),
            JsonValue::obj_owned(
                counts
                    .iter()
                    .map(|(k, v)| (k.to_string(), JsonValue::Int(*v as i64)))
                    .collect(),
            ),
        ),
    ];
    let message = format!(
        "mode={}：error={} warn={} info={}",
        mode, errors, warns, infos
    );
    rec(basis, "st-summary", INFO, &message, "summary", evidence)
}

// ---------------------------------------------------------------- 入口
pub fn evaluate(subject: &JsonValue, basis: &Basis) -> Result<Vec<Record>, OrganError> {
    let mode_v = match subject.get("mode") {
        Some(v) => v.clone(),
        None => JsonValue::str(DEFAULT_MODE),
    };
    let mode = mode_v.as_str().unwrap_or("");
    if !MODES.contains(&mode) {
        return Err(OrganError::value_error(format!(
            "mode 必须是 {} 之一，实际 {}",
            MODES.join("/"),
            mode_v.py_repr()
        )));
    }
    let mode = mode.to_string();
    let statements = subject.get("statements");
    let statements = match statements {
        Some(JsonValue::Array(_)) => statements.expect("checked"),
        _ => {
            return Err(OrganError::value_error(
                "statements 必须是数组（输入层 dump 的语句列表）",
            ))
        }
    };

    let records: Vec<Record>;
    let counts: Vec<(&str, i128)>;
    if mode == "lineage" {
        let lin = lineage(statements, subject);
        records = lineage_records(&lin, basis)?;
        counts = vec![
            ("edges", lin.edges.len() as i128),
            ("diagnostics", lin.diagnostics.len() as i128),
            ("writes", lin.writes.len() as i128),
        ];
    } else if mode == "census" {
        let c = census(&lineage(statements, subject));
        records = census_records(&c, basis)?;
        counts = vec![
            ("writers", c.writers.len() as i128),
            ("readers", c.readers.len() as i128),
            ("orphans", c.orphans.len() as i128),
            ("conflicts", c.conflicts.len() as i128),
        ];
    } else {
        let base = subject.get("base_edges");
        let base = match base {
            Some(v) if !v.is_null() => v,
            _ => {
                return Err(OrganError::value_error(
                    "diff 模式必须带 base_edges（基线边集）",
                ))
            }
        };
        let _options = subject.get("options");
        let lin = lineage(statements, subject);
        let result = diff(&lin, base);
        records = diff_records(&result, basis)?;
        counts = vec![
            ("dropped", result.dropped.len() as i128),
            ("added", result.added.len() as i128),
            ("destructive", result.destructive.len() as i128),
        ];
    }
    let mut records = records;
    let summary = summary_record(&mode, counts, &records, basis)?;
    records.push(summary);
    Ok(records)
}
