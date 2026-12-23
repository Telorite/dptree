//! Compilation of validated specifications into handlers.
//!
//! Factories validate their arguments at publication time and capture
//! ready values; nothing in the hot path re-parses JSON, recompiles
//! patterns, or looks factories up by name. Condition trees compile to
//! per-node closures behind [`crate::Handler`]s built with
//! `from_fn_with_description` — never through `branch`, whose terminal
//! continuation would turn a nested error into a route abort (`not(error)`
//! must stay an error). Predicate evaluation never mutates the
//! environment; projection-local bindings keep their usual rollback
//! semantics because compiled handlers return the input environment
//! unchanged on Continue.

use std::{
    any::TypeId,
    collections::{BTreeMap, BTreeSet},
    panic::Location,
    sync::{Arc, Mutex},
};

use serde_json::{Map, Value};

use crate::{
    Handler, HandlerDescription, HandlerSignature, Type, TypeCheckError,
    description::Unspecified, di::DependencyMap, from_fn_with_description, try_type_check,
};

use super::spec::{Condition, Flow, RuleSpec, SpecError};

/// A value reference such as `$user`, resolved by action factories against
/// the running context. References are recognised only where a factory
/// declares them (see [`args::ref_or_literal`]).
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Ref {
    /// `$user` — the acting user id.
    User,
    /// `$command` — the normalised command text.
    Command,
    /// `$replyUser` — the author of the replied-to message, if any.
    ReplyUser,
    /// `$topic` — the topic id, if any.
    Topic,
    /// `$chat` — the chat id.
    Chat,
}

impl Ref {
    /// Parses `$name`; returns `None` for non-references and unknown names.
    pub fn parse(text: &str) -> Option<Ref> {
        match text {
            "$user" => Some(Ref::User),
            "$command" => Some(Ref::Command),
            "$replyUser" => Some(Ref::ReplyUser),
            "$topic" => Some(Ref::Topic),
            "$chat" => Some(Ref::Chat),
            _ => None,
        }
    }

    /// The reference name without `$`.
    pub fn name(&self) -> &'static str {
        match self {
            Ref::User => "user",
            Ref::Command => "command",
            Ref::ReplyUser => "replyUser",
            Ref::Topic => "topic",
            Ref::Chat => "chat",
        }
    }
}

/// Publication context handed to factories: where in the document the
/// operation sits, so argument errors carry rule id and path.
#[derive(Clone, Debug)]
pub struct PublishCtx {
    /// Rule being compiled.
    pub rule_id: String,
    /// Dotted path of the operation node, e.g. `when.all[1]`.
    pub path: String,
    /// Operation name being compiled.
    pub op: String,
}

impl PublishCtx {
    fn err(&self, field: &str, message: impl Into<String>) -> SpecError {
        SpecError {
            rule_id: Some(self.rule_id.clone()),
            path: if field.is_empty() {
                self.path.clone()
            } else {
                format!("{}.{}", self.path, field)
            },
            message: message.into(),
        }
    }
}

/// Static metadata a factory publishes about an operation: description,
/// declared DI requirements (for fallible publication checks), and which
/// argument fields may carry `$references`.
#[derive(Clone, Debug)]
pub struct FactoryMeta {
    /// Human-readable purpose, for help/schema generation.
    pub description: String,
    /// Types the compiled closure expects in the dependency map.
    pub di_requirements: Vec<Type>,
    /// Argument fields allowed to hold `$references`.
    pub ref_fields: Vec<String>,
}

impl FactoryMeta {
    /// Metadata requiring no dependencies and allowing no references.
    pub fn new(description: impl Into<String>) -> Self {
        FactoryMeta {
            description: description.into(),
            di_requirements: Vec::new(),
            ref_fields: Vec::new(),
        }
    }

    /// Adds a required DI type.
    pub fn requires<T: Send + Sync + 'static>(mut self) -> Self {
        self.di_requirements.push(di_type::<T>());
        self
    }

    /// Allows `$references` in the named argument field.
    pub fn allows_ref(mut self, field: impl Into<String>) -> Self {
        self.ref_fields.push(field.into());
        self
    }
}

/// The [`Type`] identity of `T`, for declaring DI requirements.
pub fn di_type<T: 'static>() -> Type {
    Type { name: std::any::type_name::<T>(), id: TypeId::of::<T>() }
}

/// Argument-validation helpers shared by factories. Every failure is a
/// [`SpecError`] at the exact argument path.
pub mod args {
    use super::*;

