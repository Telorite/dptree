//! Versioned declarative rule specification (JSON on the boundary).
//!
//! A specification is parsed and fully validated before any handler tree
//! is built: unknown fields and versions, duplicate rule ids (checked by
//! the registry), empty condition groups, ambiguous condition nodes, and
//! size/depth overruns are all rejected with the rule id and a dotted
//! path such as `when.all[1].one_of`. Malformed input never panics.
//! Arbitrary strings are never interpreted as expressions; `$name`
//! references are typed values recognised only where factories allow
//! them (see [`super::compile`]).

use serde_json::{Map, Value};

/// The only specification version understood by this build.
pub const SPEC_VERSION: u32 = 1;
/// Default priority when a rule omits it.
pub const DEFAULT_PRIORITY: i64 = 100;
/// Maximum number of condition nodes in one rule.
pub const MAX_CONDITION_NODES: usize = 512;
/// Maximum nesting depth of a condition tree.
pub const MAX_CONDITION_DEPTH: usize = 32;
/// Maximum number of actions in one rule.
pub const MAX_ACTIONS: usize = 256;
/// Maximum number of rules in one set.
pub const MAX_RULES: usize = 10_000;
/// Maximum length of any single string in a specification.
pub const MAX_STRING_LEN: usize = 4096;
/// Maximum raw JSON document size accepted before parsing (4 MiB).
pub const MAX_DOCUMENT_BYTES: usize = 4 * 1024 * 1024;
/// Maximum JSON nesting depth accepted before building `serde_json::Value`.
pub const MAX_JSON_DEPTH: usize = 40;
/// Maximum total JSON value nodes accepted inside a document or args tree.
pub const MAX_JSON_NODES: usize = 100_000;
/// Maximum length of a rule id.
pub const MAX_ID_LEN: usize = 128;

/// What happens after a rule's plan is successfully committed.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Flow {
    /// Keep evaluating subsequent rules.
    #[default]
    Continue,
    /// Stop evaluating subsequent rules for this event.
    Stop,
}

impl Flow {
    fn from_name(name: &str) -> Option<Self> {
        match name {
            "continue" => Some(Flow::Continue),
            "stop" => Some(Flow::Stop),
            _ => None,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Flow::Continue => "continue",
            Flow::Stop => "stop",
        }
    }
}

/// One validated declarative rule.
#[derive(Clone, Debug, PartialEq)]
pub struct RuleSpec {
    /// Specification version ([`SPEC_VERSION`]).
    pub v: u32,
    /// Stable rule identifier, unique within a set.
    pub id: String,
    /// Event subscription this rule applies to (exact match, e.g.
    /// `message.created`).
    pub on: String,
    /// Evaluation order: ascending priority, then rule id.
    pub priority: i64,
    /// Behaviour after a successful commit.
    pub flow: Flow,
    /// Guard condition tree.
    pub when: Condition,
    /// Ordered actions producing the plan when `when` matches.
    pub then: Vec<ActionCall>,
}

/// A condition tree: `all`/`any`/`not` groups over typed operations.
#[derive(Clone, Debug, PartialEq)]
pub enum Condition {
    /// Every child must pass; evaluated left to right, short-circuits.
    All(Vec<Condition>),
    /// At least one child must pass; evaluated left to right.
    Any(Vec<Condition>),
    /// Negates the child. An error in the child stays an error.
    Not(Box<Condition>),
    /// A typed leaf operation with its raw arguments.
    Op(OpCall),
}

/// A leaf operation call: registry name plus uninterpreted JSON arguments
/// (argument schemas belong to the factories that compile them).
#[derive(Clone, Debug, PartialEq)]
pub struct OpCall {
    /// Operation name as registered in the consumer's registry.
    pub op: String,
    /// Argument object (without the `op` key).
    pub args: Map<String, Value>,
}

/// An action call; same shape as [`OpCall`].
pub type ActionCall = OpCall;

/// A specification error carrying the rule id (when known) and a dotted
/// path into the document, e.g. `when.all[1].one_of`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpecError {
    /// Rule being validated, if already identified.
    pub rule_id: Option<String>,
    /// Dotted path such as `when.all[1].one_of` (empty for the document).
    pub path: String,
    /// Human-readable explanation.
    pub message: String,
}

