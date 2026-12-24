#![cfg(all(feature = "declarative", not(target_arch = "wasm32")))]
//! T01/T02/T03 acceptance tests with the bundle's own fixtures.

use std::{
    collections::HashMap,
    ops::ControlFlow,
    sync::{Arc, Mutex},
};

use dptree::{
    declarative::{
        args, di_type, parse_rule_set_json, CommitError, Condition, EvalError, EvalErrorKind,
        FactoryMeta, Flow, OutcomeStatus, Predicate, Ref, RefOrLiteral, Registry, RuleSpec,
        SpecError, TraceOutcome,
    },
    prelude::*,
    HandlerSignature, Type,
};
use serde_json::Value;

const RULES_JSON: &str = include_str!("declarative_fixtures/rules.json");
const CASES_JSON: &str = include_str!("declarative_fixtures/cases.json");

#[derive(Clone, Debug)]
struct Event {
    text: Option<String>,
    user: String,
    reply_user: Option<String>,
    topic: String,
    chat: String,
    at: i64,
}

impl Event {
    fn command(&self) -> String {
        self.text.as_deref().unwrap_or("").trim().to_lowercase()
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Act {
    Interaction { actor: String, verb: String, target: String },
    Reply(String),
    Put(String, i64),
}

type TestError = String;
type Cooldowns = Arc<Mutex<HashMap<(String, String), i64>>>;

fn missing_event() -> EvalError<TestError> {
    EvalError { path: String::new(), kind: EvalErrorKind::MissingDependency(di_type::<Event>()) }
}

fn event_pred<F>(f: F) -> Predicate<TestError>
where
    F: Fn(&Event) -> Result<bool, TestError> + Send + Sync + 'static,
{
    Arc::new(move |deps: &DependencyMap| {
        let event = deps.try_get::<Event>().ok_or_else(missing_event)?;
        f(&event).map_err(|e| EvalError { path: String::new(), kind: EvalErrorKind::Predicate(e) })
    })
}

fn fold(text: &str) -> String {
    // Test-local fold (production NFKC fold is T04's job): lowercase and
    // keep letters only, which covers the bundle fixtures.
    text.chars().filter_map(|c| c.to_lowercase().next()).filter(|c| c.is_alphabetic()).collect()
}

fn resolve_ref(reference: &Ref, event: &Event) -> Result<String, TestError> {
    match reference {
        Ref::User => Ok(event.user.clone()),
        Ref::Command => Ok(event.command()),
        Ref::ReplyUser => event.reply_user.clone().ok_or_else(|| "missing $replyUser".to_owned()),
        Ref::Topic => Ok(event.topic.clone()),
        Ref::Chat => Ok(event.chat.clone()),
    }
}

fn resolve(value: &RefOrLiteral, event: &Event) -> Result<String, TestError> {
    value.resolve(|reference| resolve_ref(reference, event))
}

fn bundle_registry() -> Registry<Act, TestError> {
    let mut registry = Registry::new();

    registry
        .predicate_fn(
            "text.present",
            FactoryMeta::new("text is present").requires::<Event>(),
            |args, ctx| {
                args::no_unknown(args, ctx, &[])?;
                Ok(event_pred(|e| Ok(e.text.as_deref().is_some_and(|t| !t.is_empty()))))
            },
        )
        .expect("register text.present");
    registry
        .predicate_fn(
            "text.fold_contains",
            FactoryMeta::new("folded text contains needle").requires::<Event>(),
            |args, ctx| {
                args::no_unknown(args, ctx, &["needle"])?;
                let needle = args::string(args, ctx, "needle")?;
                let needle = fold(&needle);
                Ok(event_pred(move |e| {
                    Ok(e.text.as_deref().is_some_and(|t| fold(t).contains(&needle)))
                }))
            },
        )
        .expect("register text.fold_contains");
    registry
        .predicate_fn(
            "reply.other",
            FactoryMeta::new("reply to another user").requires::<Event>(),
            |args, ctx| {
                args::no_unknown(args, ctx, &[])?;
                Ok(event_pred(|e| Ok(e.reply_user.as_deref().is_some_and(|other| other != e.user))))
            },
        )
        .expect("register reply.other");
    registry
        .predicate_fn(
            "text.command",
            FactoryMeta::new("normalised command is one of").requires::<Event>(),
            |args, ctx| {
                args::no_unknown(args, ctx, &["one_of"])?;
                let one_of = args::string_array(args, ctx, "one_of")?;
                Ok(event_pred(move |e| Ok(one_of.iter().any(|c| c == &e.command()))))
            },
        )
        .expect("register text.command");
    registry
        .predicate_fn(
            "topic.eq",
            FactoryMeta::new("topic equals value").requires::<Event>(),
            |args, ctx| {
                args::no_unknown(args, ctx, &["value"])?;
                let value = args::string(args, ctx, "value")?;
                Ok(event_pred(move |e| Ok(e.topic == value)))
            },
        )
        .expect("register topic.eq");
    registry
        .predicate_fn(
            "cooldown.ready",
            FactoryMeta::new("cooldown elapsed for key")
                .requires::<Event>()
                .requires::<Cooldowns>()
                .allows_ref("key"),
            |args, ctx| {
                args::no_unknown(args, ctx, &["key"])?;
                let key = args::ref_or_literal(&args::string(args, ctx, "key")?);
                Ok(Arc::new(move |deps: &DependencyMap| {
                    let event = deps.try_get::<Event>().ok_or_else(missing_event)?;
                    let cooldowns = deps.try_get::<Cooldowns>().ok_or_else(|| EvalError {
                        path: String::new(),
                        kind: EvalErrorKind::MissingDependency(di_type::<Cooldowns>()),
                    })?;
                    let resolved = resolve(&key, &event).map_err(|e| EvalError {
                        path: String::new(),
                        kind: EvalErrorKind::Predicate(e),
                    })?;
                    let until = cooldowns
                        .lock()
                        .expect("cooldowns poisoned")
                        .get(&(event.chat.clone(), resolved))
                        .copied()
                        .unwrap_or(0);
                    Ok(event.at >= until)
                }))
            },
        )
        .expect("register cooldown.ready");

    registry
        .action_fn(
            "interaction",
            FactoryMeta::new("interaction between actor and target")
                .requires::<Event>()
                .allows_ref("actor")
                .allows_ref("verb")
                .allows_ref("target"),
            |args, ctx| {
                args::no_unknown(args, ctx, &["actor", "verb", "target"])?;
                let actor = args::ref_or_literal(&args::string(args, ctx, "actor")?);
                let verb = args::ref_or_literal(&args::string(args, ctx, "verb")?);
                let target = args::ref_or_literal(&args::string(args, ctx, "target")?);
                Ok(Arc::new(move |deps: &DependencyMap| {
                    let event = deps.try_get::<Event>().ok_or_else(missing_event)?;
                    Ok(Act::Interaction {
                        actor: resolve(&actor, &event).map_err(action_error)?,
                        verb: resolve(&verb, &event).map_err(action_error)?,
                        target: resolve(&target, &event).map_err(action_error)?,
                    })
                }))
            },
        )
        .expect("register interaction");
    registry
        .action_fn("reply", FactoryMeta::new("reply with fixed text"), |args, ctx| {
            args::no_unknown(args, ctx, &["text"])?;
            let text = args::string(args, ctx, "text")?;
            Ok(Arc::new(move |_deps: &DependencyMap| Ok(Act::Reply(text.clone()))))
        })
        .expect("register reply");
    registry
        .action_fn(
            "cooldown.start",
            FactoryMeta::new("start cooldown for key").requires::<Event>().allows_ref("key"),
            |args, ctx| {
                args::no_unknown(args, ctx, &["key", "seconds"])?;
                let key = args::ref_or_literal(&args::string(args, ctx, "key")?);
                let seconds = args::integer(args, ctx, "seconds")?;
                Ok(Arc::new(move |deps: &DependencyMap| {
                    let event = deps.try_get::<Event>().ok_or_else(missing_event)?;
                    let resolved = resolve(&key, &event).map_err(action_error)?;
                    Ok(Act::Put(resolved, event.at + seconds))
                }))
            },
        )
        .expect("register cooldown.start");

    registry
}

fn action_error(message: TestError) -> EvalError<TestError> {
    EvalError { path: String::new(), kind: EvalErrorKind::Action(0, message) }
}

fn act_to_json(act: &Act) -> Vec<String> {
    match act {
        Act::Interaction { actor, verb, target } => {
            vec!["interaction".into(), actor.clone(), verb.clone(), target.clone()]
        }
        Act::Reply(text) => vec!["reply".into(), text.clone()],
        Act::Put(key, until) => vec!["put".into(), key.clone(), until.to_string()],
    }
}

// ---- T01: parse, round-trip, error reporting -------------------------

#[test]
fn round_trip_preserves_bundle_rules() {
    let specs = parse_rule_set_json(RULES_JSON).expect("bundle rules parse");
    assert_eq!(specs.len(), 3);
    let original: Value = serde_json::from_str(RULES_JSON).expect("fixture json");
    for (spec, original_rule) in specs.iter().zip(original.as_array().expect("array")) {
        assert_eq!(&spec.to_json_value(), original_rule, "round-trip {}", spec.id);
        let reparsed =
            dptree::declarative::RuleSpec::from_json_value(&spec.to_json_value()).expect("reparse");
        assert_eq!(&reparsed, spec);
    }
}

#[test]
fn spec_errors_carry_rule_id_and_path_without_panicking() {
    let cases: Vec<(&str, &str, &str)> = vec![
        // (json, expected path, expected rule_id)
        (
            r#"{"v":1,"id":"r","on":"message.created","when":{"op":"x"},"then":[{"op":"y"}],"bogus":1}"#,
            "bogus",
            "r",
        ),
        (
            r#"{"v":2,"id":"r","on":"message.created","when":{"op":"x"},"then":[{"op":"y"}]}"#,
            "v",
            "r",
        ),
        (
            r#"{"v":1,"id":"r","on":"message.created","when":{"all":[]},"then":[{"op":"y"}]}"#,
            "when.all",
            "r",
        ),
        (
            r#"{"v":1,"id":"r","on":"message.created","when":{"all":[{"op":"x"}],"op":"y"},"then":[{"op":"y"}]}"#,
            "when",
            "r",
        ),
        (r#"{"v":1,"id":"r","on":"message.created","when":{"op":"x"},"then":[]}"#, "then", "r"),
    ];
    for (json, path, rule_id) in cases {
        let error = dptree::declarative::RuleSpec::from_json_str(json).expect_err("must reject");
        assert_eq!(error.path, path, "json: {json}");
        assert_eq!(error.rule_id.as_deref(), Some(rule_id), "json: {json}");
        assert!(error.to_string().contains(rule_id), "{error}");
    }

    // Garbage of many shapes: errors, never panics.
    for garbage in ["", "[]", "42", "\"x\"", "{\"when\":", "{\"v\":1}"] {
        assert!(dptree::declarative::RuleSpec::from_json_str(garbage).is_err(), "{garbage:?}");
    }
}

#[test]
fn duplicate_ids_and_depth_are_rejected() {
    let dup = r#"[
      {"v":1,"id":"a","on":"e","when":{"op":"x"},"then":[{"op":"y"}]},
      {"v":1,"id":"a","on":"e","when":{"op":"x"},"then":[{"op":"y"}]}
    ]"#;
    let error = parse_rule_set_json(dup).expect_err("duplicate ids");
    assert_eq!(error.rule_id.as_deref(), Some("a"));

    let mut deep = r#"{"op":"x"}"#.to_owned();
    for _ in 0..40 {
        deep = format!(r#"{{"not":{deep}}}"#);
    }
    let json = format!(r#"{{"v":1,"id":"deep","on":"e","when":{deep},"then":[{{"op":"y"}}]}}"#);
    let error = dptree::declarative::RuleSpec::from_json_str(&json).expect_err("too deep");
    assert!(error.message.contains("nesting"), "{error}");
}

#[test]
fn compile_errors_carry_path_and_refs_are_typed() {
    let registry = bundle_registry();

    // Unknown predicate op, path into the tree.
    let specs = parse_rule_set_json(
        r#"[{"v":1,"id":"r","on":"message.created","when":{"all":[{"op":"text.present"},{"op":"nope.op"}]},"then":[{"op":"reply","text":"hi"}]}]"#,
    )
    .expect("parse");
    let error = registry.compile_set(specs).map(|_| ()).expect_err("unknown op");
    assert_eq!(error.path, "when.all[1].op");
    assert_eq!(error.rule_id.as_deref(), Some("r"));

    // Reference in a predicate argument that does not allow refs.
    let specs = parse_rule_set_json(
        r#"[{"v":1,"id":"r","on":"message.created","when":{"op":"text.fold_contains","needle":"$user"},"then":[{"op":"reply","text":"hi"}]}]"#,
    )
    .expect("parse");
    let error = registry.compile_set(specs).map(|_| ()).expect_err("$ref forbidden");
    assert_eq!(error.path, "when.needle");

    // Unknown reference name in an action.
    let specs = parse_rule_set_json(
        r#"[{"v":1,"id":"r","on":"message.created","when":{"op":"text.present"},"then":[{"op":"interaction","actor":"$user","verb":"$command","target":"$boss"}]}]"#,
    )
    .expect("parse");
    let error = registry.compile_set(specs).map(|_| ()).expect_err("unknown $ref");
    assert_eq!(error.path, "then[0].target");

    // Unknown argument field for a known op.
    let specs = parse_rule_set_json(
        r#"[{"v":1,"id":"r","on":"message.created","when":{"op":"text.present","extra":1},"then":[{"op":"reply","text":"hi"}]}]"#,
    )
    .expect("parse");
    let error = registry.compile_set(specs).map(|_| ()).expect_err("unknown arg");
    assert_eq!(error.path, "when.extra");
}

// ---- T02/T07 corpus: all 12 bundle cases through the Rust executor ---

#[tokio::test]
async fn all_twelve_bundle_cases_match_expected_plans() {
    let registry = bundle_registry();
    let specs = parse_rule_set_json(RULES_JSON).expect("bundle rules");
    let set = registry.compile_set(specs).expect("compile bundle rules");
    assert_eq!(set.rules().len(), 3);

    let cooldowns: Cooldowns = Arc::new(Mutex::new(HashMap::new()));
    let cases: Value = serde_json::from_str(CASES_JSON).expect("fixture cases");

    for case in cases.as_array().expect("cases array") {
        let input = case.get("input").expect("input");
        let event = Event {
            text: input.get("text").and_then(Value::as_str).map(str::to_owned),
            user: input.get("user").and_then(Value::as_str).unwrap_or("1").to_owned(),
            reply_user: input.get("replyUser").and_then(Value::as_str).map(str::to_owned),
            topic: input.get("topic").and_then(Value::as_str).unwrap_or("7").to_owned(),
            chat: input.get("chat").and_then(Value::as_str).unwrap_or("A").to_owned(),
            at: input.get("at").and_then(Value::as_i64).unwrap_or(100),
        };
        let event_kind = if input.get("kind").and_then(Value::as_str) == Some("edit") {
            "message.edited"
        } else {
            "message.created"
        };
        let chat = event.chat.clone();
        let cooldowns = Arc::clone(&cooldowns);
        let collected: Arc<Mutex<Vec<Act>>> = Arc::new(Mutex::new(Vec::new()));
        let collected_sink = Arc::clone(&collected);

        let deps = dptree::deps![event, cooldowns.clone()];
        let report = set
            .execute(event_kind, deps, move |plan, _rule| {
                let cooldowns = Arc::clone(&cooldowns);
                let collected = Arc::clone(&collected_sink);
                let chat = chat.clone();
                async move {
                    for act in &plan {
                        if let Act::Put(key, until) = act {
                            cooldowns
                                .lock()
                                .expect("cooldowns poisoned")
                                .insert((chat.clone(), key.clone()), *until);
                        }
                    }
                    collected.lock().expect("collected poisoned").extend(plan);
                    Ok::<(), CommitError<String>>(())
                }
            })
            .await;

        let want: Vec<Vec<String>> = case
            .get("want")
            .expect("want")
            .as_array()
            .expect("want array")
            .iter()
            .map(|row| {
                row.as_array()
                    .expect("want row")
                    .iter()
                    .map(|cell| match cell {
                        Value::String(s) => s.clone(),
                        Value::Number(n) => n.to_string(),
                        other => panic!("unexpected want cell {other}"),
                    })
                    .collect()
            })
            .collect();
        let got: Vec<Vec<String>> =
            collected.lock().expect("collected").iter().map(act_to_json).collect();
        assert_eq!(got, want, "case {case}");
        assert!(!report.halted);
    }
}

#[tokio::test]
async fn standalone_handler_breaks_continues_and_preserves_env() {
    let registry = bundle_registry();
    let specs = parse_rule_set_json(RULES_JSON).expect("rules");
    let set = registry.compile_set(specs).expect("compile");
    let social = set.rules().iter().find(|r| r.id() == "social").expect("social");
    let handler = social.handler();

    let hit = Event {
        text: Some("похвалить".into()),
        user: "1".into(),
        reply_user: Some("2".into()),
        topic: "7".into(),
        chat: "A".into(),
        at: 100,
    };
    match handler.dispatch(dptree::deps![hit]).await {
        ControlFlow::Break(Ok(plan)) => assert_eq!(
            plan,
            vec![Act::Interaction {
                actor: "1".into(),
                verb: "похвалить".into(),
                target: "2".into()
            }]
        ),
        other => panic!("expected matched plan, got {other:?}"),
    }

    let miss = Event {
        text: Some("похвалить".into()),
        user: "2".into(),
        reply_user: Some("2".into()),
        topic: "7".into(),
        chat: "A".into(),
        at: 100,
    };
    match handler.dispatch(dptree::deps![miss]).await {
        ControlFlow::Continue(env) => {
            // Input environment passes through untouched.
            assert_eq!(env.get::<Event>().user, "2");
        }
        other => panic!("expected fallthrough, got {other:?}"),
    }
}

#[tokio::test]
async fn trace_records_skipped_after_short_circuit() {
    let registry = bundle_registry();
    let specs = parse_rule_set_json(
        r#"[{"v":1,"id":"t","on":"message.created","when":{"all":[{"op":"text.present"},{"op":"topic.eq","value":"7"}]},"then":[{"op":"reply","text":"hi"}]}]"#,
    )
    .expect("parse");
    let set = registry.compile_set(specs).expect("compile");
    let event = Event {
        text: None,
        user: "1".into(),
        reply_user: None,
        topic: "7".into(),
        chat: "A".into(),
        at: 0,
    };
    let report = set
        .execute("message.created", dptree::deps![event], |_plan, _rule| async {
            Ok::<(), CommitError<String>>(())
        })
        .await;
    let outcome = &report.outcomes[0];
    assert!(matches!(outcome.status, OutcomeStatus::Miss));
    let outcomes: Vec<TraceOutcome> =
        outcome.trace.iter().map(|entry| entry.outcome.clone()).collect();
    assert_eq!(outcomes, vec![TraceOutcome::Miss, TraceOutcome::Skipped, TraceOutcome::Miss]);
    assert_eq!(outcome.trace[1].op.as_deref(), Some("topic.eq"));
}

// ---- T02: fallible publication check (try_type_check) ----------------

#[test]
fn publication_check_rejects_missing_dependencies() {
    let registry = bundle_registry();
    let specs = parse_rule_set_json(RULES_JSON).expect("rules");
    let set = registry.compile_set(specs.clone()).expect("compile unchecked");

    for rule in set.rules() {
        let error = rule.check_requirements(&dptree::deps![], &[]).expect_err("Event is required");
        assert!(error.missing.iter().any(|ty| ty.id == di_type::<Event>().id), "{error:?}");
    }

    let event = Event {
        text: None,
        user: "1".into(),
        reply_user: None,
        topic: "7".into(),
        chat: "A".into(),
        at: 0,
    };
    let cooldowns: Cooldowns = Arc::new(Mutex::new(HashMap::new()));
    let checked = registry
        .compile_set_checked(specs.clone(), &dptree::deps![event, cooldowns], &[])
        .expect("all requirements provided");
    assert_eq!(checked.rules().len(), 3);

    let error = registry
        .compile_set_checked(specs, &dptree::deps![], &[])
        .map(|_| ())
        .expect_err("checked compile must reject");
    assert!(error.message.contains("unmet"), "{error}");
}

#[test]
#[should_panic]
fn type_check_still_panics_on_missing() {
    let registry = bundle_registry();
    let specs = parse_rule_set_json(RULES_JSON).expect("rules");
    let set = registry.compile_set(specs).expect("compile");
    dptree::type_check(set.rules()[0].handler().sig(), &dptree::deps![], &[]);
}

// ---- T03: multi-match executor semantics -----------------------------

fn abc_registry() -> Registry<Act, TestError> {
    let mut registry = Registry::new();
    registry
        .predicate_fn("test.always", FactoryMeta::new("always"), |args, ctx| {
            args::no_unknown(args, ctx, &[])?;
            Ok(Arc::new(|_deps| Ok(true)))
        })
        .expect("always");
    registry
        .predicate_fn("test.never", FactoryMeta::new("never"), |args, ctx| {
            args::no_unknown(args, ctx, &[])?;
            Ok(Arc::new(|_deps| Ok(false)))
        })
        .expect("never");
    registry
        .predicate_fn("test.explode", FactoryMeta::new("explodes"), |args, ctx| {
            args::no_unknown(args, ctx, &[])?;
            Ok(Arc::new(|_deps| {
                Err(EvalError {
                    path: String::new(),
                    kind: EvalErrorKind::Predicate("boom".to_owned()),
                })
            }))
        })
        .expect("explode");
    registry
        .action_fn("test.mark", FactoryMeta::new("mark"), |args, ctx| {
            args::no_unknown(args, ctx, &["name"])?;
            let name = args::string(args, ctx, "name")?;
            Ok(Arc::new(move |_deps| Ok(Act::Reply(name.clone()))))
        })
        .expect("mark");
    registry
}

fn abc_specs(b_when: &str) -> Vec<dptree::declarative::RuleSpec> {
    parse_rule_set_json(&format!(
        r#"[
          {{"v":1,"id":"c","on":"e","priority":30,"flow":"continue","when":{{"op":"test.always"}},"then":[{{"op":"test.mark","name":"c"}}]}},
          {{"v":1,"id":"a","on":"e","priority":10,"flow":"continue","when":{{"op":"test.always"}},"then":[{{"op":"test.mark","name":"a"}}]}},
          {{"v":1,"id":"b","on":"e","priority":20,"flow":"stop","when":{{"op":"{b_when}"}},"then":[{{"op":"test.mark","name":"b"}}]}}
        ]"#
    ))
    .expect("abc specs parse")
}

fn outcome_ids<A, E, CE>(report: &dptree::declarative::ExecutionReport<A, E, CE>) -> Vec<String> {
    report.outcomes.iter().map(|o| o.rule_id.clone()).collect()
}

#[tokio::test]
async fn executor_stop_after_successful_commit_only() {
    let registry = abc_registry();

    // A=continue, B=stop, C=continue, all match → A, B.
    let set = registry.compile_set(abc_specs("test.always")).expect("compile");
    let report = set
        .execute("e", dptree::deps![], |_plan, _rule| async { Ok::<(), CommitError<String>>(()) })
        .await;
    assert_eq!(outcome_ids(&report), vec!["a", "b"]);
    assert!(report.outcomes.iter().all(|o| o.committed()));
    assert!(!report.halted);

    // B misses → A, C.
    let set = registry.compile_set(abc_specs("test.never")).expect("compile");
    let report = set
        .execute("e", dptree::deps![], |_plan, _rule| async { Ok::<(), CommitError<String>>(()) })
        .await;
    assert_eq!(outcome_ids(&report), vec!["a", "b", "c"]);
    assert!(matches!(report.outcomes[1].status, OutcomeStatus::Miss));

    // B commit rejected → A, C; rejection is in the journal.
    let set = registry.compile_set(abc_specs("test.always")).expect("compile");
    let report = set
        .execute("e", dptree::deps![], |plan, _rule| async move {
            if plan == vec![Act::Reply("b".into())] {
                Err(CommitError::Rejected("denied".to_owned()))
            } else {
                Ok(())
            }
        })
        .await;
    assert_eq!(outcome_ids(&report), vec!["a", "b", "c"]);
    assert!(matches!(&report.outcomes[1].status, OutcomeStatus::Rejected(msg) if msg == "denied"));
    assert!(report.outcomes[2].committed());
}

#[tokio::test]
async fn executor_isolates_rule_errors_and_halts_on_system_commit_failure() {
    let registry = abc_registry();

    // Error ≠ miss: r1 explodes, r2 still runs and commits.
    let specs = parse_rule_set_json(
        r#"[
          {"v":1,"id":"boom","on":"e","priority":1,"when":{"op":"test.explode"},"then":[{"op":"test.mark","name":"x"}]},
          {"v":1,"id":"ok","on":"e","priority":2,"when":{"op":"test.always"},"then":[{"op":"test.mark","name":"y"}]}
        ]"#,
    )
    .expect("parse");
    let set = registry.compile_set(specs).expect("compile");
    let report = set
        .execute("e", dptree::deps![], |_plan, _rule| async { Ok::<(), CommitError<String>>(()) })
        .await;
    assert!(matches!(report.outcomes[0].status, OutcomeStatus::Error(_)));
    assert!(report.outcomes[1].committed());

    // not(error) stays an error, never a miss.
    let specs = parse_rule_set_json(
        r#"[{"v":1,"id":"n","on":"e","when":{"not":{"op":"test.explode"}},"then":[{"op":"test.mark","name":"x"}]}]"#,
    )
    .expect("parse");
    let set = registry.compile_set(specs).expect("compile");
    let report = set
        .execute("e", dptree::deps![], |_plan, _rule| async { Ok::<(), CommitError<String>>(()) })
        .await;
    assert!(matches!(report.outcomes[0].status, OutcomeStatus::Error(_)));

    // Systemic commit failure halts before later rules.
    let set = registry.compile_set(abc_specs("test.always")).expect("compile");
    let report = set
        .execute("e", dptree::deps![], |plan, _rule| async move {
            if plan == vec![Act::Reply("a".into())] {
                Err(CommitError::System("db down".to_owned()))
            } else {
                Ok(())
            }
        })
        .await;
    assert!(report.halted);
    assert_eq!(outcome_ids(&report), vec!["a"]);
    assert!(matches!(report.outcomes[0].status, OutcomeStatus::SystemError(_)));
}

#[tokio::test]
async fn executor_skips_other_event_kinds_and_orders_by_priority_then_id() {
    let registry = abc_registry();
    let specs = parse_rule_set_json(
        r#"[
          {"v":1,"id":"b","on":"other","priority":5,"when":{"op":"test.always"},"then":[{"op":"test.mark","name":"b"}]},
          {"v":1,"id":"a","on":"e","priority":5,"when":{"op":"test.always"},"then":[{"op":"test.mark","name":"a"}]},
          {"v":1,"id":"c","on":"e","priority":1,"when":{"op":"test.always"},"then":[{"op":"test.mark","name":"c"}]}
        ]"#,
    )
    .expect("parse");
    let set = registry.compile_set(specs).expect("compile");
    // Sorted: c(1), a(5), b(5) — id breaks the priority tie.
    let ids: Vec<&str> = set.rules().iter().map(|r| r.id()).collect();
    assert_eq!(ids, vec!["c", "a", "b"]);

    let report = set
        .execute("e", dptree::deps![], |_plan, _rule| async { Ok::<(), CommitError<String>>(()) })
        .await;
    assert!(matches!(report.outcomes[2].status, OutcomeStatus::SkippedEventKind));
}

#[tokio::test]
async fn invalid_set_does_not_displace_working_one() {
    let registry = abc_registry();
    let working = registry.compile_set(abc_specs("test.always")).expect("compile");

    let broken = parse_rule_set_json(
        r#"[{"v":1,"id":"x","on":"e","when":{"op":"missing.op"},"then":[{"op":"test.mark","name":"x"}]}]"#,
    )
    .expect("parse");
    assert!(registry.compile_set(broken).is_err());

    let report = working
        .execute("e", dptree::deps![], |_plan, _rule| async { Ok::<(), CommitError<String>>(()) })
        .await;
    assert_eq!(outcome_ids(&report), vec!["a", "b"]);
}

#[tokio::test]
async fn long_rule_list_executes_without_recursive_branching() {
    let registry = abc_registry();
    let mut json = String::from("[");
    for i in 0..2000 {
        if i > 0 {
            json.push(',');
        }
        json.push_str(&format!(
            r#"{{"v":1,"id":"r{i:04}","on":"e","priority":{i},"when":{{"op":"test.never"}},"then":[{{"op":"test.mark","name":"x"}}]}}"#
        ));
    }
    json.push(']');
    let specs = parse_rule_set_json(&json).expect("parse 2000");
    let set = registry.compile_set(specs).expect("compile 2000");
    let report = set
        .execute("e", dptree::deps![], |_plan, _rule| async { Ok::<(), CommitError<String>>(()) })
        .await;
    assert_eq!(report.outcomes.len(), 2000);
    assert!(report.outcomes.iter().all(|o| matches!(o.status, OutcomeStatus::Miss)));
}

#[test]
fn registry_metadata_lists_operations() {
    let registry = bundle_registry();
    let predicates: Vec<String> =
        registry.predicates().iter().map(|info| info.name.clone()).collect();
    assert!(predicates.contains(&"text.command".to_owned()));
    assert!(predicates.contains(&"cooldown.ready".to_owned()));
    let actions: Vec<String> = registry.actions().iter().map(|info| info.name.clone()).collect();
    assert_eq!(actions.len(), 3);
    let _types: Vec<Type> = vec![di_type::<Event>()];
}

#[allow(dead_code)]
fn _spec_error_type(_: SpecError) {}

#[test]
fn rejects_duplicate_json_keys_and_escaped_duplicates() {
    let dup = r#"{"v":1,"id":"a","on":"e","priority":1,"priority":9,"when":{"op":"test.always"},"then":[{"op":"test.mark","name":"x"}]}"#;
    let err = RuleSpec::from_json_str(dup).expect_err("duplicate priority must fail");
    assert!(err.message.contains("duplicate"), "unexpected: {err}");

    let esc_dup = r#"{"v":1,"id":"a","on":"e","when":{"op":"test.always","a":1,"\u0061":2},"then":[{"op":"test.mark","name":"x"}]}"#;
    let err = RuleSpec::from_json_str(esc_dup).expect_err("escaped duplicate key must fail");
    assert!(err.message.contains("duplicate"), "unexpected: {err}");

    let set_dup = r#"[{"v":1,"id":"a","on":"e","when":{"op":"test.always"},"then":[{"op":"test.mark","name":"x"}]},{"v":1,"id":"a","on":"e","when":{"op":"test.always"},"then":[{"op":"test.mark","name":"y"}]}]"#;
    let err = parse_rule_set_json(set_dup).expect_err("duplicate rule id must fail");
    assert_eq!(err.path, "rules[1].id");
}

#[test]
fn rejects_unknown_sibling_fields_on_group_and_not_nodes() {
    for raw in [
        r#"{"v":1,"id":"r","on":"e","when":{"all":[{"op":"test.always"}],"extra":1},"then":[{"op":"test.mark","name":"x"}]}"#,
        r#"{"v":1,"id":"r","on":"e","when":{"any":[{"op":"test.always"}],"extra":true},"then":[{"op":"test.mark","name":"x"}]}"#,
        r#"{"v":1,"id":"r","on":"e","when":{"not":{"op":"test.always"},"extra":null},"then":[{"op":"test.mark","name":"x"}]}"#,
    ] {
        let err = RuleSpec::from_json_str(raw).expect_err("extra sibling field must fail");
        assert!(err.path.ends_with(".extra"), "unexpected path: {err}");
    }
}

#[test]
fn rejects_excessive_json_nesting_and_programmatic_invalid_spec() {
    let deep = format!(
        r#"{{"v":1,"id":"r","on":"e","when":{{"op":"test.always","a":{}{}}},"then":[{{"op":"test.mark","name":"x"}}]}}"#,
        "[".repeat(50),
        "]".repeat(50)
    );
    assert!(RuleSpec::from_json_str(&deep).is_err());

    let registry = abc_registry();
    let bad = RuleSpec {
        v: 1,
        id: "empty".into(),
        on: "e".into(),
        priority: 1,
        flow: Flow::Continue,
        when: Condition::All(vec![]),
        then: vec![],
    };
    assert!(registry.compile_rule(&bad).is_err());
}

#[test]
fn check_refs_recurses_objects_allows_literal_dollar_and_escapes() {
    let mut registry: Registry<String, String> = Registry::new();
    registry
        .predicate_fn("pred", FactoryMeta::new("p").allows_ref("meta"), |_args, _ctx| {
            Ok(Arc::new(|_| Ok(true)))
        })
        .unwrap();
    registry
        .action_fn("reply", FactoryMeta::new("literal reply"), |args, ctx| {
            let text = args::string(args, ctx, "text")?;
            Ok(Arc::new(move |_| Ok(text.clone())))
        })
        .unwrap();

    // Literal `$USD` in non-ref field is allowed.
    let ok = RuleSpec::from_json_str(
        r#"{"v":1,"id":"r","on":"e","when":{"op":"pred","meta":{"nested":"$$user ok $topic"}},"then":[{"op":"reply","text":"Price in $USD"}]}"#,
    )
    .unwrap();
    assert!(registry.compile_rule(&ok).is_ok());

    // Unknown `$bad` inside nested object of ref-enabled field is rejected with
    // exact path.
    let bad = RuleSpec::from_json_str(
        r#"{"v":1,"id":"r","on":"e","when":{"op":"pred","meta":{"arr":[{"k":"$bad"}]}},"then":[{"op":"reply","text":"ok"}]}"#,
    )
    .unwrap();
    let err = registry.compile_rule(&bad).err().expect("nested $bad must fail");
    assert_eq!(err.path, "when.meta.arr[0].k");

    // Escaped template resolves `$$user` to literal `$user`.
    let resolved = args::ref_or_literal("cost=$$user id=$user")
        .resolve::<String>(|r| Ok(format!("<{}>", r.name())))
        .unwrap();
    assert_eq!(resolved, "cost=$user id=<user>");
}

#[tokio::test]
async fn trace_emits_not_recursive_skips_short_circuit_and_action_index() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_ref = Arc::clone(&calls);

