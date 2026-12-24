#![cfg(all(feature = "hot-reload", not(target_arch = "wasm32")))]
//! Acceptance tests for T03a (hot reload of a prepared handler subtree).

use std::{
    ops::ControlFlow,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

use dptree::prelude::*;

type Out = &'static str;

fn endpoint_of(value: Out) -> Handler<'static, Out> {
    dptree::endpoint(move || async move { value })
}

#[tokio::test]
async fn swap_is_visible_to_route_clones() {
    let (route, handle) = endpoint_of("a").reloadable();
    let route_clone = route.clone();

    assert_eq!(route_clone.dispatch(dptree::deps![]).await, ControlFlow::Break("a"));

    let previous = handle.replace(endpoint_of("b")).expect("compatible swap");
    // The previous generation is handed back intact.
    assert_eq!(previous.dispatch(dptree::deps![]).await, ControlFlow::Break("a"));
    assert_eq!(route_clone.dispatch(dptree::deps![]).await, ControlFlow::Break("b"));
    assert_eq!(handle.load().dispatch(dptree::deps![]).await, ControlFlow::Break("b"));
}

struct DropCounter(Arc<AtomicUsize>);

impl Drop for DropCounter {
    fn drop(&mut self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn suspended_call_finishes_on_old_generation_and_frees_it() {
    let drops = Arc::new(AtomicUsize::new(0));
    let (gate_tx, gate_rx) = tokio::sync::oneshot::channel::<()>();
    let gate_rx = Arc::new(Mutex::new(Some(gate_rx)));

    let entered = Arc::new(tokio::sync::Notify::new());
    let entered_for_handler = Arc::clone(&entered);
    let counter = DropCounter(Arc::clone(&drops));
    let handler_a: Handler<'static, Out> = dptree::endpoint(move || {
        let gate_rx = Arc::clone(&gate_rx);
        let entered = Arc::clone(&entered_for_handler);
        let _counter = &counter;
        async move {
            let rx = gate_rx.lock().expect("gate lock").take();
            entered.notify_one();
            if let Some(rx) = rx {
                let _ = rx.await;
            }
            "a"
        }
    });

    let (route, handle) = handler_a.reloadable();
    assert_eq!(drops.load(Ordering::SeqCst), 0);

    let suspended = route.clone();
    let task = tokio::spawn(async move { suspended.dispatch(dptree::deps![]).await });

    // Deterministically wait until the call is suspended inside "a".
    entered.notified().await;

    let previous = handle.replace(endpoint_of("b")).expect("compatible swap");
    drop(previous);
    // The snapshot held by the suspended call alone keeps "a" alive.
    assert_eq!(
        drops.load(Ordering::SeqCst),
        0,
        "generation a must survive while its call is suspended"
    );

    // The in-flight call still finishes as "a" ...
    gate_tx.send(()).expect("release gate");
    assert_eq!(task.await.expect("task"), ControlFlow::Break("a"));
    // ... and once it is done, generation "a" state is destroyed.
    assert_eq!(drops.load(Ordering::SeqCst), 1, "old generation must be freed");

    // The next entry sees the new generation.
    assert_eq!(route.dispatch(dptree::deps![]).await, ControlFlow::Break("b"));
}

#[tokio::test]
async fn chain_continuation_runs_exactly_once_and_swap_changes_filter() {
    let hits = Arc::new(AtomicUsize::new(0));
    let cont_hits = Arc::clone(&hits);

    let positive: Handler<'static, Out> = dptree::filter(|x: i32| x > 0);
    let (route, handle) = positive.reloadable();

    let tree: Handler<'static, Out> = dptree::entry().chain(route).endpoint(move || {
        let cont_hits = Arc::clone(&cont_hits);
        async move {
            cont_hits.fetch_add(1, Ordering::SeqCst);
            "continued"
        }
    });

    assert_eq!(tree.dispatch(dptree::deps![5i32]).await, ControlFlow::Break("continued"));
    assert_eq!(hits.load(Ordering::SeqCst), 1);

    // Decline before the swap: continuation still must not run.
    let declined = tree.dispatch(dptree::deps![-3i32]).await;
    assert!(matches!(declined, ControlFlow::Continue(_)));
    assert_eq!(hits.load(Ordering::SeqCst), 1);

    // Filter declines: continuation must not run, dispatch falls through.
    let negative: Handler<'static, Out> = dptree::filter(|_: i32| false);
    handle.replace(negative).expect("compatible swap");
    let fell_through = tree.dispatch(dptree::deps![5i32]).await;
    assert!(matches!(fell_through, ControlFlow::Continue(_)));
    assert_eq!(hits.load(Ordering::SeqCst), 1, "continuation ran extra time");
}