    fn value<'a>(
        args: &'a Map<String, Value>,
        ctx: &PublishCtx,
        field: &str,
    ) -> Result<&'a Value, SpecError> {
        args.get(field)
            .ok_or_else(|| ctx.err(field, format!("missing `{field}`")))
    }

    /// Rejects argument fields the factory does not declare.
    pub fn no_unknown(
        args: &Map<String, Value>,
        ctx: &PublishCtx,
        allowed: &[&str],
    ) -> Result<(), SpecError> {
        for key in args.keys() {
            if !allowed.contains(&key.as_str()) {
                return Err(ctx.err(key, format!("unknown argument `{key}`")));
            }
        }
        Ok(())
    }

    /// Validates `$references` inside argument values. Recurses into
    /// arrays and nested objects with exact paths (`field[0].nested`).
    /// `$$` escapes a literal `$`. Inside fields declared via
    /// [`FactoryMeta::allows_ref`], every unescaped `$name` must be a
    /// known [`Ref`]. Inside non-ref fields, known [`Ref`] names (such
    /// as `$user`) are rejected so accidental references cannot slip
    /// through as literals, while non-ref text like `"$USD"` is left
    /// alone.
    pub fn check_refs(
        args: &Map<String, Value>,
        ctx: &PublishCtx,
        meta: &FactoryMeta,
    ) -> Result<(), SpecError> {
        fn scan_string(
            ctx: &PublishCtx,
            path: &str,
            allows_ref: bool,
            text: &str,
        ) -> Result<(), SpecError> {
            let bytes = text.as_bytes();
            let mut i = 0;
            while i + 1 < bytes.len() {
                if bytes[i] == b'$' {
                    if bytes[i + 1] == b'$' {
                        i += 2;
                        continue;
                    }
                    if bytes[i + 1].is_ascii_alphabetic() {
                        let mut j = i + 1;
                        while j < bytes.len()
                            && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'_')
                        {
                            j += 1;
                        }
                        let reference = &text[i..j];
                        match (Ref::parse(reference), allows_ref) {
                            (None, true) => {
                                return Err(ctx.err(
                                    path,
                                    format!("unknown reference `{reference}`"),
                                ));
                            }
                            (Some(_), false) => {
                                return Err(ctx.err(
                                    path,
                                    format!(
                                        "reference `{reference}` is not allowed in this argument"
                                    ),
                                ));
                            }
                            _ => {}
                        }
                        i = j;
                        continue;
                    }
                }
                i += 1;
            }
            Ok(())
        }
        fn scan(
            ctx: &PublishCtx,
            path: &str,
            allows_ref: bool,
            value: &Value,
        ) -> Result<(), SpecError> {
            match value {
                Value::String(s) => scan_string(ctx, path, allows_ref, s),
                Value::Array(items) => {
                    for (index, item) in items.iter().enumerate() {
                        scan(ctx, &format!("{path}[{index}]"), allows_ref, item)?;
                    }
                    Ok(())
                }
                Value::Object(map) => {
                    for (key, item) in map {
                        scan(ctx, &format!("{path}.{key}"), allows_ref, item)?;
                    }
                    Ok(())
                }
                _ => Ok(()),
            }
        }
        for (field, arg) in args {
            let allows_ref = meta.ref_fields.iter().any(|f| f == field);
            scan(ctx, field, allows_ref, arg)?;
        }
        Ok(())
    }

    /// Required string argument.
    pub fn string(
        args: &Map<String, Value>,
        ctx: &PublishCtx,
        field: &str,
    ) -> Result<String, SpecError> {
        match value(args, ctx, field)? {
            Value::String(s) => Ok(s.clone()),
            _ => Err(ctx.err(field, format!("`{field}` must be a string"))),
        }
    }

    /// Required array-of-strings argument.
    pub fn string_array(
        args: &Map<String, Value>,
        ctx: &PublishCtx,
        field: &str,
    ) -> Result<Vec<String>, SpecError> {
        match value(args, ctx, field)? {
            Value::Array(items) => {
                let mut out = Vec::with_capacity(items.len());
                for item in items {
                    match item {
                        Value::String(s) => out.push(s.clone()),
                        _ => {
                            return Err(
                                ctx.err(field, format!("`{field}` must contain only strings"))
                            )
                        }
                    }
                }
                Ok(out)
            }
            _ => Err(ctx.err(field, format!("`{field}` must be an array"))),
        }
    }

    /// Required integer argument.
    pub fn integer(
        args: &Map<String, Value>,
        ctx: &PublishCtx,
        field: &str,
    ) -> Result<i64, SpecError> {
        match value(args, ctx, field)? {
            Value::Number(n) => n
                .as_i64()
                .ok_or_else(|| ctx.err(field, format!("`{field}` must be an integer"))),
            _ => Err(ctx.err(field, format!("`{field}` must be an integer"))),
        }
    }

    /// A string argument that may be a `$reference`, a template with
    /// embedded `$references` (e.g. `faq/$topic`), or a literal; returns
    /// the typed form. Unknown references are errors through
    /// [`check_refs`] beforehand, this helper parses defensively anyway.
    pub fn ref_or_literal(text: &str) -> RefOrLiteral {
        if let Some(reference) = Ref::parse(text) {
            return RefOrLiteral::Ref(reference);
        }
        let bytes = text.as_bytes();
        let has_reference = bytes
            .windows(2)
            .any(|pair| pair[0] == b'$' && pair[1].is_ascii_alphabetic());
        if has_reference {
            RefOrLiteral::Template(text.to_owned())
        } else {
            RefOrLiteral::Literal(text.to_owned())
        }
    }
}