    let mut registry: Registry<String, String> = Registry::new();
    registry
        .predicate_fn("is_false", FactoryMeta::new("false"), |_a, _c| Ok(Arc::new(|_| Ok(false))))
        .unwrap();
    registry
        .predicate_fn("is_true", FactoryMeta::new("true"), |_a, _c| Ok(Arc::new(|_| Ok(true))))
        .unwrap();
    registry
        .predicate_fn("counted", FactoryMeta::new("counted"), move |_a, _c| {
            let c = Arc::clone(&calls_ref);
            Ok(Arc::new(move |_| {
                c.fetch_add(1, Ordering::SeqCst);
                Ok(true)
            }))
        })
        .unwrap();
    registry
        .action_fn("ok", FactoryMeta::new("ok"), |_a, _c| Ok(Arc::new(|_| Ok("ok".to_owned()))))
        .unwrap();
    registry
        .action_fn("boom", FactoryMeta::new("boom"), |_a, _c| {
            Ok(Arc::new(|_| {
                Err(EvalError {
                    path: String::new(),
                    kind: EvalErrorKind::Action(0, "boom".to_owned()),
                })
            }))
        })
        .unwrap();

    // Verify `all` short-circuits nested skipped leaves and records reason.
    let spec = RuleSpec::from_json_str(
        r#"{"v":1,"id":"sc","on":"e","when":{"all":[{"op":"is_false"},{"any":[{"op":"counted"},{"not":{"op":"counted"}}]}]},"then":[{"op":"ok"}]}"#,
    )
    .unwrap();
    let set = registry.compile_set(vec![spec]).unwrap();
    assert!(matches!(
        set.rules()[0].handler().sig(),
        HandlerSignature::Other { continues: false, .. }
    ));
    let report = set
        .execute("e", dptree::deps![], |_p, _r| async { Ok::<(), CommitError<String>>(()) })
        .await;
    assert_eq!(calls.load(Ordering::SeqCst), 0, "short-circuited branch must not run");
    let skipped: Vec<_> =
        report.outcomes[0].trace.iter().filter(|e| e.outcome == TraceOutcome::Skipped).collect();
    assert_eq!(skipped.len(), 4);
    assert_eq!(report.outcomes[0].trace.len(), 6);
    let skipped: Vec<_> =
        skipped.into_iter().filter(|e| e.op.as_deref() == Some("counted")).collect();
    assert_eq!(skipped.len(), 2, "both nested leaves must be recorded as skipped");
    assert!(skipped.iter().all(|e| e.op.as_deref() == Some("counted") && e.reason.is_some()));

