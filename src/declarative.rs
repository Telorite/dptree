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
//!
//! Factories and compiled closures are `Send + Sync` (unlike the core
//! handler contract, which on `wasm32-unknown-unknown` also admits local
//! non-`Send` callbacks): a wasm consumer cannot register a factory
//! capturing `Rc`/`RefCell` state.

pub mod compile;
pub mod executor;
pub mod spec;

pub use compile::{
    args, di_type, ActionFactory, ActionFn, CompiledRule, EvalError, EvalErrorKind, FactoryMeta,
    OpInfo, Predicate, PredicateFactory, PublishCtx, Ref, RefOrLiteral, Registry, TraceEntry,
    TraceOutcome,
};
pub use executor::{CommitError, ExecutionReport, OutcomeStatus, RuleOutcome, RuleSet};
pub use spec::{parse_rule_set_json, ActionCall, Condition, Flow, OpCall, RuleSpec, SpecError};