/// An argument value that is either a literal or a typed reference.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RefOrLiteral {
    /// A whole-value `$reference` resolved per event by the factory.
    Ref(Ref),
    /// A template with embedded `$references` (e.g. `faq/$topic`),
    /// substituted per event by the consuming factory.
    Template(String),
    /// A literal string captured at publication.
    Literal(String),
}

impl RefOrLiteral {
    /// Resolves the value, substituting `$references` (whole-value or
    /// embedded templates) through `resolve_ref`.
    pub fn resolve<E>(
        &self,
        mut resolve_ref: impl FnMut(&Ref) -> Result<String, E>,
    ) -> Result<String, E> {
        match self {
            RefOrLiteral::Literal(s) => Ok(s.clone()),
            RefOrLiteral::Ref(reference) => resolve_ref(reference),
            RefOrLiteral::Template(template) => {
                let mut out = String::with_capacity(template.len());
                let bytes = template.as_bytes();
                let mut i = 0;
                while i < bytes.len() {
                    if bytes[i] == b'$' && i + 1 < bytes.len() {
                        if bytes[i + 1] == b'$' {
                            out.push('$');
                            i += 2;
                            continue;
                        }
                        if bytes[i + 1].is_ascii_alphabetic() {
                            let mut j = i + 1;
                            while j < bytes.len()
                                && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'_')
                            {
                                j += 1;
                            }
                            if let Some(reference) = Ref::parse(&template[i..j]) {
                                out.push_str(&resolve_ref(&reference)?);
                            } else {
                                out.push_str(&template[i..j]);
                            }
                            i = j;
                            continue;
                        }
                    }
                    let ch = template[i..].chars().next().expect("valid utf-8 boundary");
                    out.push(ch);
                    i += ch.len_utf8();
                }
                Ok(out)
            }
        }
    }
}

/// Evaluation failure. A predicate error is distinct from a miss:
/// `not(error)` stays an error and the executor records it per rule.
#[derive(Clone, Debug)]
pub struct EvalError<E> {
    /// Path of the failing node.
    pub path: String,
    /// What failed.
    pub kind: EvalErrorKind<E>,
}

/// Kinds of evaluation failure.
#[derive(Clone, Debug)]
pub enum EvalErrorKind<E> {
    /// A predicate factory closure failed.
    Predicate(E),
    /// An action factory closure failed.
    Action(usize, E),
    /// The environment lacks a type a factory declared.
    MissingDependency(Type),
}

impl<E: std::fmt::Display> std::fmt::Display for EvalError<E> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.kind {
            EvalErrorKind::Predicate(e) => write!(f, "at {}: predicate error: {}", self.path, e),
            EvalErrorKind::Action(index, e) => {
                write!(f, "at {}: action {index} error: {}", self.path, e)
            }
            EvalErrorKind::MissingDependency(ty) => {
                write!(f, "at {}: missing dependency `{}`", self.path, ty.name)
            }
        }
    }
}

impl<E: std::fmt::Debug + std::fmt::Display> std::error::Error for EvalError<E> {}