    // Verify `not` emits its own negated entry.
    let not_spec = RuleSpec::from_json_str(
        r#"{"v":1,"id":"n","on":"e","when":{"not":{"op":"is_true"}},"then":[{"op":"ok"}]}"#,
    )
    .unwrap();
    let set = registry.compile_set(vec![not_spec]).unwrap();
    let report = set
        .execute("e", dptree::deps![], |_p, _r| async { Ok::<(), CommitError<String>>(()) })
        .await;
    assert!(report.outcomes[0]
        .trace
        .iter()
        .any(|e| e.path == "when" && e.outcome == TraceOutcome::Miss && e.reason.is_some()));

    // Verify second failing action (`then[1]`) reports Action(1, _).
    let act_spec = RuleSpec::from_json_str(
        r#"{"v":1,"id":"a","on":"e","when":{"op":"is_true"},"then":[{"op":"ok"},{"op":"boom"}]}"#,
    )
    .unwrap();
    let set = registry.compile_set(vec![act_spec]).unwrap();
    let report = set
        .execute("e", dptree::deps![], |_p, _r| async { Ok::<(), CommitError<String>>(()) })
        .await;
    match &report.outcomes[0].status {
        OutcomeStatus::Error(err) => {
            assert_eq!(err.path, "then[1]");
            assert!(matches!(err.kind, EvalErrorKind::Action(1, ref m) if m == "boom"));
        }
        other => panic!("expected action error, got {other:?}"),
    }
}

