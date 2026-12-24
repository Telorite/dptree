#![cfg(all(feature = "diagnostics", not(target_arch = "wasm32")))]

use dptree::{
    Handler, HandlerDescription, HandlerSignature, MAX_HANDLER_DEPTH, PollContext, deps,
    description::Unspecified,
    handler_graph::{GraphEdgeRole, GraphNodeId, GraphNodeKind},
};
use std::{
    ops::ControlFlow,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

struct CountContext(Arc<AtomicUsize>);

impl PollContext for CountContext {
    type Guard<'a> = ();

    fn enter(&self) -> Self::Guard<'_> {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

#[tokio::test]
async fn composition_snapshot_does_not_run_code_or_change_fallthrough() {
    let calls = Arc::new(AtomicUsize::new(0));
    let chain_gate: Handler<_> = dptree::filter(|n: i32| n > 3).with_graph_label("chain guard");
    let branch_gate =
        dptree::filter_async_with_description(Unspecified::entry(), |n: i32| async move { n == 1 })
            .with_graph_label("branch guard");
    let effect = calls.clone();
    let endpoint = dptree::endpoint(move || {
        let effect = effect.clone();
        async move {
            effect.fetch_add(1, Ordering::SeqCst);
            "ok"
        }
    })
    .with_graph_label("reply");
    let chain = chain_gate.chain(endpoint.clone());
    let branch = dptree::entry().branch(branch_gate).chain(endpoint);
    let context_polls = Arc::new(AtomicUsize::new(0));
    let counter = context_polls.clone();
    let context = branch.with_poll_context(move || {
        let _ = counter.fetch_add(1, Ordering::SeqCst);
        let counter = counter.clone();
        async move { CountContext(counter) }
    });
    let signature = context.sig().clone();
    let graph = context.handler_graph();

    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert_eq!(context_polls.load(Ordering::SeqCst), 0);
    assert_eq!(graph, context.clone().handler_graph());
    assert_eq!(context.sig(), &signature);
    assert_eq!(graph.root_signature.required_type_names, vec!["i32"]);
    assert_eq!(
        graph.nodes.iter().map(|n| n.kind).collect::<Vec<_>>(),
        vec![
            GraphNodeKind::PollContext,
            GraphNodeKind::Chain,
            GraphNodeKind::Branch,
            GraphNodeKind::Entry,
            GraphNodeKind::Guard,
            GraphNodeKind::Endpoint,
        ],
    );
    assert_eq!(graph.edges[0].role, GraphEdgeRole::ContextInner);
    assert!(graph.edges.iter().any(|e| e.role == GraphEdgeRole::BranchNested));
    assert!(graph.edges.iter().any(|e| e.role == GraphEdgeRole::ChainNext));
    assert!(graph.nodes[4].kind.callback_is_opaque());
    assert_eq!(graph.nodes[4].label, Some("branch guard"));
    assert_eq!(graph.nodes[4].leaf_signature.as_ref().unwrap().required_type_names, vec!["i32"],);

    let ControlFlow::Continue(returned) = chain.dispatch(deps![0_i32]).await else {
        panic!("left chain guard must skip the right operand")
    };
    assert_eq!(*returned.get::<i32>(), 0);
    assert_eq!(calls.load(Ordering::SeqCst), 0);

    // The branch RHS misses; its Continue must reach the outer continuation.
    assert_eq!(context.dispatch(deps![0_i32]).await, ControlFlow::Break("ok"));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert!(context_polls.load(Ordering::SeqCst) >= 2); // factory + poll
}

#[tokio::test]
async fn opaque_custom_and_fallible_callbacks_do_not_leak_or_run_during_snapshot() {
    let custom_calls = Arc::new(AtomicUsize::new(0));
    let effect = custom_calls.clone();
    let custom: Handler<Result<(), &'static str>> = dptree::from_fn_with_description(
        Unspecified::user_defined(),
        move |env, _| {
            let effect = effect.clone();
            async move {
                effect.fetch_add(1, Ordering::SeqCst);
                ControlFlow::Continue(env)
            }
        },
        HandlerSignature::Other {
            obligations: Default::default(),
            guaranteed_outcomes: Default::default(),
            conditional_outcomes: Default::default(),
            continues: false,
        },
    )
    .with_graph_label("opaque");
    let graph = custom.handler_graph();
    assert_eq!(graph.nodes.len(), 1);
    assert_eq!(graph.nodes[0].kind, GraphNodeKind::Opaque);
    assert!(graph.nodes[0].kind.callback_is_opaque());
    assert_eq!(custom_calls.load(Ordering::SeqCst), 0);

    let fallible: Handler<_> = dptree::try_filter_async(|| async { Err::<bool, _>("stop") });
    let pipe = fallible.branch(custom);
    let graph = pipe.handler_graph();
    assert_eq!(graph.nodes[1].kind, GraphNodeKind::Guard);
    assert_eq!(graph.nodes[2].kind, GraphNodeKind::Opaque);
    assert_eq!(pipe.dispatch(deps![]).await, ControlFlow::Break(Err("stop")));
    assert_eq!(custom_calls.load(Ordering::SeqCst), 0);
}

#[test]
fn shared_subtrees_have_deterministic_occurrences_and_labels_are_clone_local() {
    let shared: Handler<()> = dptree::filter_map(|n: i32| Some(n.to_string()))
        .inspect(|_: String| ())
        .with_graph_label("shared");
    let tree = shared.clone().chain(shared.clone().with_graph_label("right"));
    let graph = tree.handler_graph();
    assert_eq!(tree.handler_graph(), graph);
    assert_eq!(graph.nodes.len(), 7);
    assert_eq!(graph.nodes[1].label, Some("shared"));
    assert_eq!(graph.nodes[4].label, Some("right"));
    assert_eq!(graph.nodes[2].kind, GraphNodeKind::Projection);
    assert_eq!(graph.nodes[3].kind, GraphNodeKind::Inspect);
    assert_eq!(graph.nodes[5].kind, GraphNodeKind::Projection);
    assert_eq!(graph.nodes[6].kind, GraphNodeKind::Inspect);
    assert_eq!(
        graph.nodes.iter().map(|n| n.id).collect::<Vec<_>>(),
        (0..7).map(GraphNodeId).collect::<Vec<_>>()
    );
    assert_eq!(shared.handler_graph().nodes[0].label, Some("shared"));
}

#[test]
fn near_cap_snapshot_and_drop_preserve_the_existing_limit() {
    let root: Handler<()> = dptree::entry();
    let tree =
        (0..(MAX_HANDLER_DEPTH - 1) / 2).fold(root, |tree, _| tree.chain(dptree::inspect(|| ())));
    let graph = tree.handler_graph();
    assert_eq!(graph.nodes.len() + 1, MAX_HANDLER_DEPTH as usize);
    assert_eq!(graph.nodes.len(), graph.edges.len() + 1);
    assert_eq!(tree.clone().handler_graph(), graph);
    let excessive = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        tree.clone().branch(dptree::inspect(|| ()))
    }));
    assert!(excessive.is_err());
    drop(tree);
}