/// Per-node evaluation record collected when the executor installs a
/// trace sink: node identity, outcome, optional reason, and `Skipped`
/// for branches a short-circuit never visited.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TraceEntry {
    /// Dotted path of the node.
    pub path: String,
    /// Operation name for leaf nodes.
    pub op: Option<String>,
    /// What happened at this node.
    pub outcome: TraceOutcome,
    /// Optional human-readable reason (e.g. short-circuit cause).
    pub reason: Option<String>,
}

/// Outcome of one condition node during evaluation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TraceOutcome {
    /// The node evaluated to true.
    Pass,
    /// The node evaluated to false.
    Miss,
    /// Evaluation failed.
    Error,
    /// A short-circuit kept this node from running.
    Skipped,
}

pub(crate) struct TraceSink(pub Arc<Mutex<Vec<TraceEntry>>>);

/// A compiled predicate: reads the environment, never mutates it.
pub type Predicate<E> =
    Arc<dyn Fn(&DependencyMap) -> Result<bool, EvalError<E>> + Send + Sync>;

/// A compiled action: produces one element of the plan.
pub type ActionFn<A, E> =
    Arc<dyn Fn(&DependencyMap) -> Result<A, EvalError<E>> + Send + Sync>;

/// Factory for one named predicate operation.
pub trait PredicateFactory<E>: Send + Sync {
    /// Static metadata for this operation.
    fn meta(&self) -> &FactoryMeta;
    /// Validates arguments now and captures them in the closure.
    fn compile(
        &self,
        args: &Map<String, Value>,
        ctx: &PublishCtx,
    ) -> Result<Predicate<E>, SpecError>;
}

/// Factory for one named action operation.
pub trait ActionFactory<A, E>: Send + Sync {
    /// Static metadata for this operation.
    fn meta(&self) -> &FactoryMeta;
    /// Validates arguments now and captures them in the closure.
    fn compile(
        &self,
        args: &Map<String, Value>,
        ctx: &PublishCtx,
    ) -> Result<ActionFn<A, E>, SpecError>;
}

/// Public description of a registered operation (help/schema generation).
#[derive(Clone, Debug)]
pub struct OpInfo {
    /// Registered name.
    pub name: String,
    /// Factory description.
    pub description: String,
    /// Declared DI requirements.
    pub di_requirements: Vec<Type>,
}

struct FnPredicateFactory<E, F>
where
    F: Fn(&Map<String, Value>, &PublishCtx) -> Result<Predicate<E>, SpecError>
        + Send
        + Sync,
{
    meta: FactoryMeta,
    compile: F,
}

impl<E, F> PredicateFactory<E> for FnPredicateFactory<E, F>
where
    F: Fn(&Map<String, Value>, &PublishCtx) -> Result<Predicate<E>, SpecError>
        + Send
        + Sync,
{
    fn meta(&self) -> &FactoryMeta {
        &self.meta
    }
    fn compile(
        &self,
        args: &Map<String, Value>,
        ctx: &PublishCtx,
    ) -> Result<Predicate<E>, SpecError> {
        (self.compile)(args, ctx)
    }
}

struct FnActionFactory<A, E, F>
where
    F: Fn(&Map<String, Value>, &PublishCtx) -> Result<ActionFn<A, E>, SpecError>
        + Send
        + Sync,
{
    meta: FactoryMeta,
    compile: F,
}

impl<A, E, F> ActionFactory<A, E> for FnActionFactory<A, E, F>
where
    F: Fn(&Map<String, Value>, &PublishCtx) -> Result<ActionFn<A, E>, SpecError>
        + Send
        + Sync,
{
    fn meta(&self) -> &FactoryMeta {
        &self.meta
    }
    fn compile(
        &self,
        args: &Map<String, Value>,
        ctx: &PublishCtx,
    ) -> Result<ActionFn<A, E>, SpecError> {
        (self.compile)(args, ctx)
    }
}

enum CompiledCondition<E> {
    All(Vec<(String, CompiledCondition<E>)>),
    Any(Vec<(String, CompiledCondition<E>)>),
    Not {
        path: String,
        child: Box<CompiledCondition<E>>,
    },
    Leaf {
        path: String,
        op: String,
        predicate: Predicate<E>,
    },
}