#[test]
fn try_type_check_missing_is_sorted_by_label() {
    #[derive(Clone)]
    struct Zeta;
    #[derive(Clone)]
    struct Alpha;
    let h: dptree::Handler<'static, ()> =
        dptree::entry().filter(|_: Zeta| true).endpoint(|_: Alpha| async {});
    let err = dptree::try_type_check(h.sig(), &dptree::deps![], &[])
        .expect_err("must report missing deps");
    let names: Vec<&str> = err.missing.iter().map(|t| t.name).collect();
    let mut sorted = names.clone();
    sorted.sort();
    assert_eq!(names, sorted);
}
#[tokio::test]
async fn duplicate_factory_is_non_mutating_and_read_failure_halts() {
    let mut registry = abc_registry();
    assert!(registry
        .predicate_fn("test.always", FactoryMeta::new("bad"), |_, _| Ok(Arc::new(|_| Ok(false))))
        .is_err());
    assert!(registry
        .action_fn("test.mark", FactoryMeta::new("bad"), |_, _| Ok(Arc::new(|_| Ok(Act::Reply(
            "bad".into()
        )))))
        .is_err());
    registry
        .predicate_fn("storage", FactoryMeta::new("read").schema(&[], &["e"]), |_, _| {
            Ok(Arc::new(|_| {
                Err(EvalError {
                    path: String::new(),
                    kind: EvalErrorKind::System("offline".into()),
                })
            }))
        })
        .unwrap();
    let mut specs = abc_specs("storage");
    let set = registry.compile_set(specs.clone()).unwrap();
    let report = set
        .execute("e", dptree::deps![], |plan, _| {
            assert_eq!(plan, vec![Act::Reply("a".into())]);
            async { Ok::<_, CommitError<String>>(()) }
        })
        .await;
    assert!(report.halted);
    assert_eq!(outcome_ids(&report), ["a", "b"]);
    specs[2].on = "timer.fired".into();
    assert!(registry.compile_rule(&specs[2]).is_err());
    specs[2].on = "e".into();
    for key in ["extra", "all", "any", "not"] {
        let mut spec = specs[2].clone();
        if let dptree::declarative::Condition::Op(c) = &mut spec.when {
            c.args.insert(key.into(), Value::Null);
        }
        assert!(registry.compile_rule(&spec).is_err());
    }
    assert_eq!(
        args::ref_or_literal("₽=$$5").resolve::<String>(|_| unreachable!()).unwrap(),
        "₽=$5"
    );
}