impl SpecError {
    pub(crate) fn new(
        rule_id: Option<String>,
        path: impl Into<String>,
        message: impl Into<String>,
    ) -> Self {
        SpecError { rule_id, path: path.into(), message: message.into() }
    }
}

impl std::fmt::Display for SpecError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match (&self.rule_id, self.path.is_empty()) {
            (Some(id), false) => write!(f, "rule `{id}` at {}: {}", self.path, self.message),
            (Some(id), true) => write!(f, "rule `{id}`: {}", self.message),
            (None, false) => write!(f, "at {}: {}", self.path, self.message),
            (None, true) => write!(f, "{}", self.message),
        }
    }
}

impl std::error::Error for SpecError {}

fn err(rule_id: Option<String>, path: impl Into<String>, message: impl Into<String>) -> SpecError {
    SpecError::new(rule_id, path, message)
}

fn check_string(rule_id: &Option<String>, path: &str, value: &str) -> Result<(), SpecError> {
    if value.chars().count() > MAX_STRING_LEN {
        return Err(err(
            rule_id.clone(),
            path,
            format!("string exceeds {MAX_STRING_LEN} characters"),
        ));
    }
    Ok(())
}

fn required_string<'a>(
    rule_id: &Option<String>,
    obj: &'a Map<String, Value>,
    field: &str,
    path: &str,
) -> Result<&'a str, SpecError> {
    match obj.get(field) {
        None => Err(err(rule_id.clone(), path, format!("missing `{field}`"))),
        Some(Value::String(s)) => {
            check_string(rule_id, path, s)?;
            Ok(s.as_str())
        }
        Some(_) => Err(err(rule_id.clone(), path, format!("`{field}` must be a string"))),
    }
}

fn parse_condition(
    value: &Value,
    rule_id: &Option<String>,
    path: &str,
    depth: usize,
    budget: &mut usize,
) -> Result<Condition, SpecError> {
    if depth >= MAX_CONDITION_DEPTH {
        return Err(err(
            rule_id.clone(),
            path,
            format!("condition nesting exceeds {MAX_CONDITION_DEPTH}"),
        ));
    }
    *budget = budget.checked_sub(1).ok_or_else(|| {
        err(rule_id.clone(), path, format!("condition tree exceeds {MAX_CONDITION_NODES} nodes"))
    })?;
    let obj = value
        .as_object()
        .ok_or_else(|| err(rule_id.clone(), path, "condition must be an object"))?;
    let has = |key: &str| obj.contains_key(key);
    let kinds = ["all", "any", "not", "op"].iter().filter(|key| has(key)).count();
    if kinds == 0 {
        return Err(err(
            rule_id.clone(),
            path,
            "condition node needs one of `all`, `any`, `not`, `op`",
        ));
    }
    if kinds > 1 {
        return Err(err(
            rule_id.clone(),
            path,
            "ambiguous condition node: combine exactly one of `all`, `any`, `not`, `op`",
        ));
    }
    if has("all") || has("any") {
        let key = if has("all") { "all" } else { "any" };
        for other in obj.keys() {
            if other != key {
                return Err(err(
                    rule_id.clone(),
                    format!("{path}.{other}"),
                    format!("unknown field `{other}` on `{key}` condition node"),
                ));
            }
        }
        let group_path = format!("{path}.{key}");
        let items = obj.get(key).and_then(Value::as_array).ok_or_else(|| {
            err(rule_id.clone(), &group_path, format!("`{key}` must be an array"))
        })?;
        if items.is_empty() {
            return Err(err(
                rule_id.clone(),
                &group_path,
                format!("`{key}` group must not be empty"),
            ));
        }
        let mut children = Vec::with_capacity(items.len().min(*budget));
        for (index, item) in items.iter().enumerate() {
            let child_path = format!("{path}.{key}[{index}]");
            children.push(parse_condition(item, rule_id, &child_path, depth + 1, budget)?);
        }
        return Ok(if key == "all" { Condition::All(children) } else { Condition::Any(children) });
    }
    if has("not") {
        for other in obj.keys() {
            if other != "not" {
                return Err(err(
                    rule_id.clone(),
                    format!("{path}.{other}"),
                    format!("unknown field `{other}` on `not` condition node"),
                ));
            }
        }
        let child_path = format!("{path}.not");
        let child = parse_condition(
            obj.get("not").expect("checked above"),
            rule_id,
            &child_path,
            depth + 1,
            budget,
        )?;
        return Ok(Condition::Not(Box::new(child)));
    }
    // Leaf operation.
    let op_path = format!("{path}.op");
    let op = required_string(rule_id, obj, "op", &op_path)?;
    if op.is_empty() {
        return Err(err(rule_id.clone(), op_path, "`op` must not be empty"));
    }
    let mut args = Map::new();
    let mut value_budget = MAX_JSON_NODES;
    for (key, arg) in obj.iter() {
        if key == "op" {
            continue;
        }
        check_string(rule_id, &format!("{path}.{key}"), key)?;
        check_value_strings(rule_id, &format!("{path}.{key}"), arg, 0, &mut value_budget)?;
        args.insert(key.clone(), arg.clone());
    }
    Ok(Condition::Op(OpCall { op: op.to_owned(), args }))
}