impl<E> CompiledCondition<E> {
    fn eval(
        &self,
        deps: &DependencyMap,
        mut trace: Option<&mut Vec<TraceEntry>>,
    ) -> Result<bool, EvalError<E>> {
        match self {
            CompiledCondition::Leaf { path, op, predicate } => {
                let result = predicate(deps).map_err(|mut error| {
                    if error.path.is_empty() {
                        error.path = path.clone();
                    }
                    error
                });
                if let Some(entries) = trace.as_mut() {
                    entries.push(TraceEntry {
                        path: path.clone(),
                        op: Some(op.clone()),
                        outcome: match &result {
                            Ok(true) => TraceOutcome::Pass,
                            Ok(false) => TraceOutcome::Miss,
                            Err(_) => TraceOutcome::Error,
                        },
                        reason: None,
                    });
                }
                result
            }
            CompiledCondition::All(children) => {
                for (index, (_path, child)) in children.iter().enumerate() {
                    match match trace.as_mut() {
                        Some(entries) => child.eval(deps, Some(entries)),
                        None => child.eval(deps, None),
                    } {
                        Ok(true) => {}
                        Ok(false) => {
                            skip_rest(&mut trace, children, index + 1, "all short-circuited on false");
                            return Ok(false);
                        }
                        Err(error) => {
                            skip_rest(&mut trace, children, index + 1, "all short-circuited on error");
                            return Err(error);
                        }
                    }
                }
                Ok(true)
            }
            CompiledCondition::Any(children) => {
                for (index, (_path, child)) in children.iter().enumerate() {
                    match match trace.as_mut() {
                        Some(entries) => child.eval(deps, Some(entries)),
                        None => child.eval(deps, None),
                    } {
                        Ok(true) => {
                            skip_rest(&mut trace, children, index + 1, "any short-circuited on true");
                            return Ok(true);
                        }
                        Ok(false) => {}
                        Err(error) => {
                            skip_rest(&mut trace, children, index + 1, "any short-circuited on error");
                            return Err(error);
                        }
                    }
                }
                Ok(false)
            }
            CompiledCondition::Not { path, child } => {
                let result = match trace.as_mut() {
                    Some(entries) => child.eval(deps, Some(entries)),
                    None => child.eval(deps, None),
                }
                .map(|matched| !matched);
                if let Some(entries) = trace.as_mut() {
                    entries.push(TraceEntry {
                        path: path.clone(),
                        op: None,
                        outcome: match &result {
                            Ok(true) => TraceOutcome::Pass,
                            Ok(false) => TraceOutcome::Miss,
                            Err(_) => TraceOutcome::Error,
                        },
                        reason: Some("negated child result".to_owned()),
                    });
                }
                result
            }
        }
    }
}

/// Records `Skipped` for every leaf node under `children[from..]` (recursive).
fn skip_node<E>(entries: &mut Vec<TraceEntry>, node: &CompiledCondition<E>, reason: &str) {
    match node {
        CompiledCondition::Leaf { path, op, .. } => {
            entries.push(TraceEntry {
                path: path.clone(),
                op: Some(op.clone()),
                outcome: TraceOutcome::Skipped,
                reason: Some(reason.to_owned()),
            });
        }
        CompiledCondition::All(children) | CompiledCondition::Any(children) => {
            for (_p, child) in children {
                skip_node(entries, child, reason);
            }
        }
        CompiledCondition::Not { child, .. } => skip_node(entries, child, reason),
    }
}

fn skip_rest<E>(
    trace: &mut Option<&mut Vec<TraceEntry>>,
    children: &[(String, CompiledCondition<E>)],
    from: usize,
    reason: &str,
) {
    let Some(entries) = trace.as_deref_mut() else { return };
    for (_path, node) in children.iter().skip(from) {
        skip_node(entries, node, reason);
    }
}

struct CompiledAction<A, E> {
    path: String,
    action: ActionFn<A, E>,
}

/// One compiled rule: immutable, cloneable, dispatchable as a plain
/// [`Handler`] whose output is the ordered plan (`Break(Ok(..))`), a
/// miss (`Continue`), or an evaluation error (`Break(Err(..))`).
pub struct CompiledRule<A, E> {
    spec: RuleSpec,
    condition: Arc<CompiledCondition<E>>,
    actions: Arc<[CompiledAction<A, E>]>,
    handler: Handler<'static, Result<Vec<A>, EvalError<E>>>,
}

impl<A, E> Clone for CompiledRule<A, E> {
    fn clone(&self) -> Self {
        CompiledRule {
            spec: self.spec.clone(),
            condition: Arc::clone(&self.condition),
            actions: Arc::clone(&self.actions),
            handler: self.handler.clone(),
        }
    }
}