#[tokio::test]
async fn all_any_not_exhaustive_truth_and_error_order() {
    // All 27 ternary inputs, both short-circuit operators and two levels of
    // negation.
    let mut reg = abc_registry();
    let reads = Arc::new(std::sync::Mutex::new(Vec::new()));
    let kinds = ["false", "true", "error"];
    for (i, key) in kinds.iter().enumerate() {
        let reads = reads.clone();
        reg.predicate_fn(key, FactoryMeta::new("probe"), move |_, _| {
            let reads = reads.clone();
            Ok(Arc::new(move |_| {
                reads.lock().unwrap().push(i);
                match i {
                    0 => Ok(false),
                    1 => Ok(true),
                    _ => Err(EvalError {
                        path: String::new(),
                        kind: EvalErrorKind::Predicate("input".into()),
                    }),
                }
            }))
        })
        .unwrap();
    }
    for a in 0..3 {
        for b in 0..3 {
            for c in 0..3 {
                let input = serde_json::json!({"v":1,"id":"logic","on":"e","when":{"not":{"all":[{"op":kinds[a]},{"any":[{"op":kinds[b]},{"not":{"op":kinds[c]}}]}]}},"then":[{"op":"test.mark","name":"ok"}]});
                let rule = reg.compile_rule(&RuleSpec::from_json_value(&input).unwrap()).unwrap();
                let (actual, trace) = rule.evaluate(dptree::deps![]).await;
                let expected = match (a, b, c) {
                    (0, _, _) => Some(true),
                    (1, 1, _) => Some(false),
                    (1, 0, 0) => Some(false),
                    (1, 0, 1) => Some(true),
                    _ => None,
                };
                assert_eq!(actual.ok().map(|plan| plan.is_some()), expected);
                let count = if a != 1 {
                    1
                } else if b != 0 {
                    2
                } else {
                    3
                };
                assert_eq!(std::mem::take(&mut *reads.lock().unwrap()), [a, b, c][..count]);
                assert_eq!(trace.len(), 7);
            }
        }
    }
}

