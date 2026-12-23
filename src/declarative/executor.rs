//! Sequential multi-match executor for a compiled rule set.
//!
//! A rule set is an immutable, pre-sorted snapshot. One execution holds
//! a single strong reference to it for the whole event, so a concurrent
//! publication can never mix generations inside one processing. Rules
//! are dispatched one by one through their own handler dispatch — a
//! long list stays a flat loop, never a recursive `branch` chain:
//! `Continue` is a miss, `Break(Ok(plan))` is a match, `Break(Err(..))`
//! is an isolated rule error.
//!
//! A match hands its plan to the commit callback and waits for the
//! outcome. `Flow::Stop` takes effect only after a *successful* commit;
//! a rejected plan is recorded and evaluation continues with the next
//! rule. A systemic commit failure halts the loop and is reported in the
//! execution report. The executor holds no lock of its own across
//! `await`; each rule sees the state committed by its predecessors
//! because commits happen between dispatches.

use std::{
    future::Future,
    ops::ControlFlow,
    sync::{Arc, Mutex},
};

use crate::di::DependencyMap;

use super::{
    compile::{CompiledRule, EvalError, TraceEntry, TraceSink},
    spec::Flow,
};

impl<A: 'static, E: 'static> CompiledRule<A, E> {
    /// Dispatch one indexed rule with a private trace sink. Allows hosts to
    /// refresh scoped dependencies between rules and retry a conflicting read.
    pub async fn evaluate(
        &self,
        mut deps: DependencyMap,
    ) -> (Result<Option<Vec<A>>, EvalError<E>>, Vec<TraceEntry>) {
        let sink = Arc::new(Mutex::new(Vec::new()));
        deps.insert(TraceSink(Arc::clone(&sink)));
        let outcome = match self.handler().dispatch(deps).await {
            ControlFlow::Continue(_) => Ok(None),
            ControlFlow::Break(result) => result.map(Some),
        };
        (outcome, take_trace(&sink))
    }
}

/// Immutable set of compiled rules, sorted by (priority, rule id).
#[derive(Clone)]
pub struct RuleSet<A, E> {
    rules: Arc<Vec<CompiledRule<A, E>>>,
}

impl<A: 'static, E: 'static> RuleSet<A, E> {
    pub(crate) fn from_compiled(rules: Vec<CompiledRule<A, E>>) -> Self {
        RuleSet { rules: Arc::new(rules) }
    }

    /// Compiled rules in evaluation order.
    pub fn rules(&self) -> &[CompiledRule<A, E>] {
        &self.rules
    }

    /// Number of rules in the set.
    pub fn len(&self) -> usize {
        self.rules.len()
    }

    /// Whether the set is empty.
    pub fn is_empty(&self) -> bool {
        self.rules.is_empty()
    }