impl<A: 'static, E: 'static> CompiledRule<A, E> {
    /// The specification this rule was compiled from.
    pub fn spec(&self) -> &RuleSpec {
        &self.spec
    }

    /// Rule id.
    pub fn id(&self) -> &str {
        &self.spec.id
    }

    /// Subscription this rule applies to.
    pub fn on(&self) -> &str {
        &self.spec.on
    }

    /// Evaluation priority (ascending).
    pub fn priority(&self) -> i64 {
        self.spec.priority
    }

    /// Flow after a successful commit.
    pub fn flow(&self) -> Flow {
        self.spec.flow
    }

    /// The compiled handler. Dispatching it yields `Break(Ok(plan))` on
    /// match, `Continue` on miss, `Break(Err(..))` on evaluation error.
    /// The input environment is returned unchanged on Continue; predicate
    /// evaluation performs no writes.
    pub fn handler(&self) -> Handler<'static, Result<Vec<A>, EvalError<E>>> {
        self.handler.clone()
    }

    /// Fallible publication check: every DI type declared by the used
    /// factories must be present in `container` or `assumptions`.
    pub fn check_requirements(
        &self,
        container: &DependencyMap,
        assumptions: &[Type],
    ) -> Result<(), TypeCheckError> {
        try_type_check(self.handler.sig(), container, assumptions)
    }
}

/// Registry of predicate and action factories, keyed by operation name.
pub struct Registry<A, E> {
    predicates: BTreeMap<String, Arc<dyn PredicateFactory<E>>>,
    actions: BTreeMap<String, Arc<dyn ActionFactory<A, E>>>,
}

impl<A, E> Default for Registry<A, E> {
    fn default() -> Self {
        Registry { predicates: BTreeMap::new(), actions: BTreeMap::new() }
    }
}

impl<A: 'static, E: 'static> Registry<A, E> {
    /// An empty registry.
    pub fn new() -> Self {
        Registry { predicates: BTreeMap::new(), actions: BTreeMap::new() }
    }

    fn register<T: ?Sized>(
        map: &mut BTreeMap<String, Arc<T>>,
        kind: &str,
        name: &str,
        factory: Arc<T>,
    ) -> Result<(), SpecError> {
        if name.is_empty() {
            return Err(SpecError {
                rule_id: None,
                path: String::new(),
                message: format!("{kind} name must not be empty"),
            });
        }
        if map.insert(name.to_owned(), factory).is_some() {
            return Err(SpecError {
                rule_id: None,
                path: String::new(),
                message: format!("duplicate {kind} registration `{name}`"),
            });
        }
        Ok(())
    }

    /// Registers a predicate factory under `name`.
    pub fn predicate(
        &mut self,
        name: &str,
        factory: Arc<dyn PredicateFactory<E>>,
    ) -> Result<&mut Self, SpecError> {
        Self::register(&mut self.predicates, "predicate", name, factory)?;
        Ok(self)
    }

    /// Registers an action factory under `name`.
    pub fn action(
        &mut self,
        name: &str,
        factory: Arc<dyn ActionFactory<A, E>>,
    ) -> Result<&mut Self, SpecError> {
        Self::register(&mut self.actions, "action", name, factory)?;
        Ok(self)
    }

    /// Registers a predicate from a closure (see [`PredicateFactory`]).
    pub fn predicate_fn<F>(
        &mut self,
        name: &str,
        meta: FactoryMeta,
        compile: F,
    ) -> Result<&mut Self, SpecError>
    where
        F: Fn(&Map<String, Value>, &PublishCtx) -> Result<Predicate<E>, SpecError>
            + Send
            + Sync
            + 'static,
    {
        self.predicate(name, Arc::new(FnPredicateFactory { meta, compile }))
    }

    /// Registers an action from a closure (see [`ActionFactory`]).
    pub fn action_fn<F>(
        &mut self,
        name: &str,
        meta: FactoryMeta,
        compile: F,
    ) -> Result<&mut Self, SpecError>
    where
        F: Fn(&Map<String, Value>, &PublishCtx) -> Result<ActionFn<A, E>, SpecError>
            + Send
            + Sync
            + 'static,
    {
        self.action(name, Arc::new(FnActionFactory { meta, compile }))
    }

    /// Registered predicate operations with their metadata.
    pub fn predicates(&self) -> Vec<OpInfo> {
        self.predicates
            .iter()
            .map(|(name, factory)| OpInfo {
                name: name.clone(),
                description: factory.meta().description.clone(),
                di_requirements: factory.meta().di_requirements.clone(),
            })
            .collect()
    }