#[test]
fn precheck_errors_carry_rule_id_regardless_of_key_order() {
    // Duplicate key before `id` is scanned.
    let err = RuleSpec::from_json_str(
        r#"{"priority":1,"priority":2,"id":"late-dup","on":"e","when":{"op":"test.always"},"then":[{"op":"test.mark","name":"x"}]}"#,
    )
    .unwrap_err();
    assert_eq!(err.rule_id.as_deref(), Some("late-dup"), "{err}");

    // Deep nesting inside a member that precedes `id`.
    let deep = format!(
        r#"{{"v":1,"when":{{"not":{}}},"id":"late-deep","on":"e","then":[{{"op":"test.mark","name":"x"}}]}}"#,
        "{\"not\":".repeat(45) + &"}".repeat(45)
    );
    let err = RuleSpec::from_json_str(&deep).unwrap_err();
    assert_eq!(err.rule_id.as_deref(), Some("late-deep"), "{err}");

    // Missing comma after `id`.
    let err = RuleSpec::from_json_str(r#"{"v":1,"id":"late-comma" "on":"e"}"#).unwrap_err();
    assert_eq!(err.rule_id.as_deref(), Some("late-comma"), "{err}");

    // Multibyte id within the char limit is attribution, not bytes.
    let wide_id = "₽".repeat(100);
    let raw = format!(
        r#"{{"priority":1,"priority":2,"id":"{wide_id}","on":"e","when":{{"op":"test.always"}},"then":[{{"op":"test.mark","name":"x"}}]}}"#
    );
    let err = RuleSpec::from_json_str(&raw).unwrap_err();
    assert_eq!(err.rule_id.as_deref(), Some(wide_id.as_str()), "{err}");
}

#[test]
fn rule_set_semantic_errors_carry_index_prefix() {
    let raw = r#"[
      {"v":1,"id":"ok","on":"e","when":{"op":"test.always"},"then":[{"op":"test.mark","name":"x"}]},
      {"v":1,"id":"bad","on":"e","flow":"sideways","when":{"op":"test.always"},"then":[{"op":"test.mark","name":"x"}]}
    ]"#;
    let err = parse_rule_set_json(raw).unwrap_err();
    assert!(err.path.starts_with("rules[1]."), "unexpected path: {err}");
    assert_eq!(err.rule_id.as_deref(), Some("bad"));
}

