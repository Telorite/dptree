//! Declarative rules: validated JSON specifications compiled into
//! ordinary [`crate::Handler`]s, plus a sequential multi-match executor.
//!
//! Feature `declarative` (off by default; pulls only `serde_json` as an
//! optional dependency). The crate core stays free of Telegram,
//! storage, and VM types: consumers register predicate/action factories
//! over their own context types and error type, publish a
//! [`RuleSpec`] set, and execute it. JSON parsing lives here on the
//! boundary; compiled rules capture validated arguments and never touch
//! JSON in the hot path.
//!
//! ```text
//! RuleSpec (JSON) ──parse/validate──▶ RuleSpec ──Registry::compile_set──▶
//! RuleSet ──execute(event, deps, commit)──▶ ExecutionReport
//! ```
//!
//! Publication mechanisms (filesystem watching, revision storage) belong
//! to the consumer; with feature `hot-reload` a `RuleSet` snapshot can be
//! published through a reloadable route by keeping the executor side
//! behind a `ReloadHandle` whose generations wrap `RuleSet` clones.

pub mod compile;
pub mod executor;
pub mod spec;

pub use compile::{
    ActionFactory, ActionFn, CompiledRule, EvalError, EvalErrorKind, FactoryMeta, OpInfo,
    Predicate, PredicateFactory, PublishCtx, Ref, RefOrLiteral, Registry, TraceEntry,
    TraceOutcome, args, di_type,
};
pub use executor::{
    CommitError, ExecutionReport, OutcomeStatus, RuleOutcome, RuleSet,
};
pub use spec::{
    ActionCall, Condition, Flow, OpCall, RuleSpec, SpecError, parse_rule_set_json,
};