    /// Registered action operations with their metadata.
    pub fn actions(&self) -> Vec<OpInfo> {
        self.actions
            .iter()
            .map(|(name, factory)| OpInfo {
                name: name.clone(),
                description: factory.meta().description.clone(),
                di_requirements: factory.meta().di_requirements.clone(),
            })
            .collect()
    }

    fn compile_condition(
        &self,
        condition: &Condition,
        ctx: &PublishCtx,
        path: &str,
        requirements: &mut BTreeSet<Type>,
    ) -> Result<CompiledCondition<E>, SpecError> {
        match condition {
            Condition::All(children) => {
                let mut compiled = Vec::with_capacity(children.len());
                for (index, child) in children.iter().enumerate() {
                    let child_path = format!("{path}.all[{index}]");
                    let child_ctx = PublishCtx {
                        rule_id: ctx.rule_id.clone(),
                        path: child_path.clone(),
                        op: ctx.op.clone(),
                    };
                    let node = self.compile_condition(child, &child_ctx, &child_path, requirements)?;
                    compiled.push((child_path, node));
                }
                Ok(CompiledCondition::All(compiled))
            }
            Condition::Any(children) => {
                let mut compiled = Vec::with_capacity(children.len());
                for (index, child) in children.iter().enumerate() {
                    let child_path = format!("{path}.any[{index}]");
                    let child_ctx = PublishCtx {
                        rule_id: ctx.rule_id.clone(),
                        path: child_path.clone(),
                        op: ctx.op.clone(),
                    };
                    let node = self.compile_condition(child, &child_ctx, &child_path, requirements)?;
                    compiled.push((child_path, node));
                }
                Ok(CompiledCondition::Any(compiled))
            }
            Condition::Not(child) => {
                let not_path = format!("{path}.not");
                let child_ctx = PublishCtx {
                    rule_id: ctx.rule_id.clone(),
                    path: not_path.clone(),
                    op: ctx.op.clone(),
                };
                let node = self.compile_condition(
                    child,
                    &child_ctx,
                    &not_path,
                    requirements,
                )?;
                Ok(CompiledCondition::Not { path: path.to_owned(), child: Box::new(node) })
            }
            Condition::Op(call) => {
                let leaf_ctx = PublishCtx {
                    rule_id: ctx.rule_id.clone(),
                    path: path.to_owned(),
                    op: call.op.clone(),
                };
                let factory = self.predicates.get(&call.op).ok_or_else(|| SpecError {
                    rule_id: Some(ctx.rule_id.clone()),
                    path: format!("{path}.op"),
                    message: format!("unknown predicate operation `{}`", call.op),
                })?;
                args::check_refs(&call.args, &leaf_ctx, factory.meta())?;
                for ty in &factory.meta().di_requirements {
                    requirements.insert(*ty);
                }
                let predicate = factory.compile(&call.args, &leaf_ctx)?;
                Ok(CompiledCondition::Leaf {
                    path: path.to_owned(),
                    op: call.op.clone(),
                    predicate,
                })
            }
        }
    }