#[tokio::test]
async fn branch_break_and_fallthrough_survive_swap() {
    let a: Handler<'static, Out> = dptree::filter(|x: i32| x == 1).endpoint(|| async { "one" });
    let (route, handle) = a.reloadable();

    let tree: Handler<'static, Out> =
        dptree::entry().branch(route).branch(dptree::endpoint(|| async { "fallback" }));

    assert_eq!(tree.dispatch(dptree::deps![1i32]).await, ControlFlow::Break("one"));
    assert_eq!(tree.dispatch(dptree::deps![2i32]).await, ControlFlow::Break("fallback"));

    // Same signature shape (filter + endpoint) but matches 2 now.
    let b: Handler<'static, Out> = dptree::filter(|x: i32| x == 2).endpoint(|| async { "two" });
    handle.replace(b).expect("compatible swap");

    assert_eq!(tree.dispatch(dptree::deps![2i32]).await, ControlFlow::Break("two"));
    assert_eq!(tree.dispatch(dptree::deps![1i32]).await, ControlFlow::Break("fallback"));
}

#[tokio::test]
async fn local_projection_bindings_do_not_leak_through_route() {
    // Projection binds an i64 derived from the input; the inner handler
    // declines, so the branch falls through. The projected binding must
    // not be visible after the branch (whole-environment rollback, #6),
    // while the original input binding survives.
    let inner: Handler<'static, Out> = dptree::filter(|_: i64| false);
    let (route, handle) = inner.reloadable();

    let projected = dptree::filter_map(|x: i32| Some(i64::from(x))).chain(route);

    let tree: Handler<'static, Out> = dptree::entry().branch(projected);

    let ControlFlow::Continue(env) = tree.dispatch(dptree::deps![7i32]).await else {
        panic!("declining branch must fall through");
    };
    assert!(env.try_get::<i64>().is_none(), "projected binding leaked");
    assert_eq!(*env.get::<i32>(), 7);

    // After a swap the same rollback contract holds.
    let inner2: Handler<'static, Out> = dptree::filter(|_: i64| false);
    handle.replace(inner2).expect("compatible swap");
    let ControlFlow::Continue(env) = tree.dispatch(dptree::deps![8i32]).await else {
        panic!("declining branch must fall through after swap");
    };
    assert!(env.try_get::<i64>().is_none());
    assert_eq!(*env.get::<i32>(), 8);
}

#[tokio::test]
async fn incompatible_handler_is_rejected_without_touching_current() {
    let (route, handle) = endpoint_of("a").reloadable();
    let expected = handle.expected_signature().clone();

    // A filter has a different signature (it may continue) than an endpoint.
    let candidate: Handler<'static, Out> = dptree::filter(|_: i32| true);
    let Err(rejected) = handle.replace(candidate) else {
        panic!("incompatible candidate must be rejected");
    };
    assert_ne!(*rejected.0.sig(), *handle.expected_signature());
    let rejected = rejected.into_handler();

    // Current generation untouched; rejected handler handed back usable.
    assert_eq!(route.dispatch(dptree::deps![3i32]).await, ControlFlow::Break("a"));
    assert!(matches!(rejected.dispatch(dptree::deps![3i32]).await, ControlFlow::Continue(_)));
    assert_eq!(*handle.expected_signature(), expected);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_dispatch_and_replace_never_mix_or_panic() {
    const DISPATCHES_PER_TASK: usize = 20_000;
    // Generations are observable pairs: A matches input 1, B matches
    // input 2, anything else falls through to the fallback branch. A
    // mixed load (filter from A, endpoint from B) would produce the
    // forbidden pairings (1 -> "B") or (2 -> "A").
    fn generation_a() -> Handler<'static, Out> {
        dptree::filter(|x: i32| x == 1).endpoint(|| async { "A" })
    }
    fn generation_b() -> Handler<'static, Out> {
        dptree::filter(|x: i32| x == 2).endpoint(|| async { "B" })
    }
    let (route, handle) = generation_a().reloadable();
    let tree: Handler<'static, Out> =
        dptree::entry().branch(route).branch(dptree::endpoint(|| async { "F" }));

    let mut tasks = Vec::new();
    for _ in 0..8 {
        let tree = tree.clone();
        tasks.push(tokio::spawn(async move {
            for i in 0..DISPATCHES_PER_TASK {
                let input = if i % 2 == 0 { 1 } else { 2 };
                match tree.dispatch(dptree::deps![input]).await {
                    ControlFlow::Break("A") => {
                        assert_eq!(input, 1, "mixed generation: B filter, A endpoint")
                    }
                    ControlFlow::Break("B") => {
                        assert_eq!(input, 2, "mixed generation: A filter, B endpoint")
                    }
                    ControlFlow::Break("F") => {}
                    ControlFlow::Break(other) => panic!("foreign output: {other}"),
                    ControlFlow::Continue(_) => panic!("branch route fell through past fallback"),
                }
            }
        }));
    }

    for i in 0..200 {
        if i % 2 == 0 {
            handle.replace(generation_b()).expect("compatible swap");
        } else {
            handle.replace(generation_a()).expect("compatible swap");
        }
        if i % 10 == 0 {
            tokio::time::sleep(std::time::Duration::from_millis(1)).await;
        }
    }

    for task in tasks {
        tokio::time::timeout(std::time::Duration::from_secs(30), task)
            .await
            .expect("dispatch task timed out")
            .expect("dispatch task");
    }
}