    /// Executes the set against one event.
    ///
    /// `event_kind` selects rules by exact subscription match; others
    /// are recorded as [`OutcomeStatus::SkippedEventKind`] without being
    /// dispatched. `commit` receives each matched plan in order and must
    /// persist/apply it (state writes, outbox) inside its own
    /// transaction; it is never called concurrently with itself.
    pub async fn execute<CE, Fut, F>(
        &self,
        event_kind: &str,
        deps: DependencyMap,
        commit: F,
    ) -> ExecutionReport<A, E, CE>
    where
        A: Clone,
        F: FnMut(Vec<A>, &CompiledRule<A, E>) -> Fut,
        Fut: Future<Output = Result<(), CommitError<CE>>>,
    {
        // One snapshot for the whole event: even if the owner swaps its
        // current set mid-flight, this execution keeps its generation.
        let rules = Arc::clone(&self.rules);
        let mut commit = commit;
        let mut report = ExecutionReport { outcomes: Vec::new(), halted: false };

        for rule in rules.iter() {
            if rule.on() != event_kind {
                report.outcomes.push(RuleOutcome {
                    rule_id: rule.id().to_owned(),
                    flow: rule.flow(),
                    status: OutcomeStatus::SkippedEventKind,
                    trace: Vec::new(),
                });
                continue;
            }

            let (result, trace) = rule.evaluate(deps.clone()).await;
            let (status, trace) = match result {
                Ok(None) => (OutcomeStatus::Miss, trace),
                Ok(Some(plan)) => {
                    let committed_plan = plan.clone();
                    match commit(plan, rule).await {
                        Ok(()) => (OutcomeStatus::Committed(committed_plan), trace),
                        Err(CommitError::Rejected(error)) => {
                            (OutcomeStatus::Rejected(error), trace)
                        }
                        Err(CommitError::System(error)) => {
                            report.outcomes.push(RuleOutcome {
                                rule_id: rule.id().to_owned(),
                                flow: rule.flow(),
                                status: OutcomeStatus::SystemError(error),
                                trace,
                            });
                            report.halted = true;
                            return report;
                        }
                    }
                }
                Err(error) => {
                    report.halted = matches!(error.kind, super::EvalErrorKind::System(_));
                    (OutcomeStatus::Error(error), trace)
                }
            };

            let stop_after =
                rule.flow() == Flow::Stop && matches!(status, OutcomeStatus::Committed(_));
            report.outcomes.push(RuleOutcome {
                rule_id: rule.id().to_owned(),
                flow: rule.flow(),
                status,
                trace,
            });
            if stop_after || report.halted {
                break;
            }
        }

        report
    }
}

fn take_trace(sink: &Arc<Mutex<Vec<TraceEntry>>>) -> Vec<TraceEntry> {
    sink.lock().unwrap_or_else(|e| e.into_inner()).drain(..).collect()
}

/// How a commit callback may refuse a plan.
#[derive(Clone, Debug)]
pub enum CommitError<CE> {
    /// This plan must not be applied (e.g. permissions); evaluation of
    /// subsequent rules continues.
    Rejected(CE),
    /// The store/system failed; evaluation halts and the report is
    /// marked halted — callers retry the whole event instead of
    /// guessing which later rules may run.
    System(CE),
}

/// Full result of one [`RuleSet::execute`] run.
#[derive(Clone, Debug)]
pub struct ExecutionReport<A, E, CE> {
    /// One outcome per visited rule, in evaluation order. Rules after a
    /// successful `stop` (or a system halt) do not appear.
    pub outcomes: Vec<RuleOutcome<A, E, CE>>,
    /// True when a systemic commit failure stopped execution early.
    pub halted: bool,
}

/// Per-rule record of one execution.
#[derive(Clone, Debug)]
pub struct RuleOutcome<A, E, CE> {
    /// Rule id.
    pub rule_id: String,
    /// Rule flow from its specification.
    pub flow: Flow,
    /// What happened.
    pub status: OutcomeStatus<A, E, CE>,
    /// Per-node condition trace (empty when the rule was not dispatched).
    pub trace: Vec<TraceEntry>,
}

/// What happened to one rule during execution.
#[derive(Clone, Debug)]
pub enum OutcomeStatus<A, E, CE> {
    /// Condition evaluated to false.
    Miss,
    /// Matched and the commit callback accepted the plan (plan kept for
    /// journaling/diagnostics).
    Committed(Vec<A>),
    /// Matched but the commit callback rejected the plan.
    Rejected(CE),
    /// Predicate/action evaluation failed (isolated to this rule).
    Error(EvalError<E>),
    /// Subscription did not match the event kind; never dispatched.
    SkippedEventKind,
    /// Commit callback reported a systemic failure; execution halted.
    SystemError(CE),
}

impl<A, E, CE> RuleOutcome<A, E, CE> {
    /// Whether this rule matched and committed.
    pub fn committed(&self) -> bool {
        matches!(self.status, OutcomeStatus::Committed(_))
    }
}