#[test]
fn reserved_key_asymmetry_between_predicates_and_actions_is_intentional() {
    // Predicate arg `all` is ambiguous with a group node: rejected.
    let pred = r#"{"v":1,"id":"r","on":"e","when":{"op":"test.always","all":1},"then":[{"op":"test.mark","name":"x"}]}"#;
    assert!(RuleSpec::from_json_str(pred).is_err());
    // Action nodes are flat: only `op` is reserved there.
    let act = r#"{"v":1,"id":"r","on":"e","when":{"op":"test.always"},"then":[{"op":"test.mark","name":"x","all":1,"any":2,"not":3}]}"#;
    let spec = RuleSpec::from_json_str(act).expect("action group-named args allowed");
    let round_trip = spec.to_json_value();
    let reparsed = RuleSpec::from_json_value(&round_trip).expect("round trip");
    assert_eq!(reparsed.then[0].args.get("all"), Some(&serde_json::json!(1)));
}

#[tokio::test]
async fn trace_order_is_post_order_for_evaluated_and_skipped_groups() {
    let reg = abc_registry();
    // `all` short-circuits on `f`; the skipped `any` subtree must record
    // children before the group entry, matching evaluated subtrees.
    let input = serde_json::json!({"v":1,"id":"ord","on":"e","when":{"all":[{"op":"test.never"},{"any":[{"op":"test.always"},{"not":{"op":"test.always"}}]}]},"then":[{"op":"test.mark","name":"x"}]});
    let rule = reg.compile_rule(&RuleSpec::from_json_value(&input).unwrap()).unwrap();
    let (_outcome, trace) = rule.evaluate(dptree::deps![]).await;
    let paths: Vec<&str> = trace.iter().map(|t| t.path.as_str()).collect();
    let any_pos = paths.iter().position(|p| *p == "when.all[1]").expect("any entry");
    let child_pos = paths.iter().position(|p| *p == "when.all[1].any[1]").expect("not child");
    assert!(child_pos < any_pos, "skipped group must follow its children: {paths:?}");
    let first_pos = paths.iter().position(|p| *p == "when.all[0]").expect("first leaf");
    let root_pos = paths.iter().position(|p| *p == "when").expect("root group");
    assert!(first_pos < root_pos, "evaluated group must follow children: {paths:?}");
}

#[tokio::test]
async fn not_error_entry_has_no_negated_reason() {
    let reg = abc_registry();
    let input = serde_json::json!({"v":1,"id":"nerr","on":"e","when":{"not":{"op":"test.explode"}},"then":[{"op":"test.mark","name":"x"}]});
    let rule = reg.compile_rule(&RuleSpec::from_json_value(&input).unwrap()).unwrap();
    let (_outcome, trace) = rule.evaluate(dptree::deps![]).await;
    let not_entry = trace
        .iter()
        .find(|t| t.op.as_deref() == Some("not"))
        .unwrap_or_else(|| panic!("no not entry in {trace:?}"));
    assert_eq!(not_entry.op.as_deref(), Some("not"));
    assert_eq!(not_entry.reason, None, "error outcome must not claim negation: {not_entry:?}");
}