fn check_value_strings(
    rule_id: &Option<String>,
    path: &str,
    value: &Value,
    depth: usize,
    budget: &mut usize,
) -> Result<(), SpecError> {
    if depth >= MAX_JSON_DEPTH {
        return Err(err(
            rule_id.clone(),
            path,
            format!("argument nesting exceeds {MAX_JSON_DEPTH}"),
        ));
    }
    *budget = budget.checked_sub(1).ok_or_else(|| {
        err(rule_id.clone(), path, format!("argument tree exceeds {MAX_JSON_NODES} nodes"))
    })?;
    match value {
        Value::String(s) => check_string(rule_id, path, s),
        Value::Array(items) => {
            for (index, item) in items.iter().enumerate() {
                check_value_strings(rule_id, &format!("{path}[{index}]"), item, depth + 1, budget)?;
            }
            Ok(())
        }
        Value::Object(map) => {
            for (key, item) in map {
                let child_path = format!("{path}.{key}");
                check_string(rule_id, &child_path, key)?;
                check_value_strings(rule_id, &child_path, item, depth + 1, budget)?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

fn parse_action(
    value: &Value,
    rule_id: &Option<String>,
    path: &str,
) -> Result<ActionCall, SpecError> {
    let obj =
        value.as_object().ok_or_else(|| err(rule_id.clone(), path, "action must be an object"))?;
    let op_path = format!("{path}.op");
    let op = required_string(rule_id, obj, "op", &op_path)?;
    if op.is_empty() {
        return Err(err(rule_id.clone(), op_path, "`op` must not be empty"));
    }
    let mut args = Map::new();
    let mut value_budget = MAX_JSON_NODES;
    for (key, arg) in obj.iter() {
        if key == "op" {
            continue;
        }
        check_string(rule_id, &format!("{path}.{key}"), key)?;
        check_value_strings(rule_id, &format!("{path}.{key}"), arg, 0, &mut value_budget)?;
        args.insert(key.clone(), arg.clone());
    }
    Ok(OpCall { op: op.to_owned(), args })
}

/// Validates a programmatically constructed [`RuleSpec`] so callers cannot
/// bypass JSON-boundary invariants by building structs directly in Rust.
///
/// Reserved argument keys are deliberately asymmetric: predicate args
/// reject `op|all|any|not` because a predicate node
/// `{"op": …, "all": …}` is genuinely ambiguous, while action nodes are
/// flat (no group keys exist in `then`), so only `op` is reserved there.
///
/// Programmatic condition trees must stay within `MAX_CONDITION_DEPTH`
/// (the JSON boundary enforces this): `to_json_value` and derived
/// `Clone`/`Debug`/drop recurse over the tree shape.
pub(crate) fn validate_spec(spec: &RuleSpec) -> Result<(), SpecError> {
    let rid = if spec.id.chars().count() <= MAX_ID_LEN && !spec.id.is_empty() {
        Some(spec.id.clone())
    } else {
        None
    };
    if spec.v != SPEC_VERSION {
        return Err(err(
            rid,
            "v",
            format!("unsupported rule version {}, expected {SPEC_VERSION}", spec.v),
        ));
    }
    if spec.id.is_empty() {
        return Err(err(rid, "id", "`id` must not be empty"));
    }
    if spec.id.chars().count() > MAX_ID_LEN {
        return Err(err(None, "id", format!("`id` exceeds {MAX_ID_LEN} characters")));
    }
    if spec.on.is_empty() {
        return Err(err(rid, "on", "`on` must not be empty"));
    }
    if spec.on.chars().count() > MAX_ID_LEN {
        return Err(err(rid, "on", format!("`on` exceeds {MAX_ID_LEN} characters")));
    }
    let mut cond_budget = MAX_CONDITION_NODES;
    fn validate_cond(
        cond: &Condition,
        rid: &Option<String>,
        path: &str,
        depth: usize,
        budget: &mut usize,
    ) -> Result<(), SpecError> {
        if depth >= MAX_CONDITION_DEPTH {
            return Err(err(
                rid.clone(),
                path,
                format!("condition nesting exceeds {MAX_CONDITION_DEPTH}"),
            ));
        }
        *budget = budget.checked_sub(1).ok_or_else(|| {
            err(rid.clone(), path, format!("condition tree exceeds {MAX_CONDITION_NODES} nodes"))
        })?;
        match cond {
            Condition::All(children) | Condition::Any(children) => {
                let key = if matches!(cond, Condition::All(_)) { "all" } else { "any" };
                if children.is_empty() {
                    return Err(err(
                        rid.clone(),
                        format!("{path}.{key}"),
                        format!("`{key}` group must not be empty"),
                    ));
                }
                for (i, child) in children.iter().enumerate() {
                    validate_cond(child, rid, &format!("{path}.{key}[{i}]"), depth + 1, budget)?;
                }
                Ok(())
            }
            Condition::Not(child) => {
                validate_cond(child, rid, &format!("{path}.not"), depth + 1, budget)
            }
            Condition::Op(call) => {
                if call.op.is_empty() {
                    return Err(err(rid.clone(), format!("{path}.op"), "`op` must not be empty"));
                }
                check_string(rid, &format!("{path}.op"), &call.op)?;
                let mut value_budget = MAX_JSON_NODES;
                for (k, v) in &call.args {
                    if matches!(k.as_str(), "op" | "all" | "any" | "not") {
                        return Err(err(
                            rid.clone(),
                            format!("{path}.{k}"),
                            format!("argument map must not contain reserved key `{k}`"),
                        ));
                    }
                    check_string(rid, &format!("{path}.{k}"), k)?;
                    check_value_strings(rid, &format!("{path}.{k}"), v, 0, &mut value_budget)?;
                }
                Ok(())
            }
        }
    }
    validate_cond(&spec.when, &rid, "when", 0, &mut cond_budget)?;
    if spec.then.is_empty() {
        return Err(err(rid, "then", "`then` must not be empty"));
    }
    if spec.then.len() > MAX_ACTIONS {
        return Err(err(rid, "then", format!("rule exceeds {MAX_ACTIONS} actions")));
    }
    for (i, call) in spec.then.iter().enumerate() {
        let path = format!("then[{i}]");
        if call.op.is_empty() {
            return Err(err(rid.clone(), format!("{path}.op"), "`op` must not be empty"));
        }
        check_string(&rid, &format!("{path}.op"), &call.op)?;
        let mut value_budget = MAX_JSON_NODES;
        for (k, v) in &call.args {
            if k == "op" {
                return Err(err(
                    rid.clone(),
                    format!("{path}.op"),
                    "argument map must not contain reserved key `op`",
                ));
            }
            check_string(&rid, &format!("{path}.{k}"), k)?;
            check_value_strings(&rid, &format!("{path}.{k}"), v, 0, &mut value_budget)?;
        }
    }
    Ok(())
}

const RULE_FIELDS: [&str; 7] = ["v", "id", "on", "priority", "flow", "when", "then"];

/// Scans raw JSON bytes before `serde_json::from_str::<Value>` runs:
/// enforces byte limit, nesting depth limit, total node budget, and
/// rejects duplicate object keys (including unicode-escaped equivalents).
fn precheck_json(text: &str) -> Result<(), SpecError> {
    use std::collections::BTreeSet;

    if text.len() > MAX_DOCUMENT_BYTES {
        return Err(err(None, "", format!("JSON document exceeds {MAX_DOCUMENT_BYTES} bytes")));
    }

    struct Scanner<'a> {
        bytes: &'a [u8],
        pos: usize,
        nodes: usize,
    }

    fn scan_string_at(bytes: &[u8], pos: &mut usize) -> Option<String> {
        if bytes.get(*pos) != Some(&b'"') {
            return None;
        }
        let start = *pos;
        *pos += 1;
        while *pos < bytes.len() {
            match bytes[*pos] {
                b'\\' => *pos += 2,
                b'"' => {
                    *pos += 1;
                    return serde_json::from_slice::<String>(&bytes[start..*pos]).ok();
                }
                _ => *pos += 1,
            }
        }
        None
    }

    fn skip_ws_at(bytes: &[u8], pos: &mut usize) {
        while *pos < bytes.len() && matches!(bytes[*pos], b' ' | b'\t' | b'\r' | b'\n') {
            *pos += 1;
        }
    }

    /// Leniently skips one JSON value (string / balanced brackets / literal).
    fn skip_value_at(bytes: &[u8], pos: &mut usize) -> Option<()> {
        skip_ws_at(bytes, pos);
        match bytes.get(*pos) {
            Some(b'"') => scan_string_at(bytes, pos).map(|_| ()),
            Some(b'{') | Some(b'[') => {
                let mut depth = 0usize;
                while *pos < bytes.len() {
                    match bytes[*pos] {
                        b'"' => {
                            scan_string_at(bytes, pos)?;
                        }
                        b'{' | b'[' => {
                            depth += 1;
                            *pos += 1;
                        }
                        b'}' | b']' => {
                            depth -= 1;
                            *pos += 1;
                            if depth == 0 {
                                return Some(());
                            }
                        }
                        _ => *pos += 1,
                    }
                }
                None
            }
            Some(_) => {
                while *pos < bytes.len()
                    && !matches!(bytes[*pos], b' ' | b'\t' | b'\r' | b'\n' | b',' | b'}' | b']')
                {
                    *pos += 1;
                }
                Some(())
            }
            None => None,
        }
    }

    /// Best-effort recovery of a rule object's `id` member for error
    /// attribution when scanning failed before the member was reached.
    /// Key order is insignificant in JSON, so attribution must not depend
    /// on `id` appearing first. Returns `None` unless a well-formed
    /// `"id": "<string>"` member is found within the object at `start`.
    fn recover_rule_id(bytes: &[u8], start: usize) -> Option<String> {
        let mut pos = start + 1;
        for _ in 0..4096 {
            skip_ws_at(bytes, &mut pos);
            match bytes.get(pos) {
                Some(b'"') => {
                    let key = scan_string_at(bytes, &mut pos)?;
                    skip_ws_at(bytes, &mut pos);
                    if bytes.get(pos) != Some(&b':') {
                        return None;
                    }
                    pos += 1;
                    skip_ws_at(bytes, &mut pos);
                    if key == "id" {
                        let value = scan_string_at(bytes, &mut pos)?;
                        return value.chars().count().le(&MAX_ID_LEN).then_some(value);
                    }
                    skip_value_at(bytes, &mut pos)?;
                }
                Some(b',') => pos += 1,
                _ => return None,
            }
        }
        None
    }

    impl<'a> Scanner<'a> {
        fn skip_ws(&mut self) {
            while self.pos < self.bytes.len()
                && matches!(self.bytes[self.pos], b' ' | b'\t' | b'\r' | b'\n')
            {
                self.pos += 1;
            }
        }

        fn parse_string_raw(&mut self, path: &str) -> Result<String, SpecError> {
            let start = self.pos;
            if self.bytes.get(self.pos) != Some(&b'"') {
                return Err(err(None, path, "invalid JSON: expected string"));
            }
            self.pos += 1;
            while self.pos < self.bytes.len() {
                match self.bytes[self.pos] {
                    b'\\' => {
                        self.pos += 2;
                        if self.pos > self.bytes.len() {
                            return Err(err(None, path, "invalid JSON: truncated escape"));
                        }
                    }
                    b'"' => {
                        self.pos += 1;
                        let slice = std::str::from_utf8(&self.bytes[start..self.pos])
                            .map_err(|_| err(None, path, "invalid UTF-8 in JSON string"))?;
                        return serde_json::from_str::<String>(slice)
                            .map_err(|e| err(None, path, format!("invalid JSON string: {e}")));
                    }
                    _ => self.pos += 1,
                }
            }
            Err(err(None, path, "invalid JSON: unterminated string"))
        }

        fn scan_value(&mut self, path: &str, depth: usize) -> Result<(), SpecError> {
            if depth >= MAX_JSON_DEPTH {
                return Err(err(None, path, format!("JSON nesting exceeds {MAX_JSON_DEPTH}")));
            }
            self.nodes = self
                .nodes
                .checked_add(1)
                .ok_or_else(|| err(None, path, format!("JSON exceeds {MAX_JSON_NODES} nodes")))?;
            if self.nodes > MAX_JSON_NODES {
                return Err(err(None, path, format!("JSON exceeds {MAX_JSON_NODES} nodes")));
            }
            self.skip_ws();
            let Some(&b) = self.bytes.get(self.pos) else {
                return Err(err(None, path, "invalid JSON: unexpected EOF"));
            };
            match b {
                b'{' => {
                    let object_start = self.pos;
                    self.pos += 1;
                    self.skip_ws();
                    if self.bytes.get(self.pos) == Some(&b'}') {
                        self.pos += 1;
                        return Ok(());
                    }
                    let is_rule_root = depth == 0 || (depth == 1 && path.starts_with('['));
                    let mut keys = BTreeSet::new();
                    let mut rule_id: Option<String> = None;
                    // Attach the rule id captured so far — or, when the error
                    // precedes the `id` member, recovered by a lenient scan of
                    // this object — so attribution does not depend on key
                    // order.
                    let attach = |e: SpecError, captured: &Option<String>| {
                        if e.rule_id.is_some() {
                            return e;
                        }
                        let mut e = e;
                        e.rule_id = captured.clone().or_else(|| {
                            if is_rule_root {
                                recover_rule_id(self.bytes, object_start)
                            } else {
                                None
                            }
                        });
                        e
                    };
                    loop {
                        self.skip_ws();
                        let key = self.parse_string_raw(path).map_err(|e| attach(e, &rule_id))?;
                        let child_path =
                            if path.is_empty() { key.clone() } else { format!("{path}.{key}") };
                        if !keys.insert(key.clone()) {
                            return Err(attach(
                                err(None, child_path, format!("duplicate JSON object key `{key}`")),
                                &rule_id,
                            ));
                        }
                        self.skip_ws();
                        if self.bytes.get(self.pos) != Some(&b':') {
                            return Err(attach(
                                err(None, child_path, "invalid JSON: expected `:`"),
                                &rule_id,
                            ));
                        }
                        self.pos += 1;
                        self.skip_ws();
                        let start = self.pos;
                        self.scan_value(&child_path, depth + 1).map_err(|e| attach(e, &rule_id))?;
                        if key == "id" && is_rule_root {
                            rule_id =
                                serde_json::from_slice::<String>(&self.bytes[start..self.pos])
                                    .ok()
                                    .filter(|s| s.chars().count() <= MAX_ID_LEN);
                        }
                        self.skip_ws();
                        match self.bytes.get(self.pos) {
                            Some(b',') => self.pos += 1,
                            Some(b'}') => {
                                self.pos += 1;
                                return Ok(());
                            }
                            _ => {
                                return Err(attach(
                                    err(None, path, "invalid JSON: expected `,` or `}`"),
                                    &rule_id,
                                ))
                            }
                        }
                    }
                }
                b'[' => {
                    self.pos += 1;
                    self.skip_ws();
                    if self.bytes.get(self.pos) == Some(&b']') {
                        self.pos += 1;
                        return Ok(());
                    }
                    let mut idx = 0usize;
                    loop {
                        let child_path = format!("{path}[{idx}]");
                        self.scan_value(&child_path, depth + 1)?;
                        idx += 1;
                        self.skip_ws();
                        match self.bytes.get(self.pos) {
                            Some(b',') => self.pos += 1,
                            Some(b']') => {
                                self.pos += 1;
                                return Ok(());
                            }
                            _ => return Err(err(None, path, "invalid JSON: expected `,` or `]`")),
                        }
                    }
                }
                b'"' => {
                    let _ = self.parse_string_raw(path)?;
                    Ok(())
                }
                _ => {
                    // Number, boolean, or null; let serde_json validate exact
                    // syntax.
                    while self.pos < self.bytes.len()
                        && !matches!(
                            self.bytes[self.pos],
                            b' ' | b'\t' | b'\r' | b'\n' | b',' | b'}' | b']'
                        )
                    {
                        self.pos += 1;
                    }
                    Ok(())
                }
            }
        }
    }

    let mut scanner = Scanner { bytes: text.as_bytes(), pos: 0, nodes: 0 };
    scanner.scan_value("", 0)?;
    scanner.skip_ws();
    if scanner.pos != scanner.bytes.len() {
        return Err(err(None, "", "invalid JSON: trailing characters"));
    }
    Ok(())
}

impl RuleSpec {
    /// Parses and validates one rule from its JSON value.
    pub fn from_json_value(value: &Value) -> Result<Self, SpecError> {
        let obj = value.as_object().ok_or_else(|| err(None, "", "rule must be an object"))?;
        // Identify the rule early (only when within MAX_ID_LEN) so later
        // errors carry its id without cloning an oversized string.
        let rule_id = obj
            .get("id")
            .and_then(Value::as_str)
            .filter(|s| s.chars().count() <= MAX_ID_LEN)
            .map(str::to_owned);
        let rid = &rule_id;
        for key in obj.keys() {
            if !RULE_FIELDS.contains(&key.as_str()) {
                let shown =
                    if key.chars().count() > MAX_ID_LEN { "<oversized>" } else { key.as_str() };
                return Err(err(rid.clone(), shown, "unknown rule field"));
            }
        }
        let v = match obj.get("v") {
            None => return Err(err(rid.clone(), "v", "missing `v`")),
            Some(Value::Number(n)) => {
                n.as_u64().ok_or_else(|| err(rid.clone(), "v", "`v` must be a positive integer"))?
            }
            Some(_) => return Err(err(rid.clone(), "v", "`v` must be an integer")),
        };
        if v != u64::from(SPEC_VERSION) {
            return Err(err(
                rid.clone(),
                "v",
                format!("unsupported rule version {v}, expected {SPEC_VERSION}"),
            ));
        }
        let id = required_string(rid, obj, "id", "id")?;
        if id.is_empty() {
            return Err(err(rid.clone(), "id", "`id` must not be empty"));
        }
        if id.chars().count() > MAX_ID_LEN {
            return Err(err(None, "id", format!("`id` exceeds {MAX_ID_LEN} characters")));
        }
        let id = id.to_owned();
        let rid = &Some(id.clone());
        let on = required_string(rid, obj, "on", "on")?;
        if on.is_empty() {
            return Err(err(rid.clone(), "on", "`on` must not be empty"));
        }
        if on.chars().count() > MAX_ID_LEN {
            return Err(err(rid.clone(), "on", format!("`on` exceeds {MAX_ID_LEN} characters")));
        }
        let on = on.to_owned();
        let priority = match obj.get("priority") {
            None => DEFAULT_PRIORITY,
            Some(Value::Number(n)) => n
                .as_i64()
                .ok_or_else(|| err(rid.clone(), "priority", "`priority` must be an integer"))?,
            Some(_) => return Err(err(rid.clone(), "priority", "`priority` must be an integer")),
        };
        let flow = match obj.get("flow") {
            None => Flow::Continue,
            Some(Value::String(s)) => Flow::from_name(s).ok_or_else(|| {
                err(
                    rid.clone(),
                    "flow",
                    format!("unknown flow `{s}`, expected `continue` or `stop`"),
                )
            })?,
            Some(_) => return Err(err(rid.clone(), "flow", "`flow` must be a string")),
        };
        let when_value =
            obj.get("when").ok_or_else(|| err(rid.clone(), "when", "missing `when`"))?;
        let mut budget = MAX_CONDITION_NODES;
        let when = parse_condition(when_value, rid, "when", 0, &mut budget)?;
        let then_value =
            obj.get("then").ok_or_else(|| err(rid.clone(), "then", "missing `then`"))?;
        let then_items = then_value
            .as_array()
            .ok_or_else(|| err(rid.clone(), "then", "`then` must be an array"))?;
        if then_items.is_empty() {
            return Err(err(rid.clone(), "then", "`then` must not be empty"));
        }
        if then_items.len() > MAX_ACTIONS {
            return Err(err(rid.clone(), "then", format!("rule exceeds {MAX_ACTIONS} actions")));
        }
        let mut then = Vec::with_capacity(then_items.len());
        for (index, item) in then_items.iter().enumerate() {
            then.push(parse_action(item, rid, &format!("then[{index}]"))?);
        }
        Ok(RuleSpec { v: SPEC_VERSION, id, on, priority, flow, when, then })
    }

    /// Parses and validates one rule from JSON text.
    pub fn from_json_str(text: &str) -> Result<Self, SpecError> {
        precheck_json(text)?;
        let value: Value =
            serde_json::from_str(text).map_err(|e| err(None, "", format!("invalid JSON: {e}")))?;
        Self::from_json_value(&value)
    }

    /// Serialises back to the JSON document shape. Parsing the result
    /// yields an equal specification (round-trip).
    pub fn to_json_value(&self) -> Value {
        let mut obj = Map::new();
        obj.insert("v".into(), Value::from(self.v));
        obj.insert("id".into(), Value::String(self.id.clone()));
        obj.insert("on".into(), Value::String(self.on.clone()));
        obj.insert("priority".into(), Value::from(self.priority));
        obj.insert("flow".into(), Value::String(self.flow.name().into()));
        obj.insert("when".into(), condition_to_json(&self.when));
        obj.insert("then".into(), Value::Array(self.then.iter().map(op_to_json).collect()));
        Value::Object(obj)
    }

    /// Serialises to JSON text.
    pub fn to_json_string(&self) -> String {
        self.to_json_value().to_string()
    }
}

fn op_to_json(call: &OpCall) -> Value {
    let mut obj = Map::new();
    for (key, value) in &call.args {
        if key != "op" {
            obj.insert(key.clone(), value.clone());
        }
    }
    obj.insert("op".into(), Value::String(call.op.clone()));
    Value::Object(obj)
}

fn condition_to_json(condition: &Condition) -> Value {
    match condition {
        Condition::All(children) => {
            let mut obj = Map::new();
            obj.insert(
                "all".into(),
                Value::Array(children.iter().map(condition_to_json).collect()),
            );
            Value::Object(obj)
        }
        Condition::Any(children) => {
            let mut obj = Map::new();
            obj.insert(
                "any".into(),
                Value::Array(children.iter().map(condition_to_json).collect()),
            );
            Value::Object(obj)
        }
        Condition::Not(child) => {
            let mut obj = Map::new();
            obj.insert("not".into(), condition_to_json(child));
            Value::Object(obj)
        }
        Condition::Op(call) => op_to_json(call),
    }
}

/// Parses a JSON array of rules, rejecting duplicate ids.
pub fn parse_rule_set_json(text: &str) -> Result<Vec<RuleSpec>, SpecError> {
    use std::collections::BTreeSet;

    precheck_json(text)?;
    let value: Value =
        serde_json::from_str(text).map_err(|e| err(None, "", format!("invalid JSON: {e}")))?;
    let items = value.as_array().ok_or_else(|| err(None, "", "rule set must be a JSON array"))?;
    if items.len() > MAX_RULES {
        return Err(err(None, "", format!("rule set exceeds {MAX_RULES} rules")));
    }
    let mut specs = Vec::with_capacity(items.len());
    let mut seen: BTreeSet<String> = BTreeSet::new();
    for (index, item) in items.iter().enumerate() {
        // Semantic errors carry the `rules[i]` prefix, matching the paths
        // precheck and duplicate-id errors already produce for sets.
        let spec = RuleSpec::from_json_value(item).map_err(|mut e| {
            e.path = if e.path.starts_with('[') {
                format!("rules[{index}]{}", e.path)
            } else if e.path.is_empty() {
                format!("rules[{index}]")
            } else {
                format!("rules[{index}].{}", e.path)
            };
            e
        })?;
        if !seen.insert(spec.id.clone()) {
            return Err(err(
                Some(spec.id.clone()),
                format!("rules[{index}].id"),
                format!("duplicate rule id `{}`", spec.id),
            ));
        }
        specs.push(spec);
    }
    Ok(specs)
}