    /// Compiles one validated rule into a reusable handler.
    #[track_caller]
    pub fn compile_rule(&self, spec: &RuleSpec) -> Result<CompiledRule<A, E>, SpecError> {
        super::spec::validate_spec(spec)?;
        let mut requirements: BTreeSet<Type> = BTreeSet::new();
        let root_ctx = PublishCtx {
            rule_id: spec.id.clone(),
            path: "when".to_owned(),
            op: String::new(),
        };
        let condition = self.compile_condition(&spec.when, &root_ctx, "when", &mut requirements)?;

        let mut actions: Vec<CompiledAction<A, E>> = Vec::with_capacity(spec.then.len());
        for (index, call) in spec.then.iter().enumerate() {
            let path = format!("then[{index}]");
            let ctx = PublishCtx {
                rule_id: spec.id.clone(),
                path: path.clone(),
                op: call.op.clone(),
            };
            let factory = self.actions.get(&call.op).ok_or_else(|| SpecError {
                rule_id: Some(spec.id.clone()),
                path: format!("{path}.op"),
                message: format!("unknown action operation `{}`", call.op),
            })?;
            args::check_refs(&call.args, &ctx, factory.meta())?;
            for ty in &factory.meta().di_requirements {
                requirements.insert(*ty);
            }
            let action = factory.compile(&call.args, &ctx)?;
            actions.push(CompiledAction { path, action });
        }

        let condition = Arc::new(condition);
        let actions: Arc<[CompiledAction<A, E>]> = Arc::from(actions);
        let handler = {
            let condition = Arc::clone(&condition);
            let actions = Arc::clone(&actions);
            let obligations: BTreeMap<Type, &'static Location<'static>> = requirements
                .into_iter()
                .map(|ty| (ty, Location::caller()))
                .collect();
            let signature = HandlerSignature::Other {
                obligations,
                guaranteed_outcomes: BTreeSet::new(),
                conditional_outcomes: BTreeSet::new(),
                continues: false,
            };
            from_fn_with_description::<_, _, Result<Vec<A>, EvalError<E>>, Unspecified>(
                Unspecified::user_defined(),
                move |deps: DependencyMap, _cont| {
                    let condition = Arc::clone(&condition);
                    let actions = Arc::clone(&actions);
                    async move {
                        let sink = deps.try_get::<TraceSink>().map(|sink| sink.0.clone());
                        let matched = {
                            let mut guard = sink
                                .as_ref()
                                .map(|sink| sink.lock().unwrap_or_else(|e| e.into_inner()));
                            match guard.as_mut() {
                                Some(entries) => condition.eval(&deps, Some(entries)),
                                None => condition.eval(&deps, None),
                            }
                        };
                        match matched {
                            Ok(false) => std::ops::ControlFlow::Continue(deps),
                            Ok(true) => {
                                let mut plan = Vec::with_capacity(actions.len());
                                for (index, compiled) in actions.iter().enumerate() {
                                    match (compiled.action)(&deps) {
                                        Ok(value) => plan.push(value),
                                        Err(mut error) => {
                                            if error.path.is_empty() {
                                                error.path = compiled.path.clone();
                                            }
                                            if let EvalErrorKind::Action(_, inner) = error.kind {
                                                error.kind = EvalErrorKind::Action(index, inner);
                                            }
                                            return std::ops::ControlFlow::Break(Err(error));
                                        }
                                    }
                                }
                                std::ops::ControlFlow::Break(Ok(plan))
                            }
                            Err(error) => std::ops::ControlFlow::Break(Err(error)),
                        }
                    }
                },
                signature,
            )
        };

        Ok(CompiledRule { spec: spec.clone(), condition, actions, handler })
    }

    /// Compiles and sorts a whole set: priority ascending, then rule id.
    /// Duplicate ids are rejected here as well as at parse time.
    pub fn compile_set(
        &self,
        specs: Vec<RuleSpec>,
    ) -> Result<super::executor::RuleSet<A, E>, SpecError> {
        if specs.len() > super::spec::MAX_RULES {
            return Err(SpecError {
                rule_id: None,
                path: String::new(),
                message: format!("rule set exceeds {} rules", super::spec::MAX_RULES),
            });
        }
        let mut ids: BTreeSet<&str> = BTreeSet::new();
        for spec in &specs {
            if !ids.insert(spec.id.as_str()) {
                return Err(SpecError {
                    rule_id: Some(spec.id.clone()),
                    path: "id".to_owned(),
                    message: format!("duplicate rule id `{}`", spec.id),
                });
            }
        }
        let mut rules: Vec<CompiledRule<A, E>> =
            specs.iter().map(|spec| self.compile_rule(spec)).collect::<Result<_, _>>()?;
        rules.sort_by(|a, b| {
            a.spec.priority.cmp(&b.spec.priority).then_with(|| a.spec.id.cmp(&b.spec.id))
        });
        Ok(super::executor::RuleSet::from_compiled(rules))
    }

    /// Like [`Self::compile_set`], then fallibly checks every rule's
    /// declared DI requirements against `container`/`assumptions`;
    /// publication is rejected on the first missing dependency.
    pub fn compile_set_checked(
        &self,
        specs: Vec<RuleSpec>,
        container: &DependencyMap,
        assumptions: &[Type],
    ) -> Result<super::executor::RuleSet<A, E>, SpecError> {
        let set = self.compile_set(specs)?;
        for rule in set.rules() {
            rule.check_requirements(container, assumptions).map_err(|error| SpecError {
                rule_id: Some(rule.id().to_owned()),
                path: String::new(),
                message: format!("unmet dependencies: {error}"),
            })?;
        }
        Ok(set)
    }
}