#[tokio::test]
async fn handle_clone_publishes_to_same_route() {
    let (route, handle) = endpoint_of("a").reloadable();
    let handle_clone = handle.clone();
    handle_clone.replace(endpoint_of("b")).expect("compatible swap via clone");
    assert_eq!(route.dispatch(dptree::deps![]).await, ControlFlow::Break("b"));
}

#[tokio::test]
async fn depth_and_continues_mismatches_are_rejected() {
    // Depth: inspect (depth 1) vs inspect.chain(inspect) (depth 3), same
    // empty signature — must be rejected on depth alone.
    let (route, handle) = dptree::inspect(|| ()).reloadable();
    let deep: Handler<'static, ()> = dptree::inspect(|| ()).chain(dptree::inspect(|| ()));
    assert!(handle.replace(deep).is_err(), "deeper candidate must be rejected");
    drop(route);

    // Continues-only mismatch: endpoint (continues=false) vs inspect
    // (continues=true), both with no obligations.
    let (route, handle) = endpoint_of("a").reloadable();
    let inspect_only: Handler<'static, Out> = dptree::inspect(|| ());
    assert!(handle.replace(inspect_only).is_err(), "continues mismatch must be rejected");
    assert_eq!(route.dispatch(dptree::deps![]).await, ControlFlow::Break("a"));
}

#[test]
fn mismatched_description_is_rejected() {
    use std::collections::HashSet;

    use dptree::description::{EventKind, InterestSet};

    #[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
    enum Kind {
        A,
        B,
    }
    impl EventKind for Kind {
        fn full_set() -> HashSet<Self> {
            HashSet::from([Kind::A, Kind::B])
        }
        fn empty_set() -> HashSet<Self> {
            HashSet::new()
        }
    }

    fn filter_kind(filtered: HashSet<Kind>) -> Handler<'static, (), InterestSet<Kind>> {
        dptree::filter_with_description(InterestSet::new_filter(filtered), |k: Kind| {
            matches!(k, Kind::A)
        })
    }

    let (_route, handle) = filter_kind(HashSet::from([Kind::A])).reloadable();
    // Same signature and depth, different advertised event kinds.
    assert!(
        handle.replace(filter_kind(HashSet::from([Kind::B]))).is_err(),
        "description mismatch must be rejected"
    );
    // Identical description is accepted.
    handle
        .replace(filter_kind(HashSet::from([Kind::A])))
        .expect("matching description must be accepted");
}

#[cfg(feature = "diagnostics")]
#[tokio::test]
async fn reloadable_graph_describes_stable_boundary_not_stale_generation() {
    use dptree::handler_graph::GraphNodeKind;

    let initial: Handler<'static, Out> =
        dptree::endpoint(|_: i32| async { "old" }).with_graph_label("old-generation");
    let (route, handle) = initial.reloadable();
    let route = route.with_graph_label("reload-boundary");
    let tree = dptree::entry().branch(route.clone());
    let graph_before = tree.handler_graph();
    let boundary = route.handler_graph();
    assert_eq!(boundary.nodes.len(), 1);
    assert!(boundary.edges.is_empty());
    assert_eq!(boundary.nodes[0].kind, GraphNodeKind::Reloadable);
    assert!(boundary.nodes[0].kind.callback_is_opaque());
    assert_eq!(boundary.nodes[0].label, Some("reload-boundary"));
    assert_eq!(boundary.nodes[0].leaf_signature.as_ref(), Some(&boundary.root_signature));
    assert_eq!(boundary.root_signature.required_type_names, vec![std::any::type_name::<i32>()]);
    let old_graph = handle.load().handler_graph();
    assert_eq!(old_graph.nodes[0].label, Some("old-generation"));
    assert_eq!(tree.dispatch(dptree::deps![1i32]).await, ControlFlow::Break("old"));

    let replacement: Handler<'static, Out> =
        dptree::endpoint(|_: i32| async { "new" }).with_graph_label("new-generation");
    let previous = handle.replace(replacement).expect("compatible swap");
    assert_eq!(previous.handler_graph(), old_graph);
    assert_eq!(handle.load().handler_graph().nodes[0].label, Some("new-generation"));
    assert_eq!(tree.handler_graph(), graph_before);
    assert_eq!(route.handler_graph(), boundary);
    assert_eq!(tree.dispatch(dptree::deps![1i32]).await, ControlFlow::Break("new"));
}
