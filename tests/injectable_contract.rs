use dptree::{deps, di::{Asyncify, DependencyMap, Injectable}, Handler, Type};
use std::{collections::BTreeSet, ops::ControlFlow, sync::{Arc, atomic::{AtomicUsize, Ordering}}};

#[derive(Clone)]
struct Slot<const N: usize>(u8);

fn check<F, Args>(f: F, env: &DependencyMap, expected: &[u8], types: &[Type])
where F: Injectable<Vec<u8>, Args> {
    assert_eq!(F::input_types(), types.iter().copied().collect::<BTreeSet<_>>());
    assert_eq!(F::obligations().keys().copied().collect::<BTreeSet<_>>(), F::input_types());
    let bound = f.inject(env);
    for _ in 0..2 {
        assert_eq!(futures::executor::block_on(bound()).as_slice(), expected);
    }
}

#[test]
fn sync_and_async_injection_all_supported_arities() {
    let env = deps![Slot::<0>(10), Slot::<1>(11), Slot::<2>(12), Slot::<3>(13), Slot::<4>(14), Slot::<5>(15), Slot::<6>(16), Slot::<7>(17), Slot::<8>(18), Slot::<9>(19), Slot::<10>(20), Slot::<11>(21)];
    check(Asyncify(Vec::new), &env, &[], &[]);
    check(|| async move { vec![] }, &env, &[], &[]);
    check(Asyncify(|a0: Slot<0>| vec![a0.0]), &env, &[10], &[Type::of::<Slot<0>>()]);
    check(|a0: Slot<0>| async move { vec![a0.0] }, &env, &[10], &[Type::of::<Slot<0>>()]);
    check(Asyncify(|a0: Slot<0>, a1: Slot<1>| vec![a0.0, a1.0]), &env, &[10, 11], &[Type::of::<Slot<0>>(), Type::of::<Slot<1>>()]);
    check(|a0: Slot<0>, a1: Slot<1>| async move { vec![a0.0, a1.0] }, &env, &[10, 11], &[Type::of::<Slot<0>>(), Type::of::<Slot<1>>()]);
    check(Asyncify(|a0: Slot<0>, a1: Slot<1>, a2: Slot<2>| vec![a0.0, a1.0, a2.0]), &env, &[10, 11, 12], &[Type::of::<Slot<0>>(), Type::of::<Slot<1>>(), Type::of::<Slot<2>>()]);
    check(|a0: Slot<0>, a1: Slot<1>, a2: Slot<2>| async move { vec![a0.0, a1.0, a2.0] }, &env, &[10, 11, 12], &[Type::of::<Slot<0>>(), Type::of::<Slot<1>>(), Type::of::<Slot<2>>()]);
    check(Asyncify(|a0: Slot<0>, a1: Slot<1>, a2: Slot<2>, a3: Slot<3>| vec![a0.0, a1.0, a2.0, a3.0]), &env, &[10, 11, 12, 13], &[Type::of::<Slot<0>>(), Type::of::<Slot<1>>(), Type::of::<Slot<2>>(), Type::of::<Slot<3>>()]);
    check(|a0: Slot<0>, a1: Slot<1>, a2: Slot<2>, a3: Slot<3>| async move { vec![a0.0, a1.0, a2.0, a3.0] }, &env, &[10, 11, 12, 13], &[Type::of::<Slot<0>>(), Type::of::<Slot<1>>(), Type::of::<Slot<2>>(), Type::of::<Slot<3>>()]);
    check(Asyncify(|a0: Slot<0>, a1: Slot<1>, a2: Slot<2>, a3: Slot<3>, a4: Slot<4>| vec![a0.0, a1.0, a2.0, a3.0, a4.0]), &env, &[10, 11, 12, 13, 14], &[Type::of::<Slot<0>>(), Type::of::<Slot<1>>(), Type::of::<Slot<2>>(), Type::of::<Slot<3>>(), Type::of::<Slot<4>>()]);
    check(|a0: Slot<0>, a1: Slot<1>, a2: Slot<2>, a3: Slot<3>, a4: Slot<4>| async move { vec![a0.0, a1.0, a2.0, a3.0, a4.0] }, &env, &[10, 11, 12, 13, 14], &[Type::of::<Slot<0>>(), Type::of::<Slot<1>>(), Type::of::<Slot<2>>(), Type::of::<Slot<3>>(), Type::of::<Slot<4>>()]);
    check(Asyncify(|a0: Slot<0>, a1: Slot<1>, a2: Slot<2>, a3: Slot<3>, a4: Slot<4>, a5: Slot<5>| vec![a0.0, a1.0, a2.0, a3.0, a4.0, a5.0]), &env, &[10, 11, 12, 13, 14, 15], &[Type::of::<Slot<0>>(), Type::of::<Slot<1>>(), Type::of::<Slot<2>>(), Type::of::<Slot<3>>(), Type::of::<Slot<4>>(), Type::of::<Slot<5>>()]);
    check(|a0: Slot<0>, a1: Slot<1>, a2: Slot<2>, a3: Slot<3>, a4: Slot<4>, a5: Slot<5>| async move { vec![a0.0, a1.0, a2.0, a3.0, a4.0, a5.0] }, &env, &[10, 11, 12, 13, 14, 15], &[Type::of::<Slot<0>>(), Type::of::<Slot<1>>(), Type::of::<Slot<2>>(), Type::of::<Slot<3>>(), Type::of::<Slot<4>>(), Type::of::<Slot<5>>()]);
    check(Asyncify(|a0: Slot<0>, a1: Slot<1>, a2: Slot<2>, a3: Slot<3>, a4: Slot<4>, a5: Slot<5>, a6: Slot<6>| vec![a0.0, a1.0, a2.0, a3.0, a4.0, a5.0, a6.0]), &env, &[10, 11, 12, 13, 14, 15, 16], &[Type::of::<Slot<0>>(), Type::of::<Slot<1>>(), Type::of::<Slot<2>>(), Type::of::<Slot<3>>(), Type::of::<Slot<4>>(), Type::of::<Slot<5>>(), Type::of::<Slot<6>>()]);
    check(|a0: Slot<0>, a1: Slot<1>, a2: Slot<2>, a3: Slot<3>, a4: Slot<4>, a5: Slot<5>, a6: Slot<6>| async move { vec![a0.0, a1.0, a2.0, a3.0, a4.0, a5.0, a6.0] }, &env, &[10, 11, 12, 13, 14, 15, 16], &[Type::of::<Slot<0>>(), Type::of::<Slot<1>>(), Type::of::<Slot<2>>(), Type::of::<Slot<3>>(), Type::of::<Slot<4>>(), Type::of::<Slot<5>>(), Type::of::<Slot<6>>()]);
    check(Asyncify(|a0: Slot<0>, a1: Slot<1>, a2: Slot<2>, a3: Slot<3>, a4: Slot<4>, a5: Slot<5>, a6: Slot<6>, a7: Slot<7>| vec![a0.0, a1.0, a2.0, a3.0, a4.0, a5.0, a6.0, a7.0]), &env, &[10, 11, 12, 13, 14, 15, 16, 17], &[Type::of::<Slot<0>>(), Type::of::<Slot<1>>(), Type::of::<Slot<2>>(), Type::of::<Slot<3>>(), Type::of::<Slot<4>>(), Type::of::<Slot<5>>(), Type::of::<Slot<6>>(), Type::of::<Slot<7>>()]);
    check(|a0: Slot<0>, a1: Slot<1>, a2: Slot<2>, a3: Slot<3>, a4: Slot<4>, a5: Slot<5>, a6: Slot<6>, a7: Slot<7>| async move { vec![a0.0, a1.0, a2.0, a3.0, a4.0, a5.0, a6.0, a7.0] }, &env, &[10, 11, 12, 13, 14, 15, 16, 17], &[Type::of::<Slot<0>>(), Type::of::<Slot<1>>(), Type::of::<Slot<2>>(), Type::of::<Slot<3>>(), Type::of::<Slot<4>>(), Type::of::<Slot<5>>(), Type::of::<Slot<6>>(), Type::of::<Slot<7>>()]);
    check(Asyncify(|a0: Slot<0>, a1: Slot<1>, a2: Slot<2>, a3: Slot<3>, a4: Slot<4>, a5: Slot<5>, a6: Slot<6>, a7: Slot<7>, a8: Slot<8>| vec![a0.0, a1.0, a2.0, a3.0, a4.0, a5.0, a6.0, a7.0, a8.0]), &env, &[10, 11, 12, 13, 14, 15, 16, 17, 18], &[Type::of::<Slot<0>>(), Type::of::<Slot<1>>(), Type::of::<Slot<2>>(), Type::of::<Slot<3>>(), Type::of::<Slot<4>>(), Type::of::<Slot<5>>(), Type::of::<Slot<6>>(), Type::of::<Slot<7>>(), Type::of::<Slot<8>>()]);
    check(|a0: Slot<0>, a1: Slot<1>, a2: Slot<2>, a3: Slot<3>, a4: Slot<4>, a5: Slot<5>, a6: Slot<6>, a7: Slot<7>, a8: Slot<8>| async move { vec![a0.0, a1.0, a2.0, a3.0, a4.0, a5.0, a6.0, a7.0, a8.0] }, &env, &[10, 11, 12, 13, 14, 15, 16, 17, 18], &[Type::of::<Slot<0>>(), Type::of::<Slot<1>>(), Type::of::<Slot<2>>(), Type::of::<Slot<3>>(), Type::of::<Slot<4>>(), Type::of::<Slot<5>>(), Type::of::<Slot<6>>(), Type::of::<Slot<7>>(), Type::of::<Slot<8>>()]);
    check(Asyncify(|a0: Slot<0>, a1: Slot<1>, a2: Slot<2>, a3: Slot<3>, a4: Slot<4>, a5: Slot<5>, a6: Slot<6>, a7: Slot<7>, a8: Slot<8>, a9: Slot<9>| vec![a0.0, a1.0, a2.0, a3.0, a4.0, a5.0, a6.0, a7.0, a8.0, a9.0]), &env, &[10, 11, 12, 13, 14, 15, 16, 17, 18, 19], &[Type::of::<Slot<0>>(), Type::of::<Slot<1>>(), Type::of::<Slot<2>>(), Type::of::<Slot<3>>(), Type::of::<Slot<4>>(), Type::of::<Slot<5>>(), Type::of::<Slot<6>>(), Type::of::<Slot<7>>(), Type::of::<Slot<8>>(), Type::of::<Slot<9>>()]);
    check(|a0: Slot<0>, a1: Slot<1>, a2: Slot<2>, a3: Slot<3>, a4: Slot<4>, a5: Slot<5>, a6: Slot<6>, a7: Slot<7>, a8: Slot<8>, a9: Slot<9>| async move { vec![a0.0, a1.0, a2.0, a3.0, a4.0, a5.0, a6.0, a7.0, a8.0, a9.0] }, &env, &[10, 11, 12, 13, 14, 15, 16, 17, 18, 19], &[Type::of::<Slot<0>>(), Type::of::<Slot<1>>(), Type::of::<Slot<2>>(), Type::of::<Slot<3>>(), Type::of::<Slot<4>>(), Type::of::<Slot<5>>(), Type::of::<Slot<6>>(), Type::of::<Slot<7>>(), Type::of::<Slot<8>>(), Type::of::<Slot<9>>()]);
    check(Asyncify(|a0: Slot<0>, a1: Slot<1>, a2: Slot<2>, a3: Slot<3>, a4: Slot<4>, a5: Slot<5>, a6: Slot<6>, a7: Slot<7>, a8: Slot<8>, a9: Slot<9>, a10: Slot<10>| vec![a0.0, a1.0, a2.0, a3.0, a4.0, a5.0, a6.0, a7.0, a8.0, a9.0, a10.0]), &env, &[10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20], &[Type::of::<Slot<0>>(), Type::of::<Slot<1>>(), Type::of::<Slot<2>>(), Type::of::<Slot<3>>(), Type::of::<Slot<4>>(), Type::of::<Slot<5>>(), Type::of::<Slot<6>>(), Type::of::<Slot<7>>(), Type::of::<Slot<8>>(), Type::of::<Slot<9>>(), Type::of::<Slot<10>>()]);
    check(|a0: Slot<0>, a1: Slot<1>, a2: Slot<2>, a3: Slot<3>, a4: Slot<4>, a5: Slot<5>, a6: Slot<6>, a7: Slot<7>, a8: Slot<8>, a9: Slot<9>, a10: Slot<10>| async move { vec![a0.0, a1.0, a2.0, a3.0, a4.0, a5.0, a6.0, a7.0, a8.0, a9.0, a10.0] }, &env, &[10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20], &[Type::of::<Slot<0>>(), Type::of::<Slot<1>>(), Type::of::<Slot<2>>(), Type::of::<Slot<3>>(), Type::of::<Slot<4>>(), Type::of::<Slot<5>>(), Type::of::<Slot<6>>(), Type::of::<Slot<7>>(), Type::of::<Slot<8>>(), Type::of::<Slot<9>>(), Type::of::<Slot<10>>()]);
    check(Asyncify(|a0: Slot<0>, a1: Slot<1>, a2: Slot<2>, a3: Slot<3>, a4: Slot<4>, a5: Slot<5>, a6: Slot<6>, a7: Slot<7>, a8: Slot<8>, a9: Slot<9>, a10: Slot<10>, a11: Slot<11>| vec![a0.0, a1.0, a2.0, a3.0, a4.0, a5.0, a6.0, a7.0, a8.0, a9.0, a10.0, a11.0]), &env, &[10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21], &[Type::of::<Slot<0>>(), Type::of::<Slot<1>>(), Type::of::<Slot<2>>(), Type::of::<Slot<3>>(), Type::of::<Slot<4>>(), Type::of::<Slot<5>>(), Type::of::<Slot<6>>(), Type::of::<Slot<7>>(), Type::of::<Slot<8>>(), Type::of::<Slot<9>>(), Type::of::<Slot<10>>(), Type::of::<Slot<11>>()]);
    check(|a0: Slot<0>, a1: Slot<1>, a2: Slot<2>, a3: Slot<3>, a4: Slot<4>, a5: Slot<5>, a6: Slot<6>, a7: Slot<7>, a8: Slot<8>, a9: Slot<9>, a10: Slot<10>, a11: Slot<11>| async move { vec![a0.0, a1.0, a2.0, a3.0, a4.0, a5.0, a6.0, a7.0, a8.0, a9.0, a10.0, a11.0] }, &env, &[10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21], &[Type::of::<Slot<0>>(), Type::of::<Slot<1>>(), Type::of::<Slot<2>>(), Type::of::<Slot<3>>(), Type::of::<Slot<4>>(), Type::of::<Slot<5>>(), Type::of::<Slot<6>>(), Type::of::<Slot<7>>(), Type::of::<Slot<8>>(), Type::of::<Slot<9>>(), Type::of::<Slot<10>>(), Type::of::<Slot<11>>()]);
}

#[test]
fn repeated_type_means_one_slot_but_two_owned_clones() {
    struct Counted(Arc<AtomicUsize>, u8);
    impl Clone for Counted {
        fn clone(&self) -> Self {
            self.0.fetch_add(1, Ordering::SeqCst);
            Self(Arc::clone(&self.0), self.1)
        }
    }
    let count = Arc::new(AtomicUsize::new(0));
    let env = deps![Counted(Arc::clone(&count), 42)];
    let h: Handler<(u8, u8)> = dptree::endpoint(|a: Counted, b: Counted| async move {
        (a.1, b.1)
    });
    dptree::type_check(h.sig(), &env, &[]);
    assert_eq!(count.load(Ordering::SeqCst), 0);
    assert_eq!(futures::executor::block_on(h.dispatch(env.clone())), ControlFlow::Break((42, 42)));
    assert_eq!(count.load(Ordering::SeqCst), 2);
    assert_eq!(futures::executor::block_on(h.dispatch(env)), ControlFlow::Break((42, 42)));
    assert_eq!(count.load(Ordering::SeqCst), 4);
}

#[test]
fn shared_handler_dispatch_isolates_thread_local_environments() {
    let handler: Handler<u32> = dptree::entry()
        .branch(dptree::map(|v: u32| v + 1000).filter(|v: u32| {
            assert!(v >= 1000);
            false
        }))
        .endpoint(|v: u32| async move { v });
    std::thread::scope(|scope| {
        for worker in 0..8_u32 {
            let handler = &handler;
            scope.spawn(move || {
                for value in worker * 64..(worker + 1) * 64 {
                    assert_eq!(futures::executor::block_on(handler.dispatch(deps![value])), ControlFlow::Break(value));
                }
            });
        }
    });
}


#[test]
fn legacy_custom_injector_remains_supported_by_invoke() {
    use dptree::di::CompiledFn;
    struct Legacy(Arc<AtomicUsize>);
    impl Injectable<u32, ()> for Legacy {
        fn inject<'a>(&'a self, env: &'a DependencyMap) -> CompiledFn<'a, u32> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Arc::new(move || Box::pin(async move { *env.get::<u32>() }))
        }
        fn input_types() -> BTreeSet<Type> {
            BTreeSet::from([Type::of::<u32>()])
        }
    }
    let counter = Arc::new(AtomicUsize::new(0));
    let h: Handler<u32> = dptree::endpoint(Legacy(Arc::clone(&counter)));
    let env = deps![73_u32];
    dptree::type_check(h.sig(), &env, &[]);
    for expected in 1..=4 {
        assert_eq!(futures::executor::block_on(h.dispatch(env.clone())), ControlFlow::Break(73));
        assert_eq!(counter.load(Ordering::SeqCst), expected);
    }
}


#[test]
fn send_future_does_not_require_send_output() {
    // Rc may be constructed after the last await; it need not cross threads.
    // Do not strengthen public bounds merely to simplify a match expression.
    use std::rc::Rc;
    let h: Handler<Rc<u32>> = dptree::filter(|| true)
        .endpoint(|| async { Rc::new(73) });
    let outcome = futures::executor::block_on(h.dispatch(deps![]));
    assert_eq!(outcome, ControlFlow::Break(Rc::new(73)));

    let h: Handler<Result<Rc<u32>, u8>> =
        dptree::try_filter(|| Ok(true)).endpoint(|| async { Ok(Rc::new(9)) });
    assert_eq!(futures::executor::block_on(h.dispatch(deps![])), ControlFlow::Break(Ok(Rc::new(9))));
}


#[test]
fn builtin_injection_clones_value_without_temporary_arc() {
    use std::sync::{OnceLock, Weak};

    struct Probe {
        owner: Arc<OnceLock<Weak<Probe>>>,
        count_seen: Arc<AtomicUsize>,
    }
    impl Clone for Probe {
        fn clone(&self) -> Self {
            self.count_seen.store(self.owner.get().unwrap().strong_count(), Ordering::SeqCst);
            Self { owner: Arc::clone(&self.owner), count_seen: Arc::clone(&self.count_seen) }
        }
    }

    let owner = Arc::new(OnceLock::new());
    let count = Arc::new(AtomicUsize::new(0));
    let env = deps![Probe { owner: Arc::clone(&owner), count_seen: Arc::clone(&count) }];
    let held = env.get::<Probe>();
    owner.set(Arc::downgrade(&held)).expect("initial weak reference");
    drop(held);

    let synchronous = Asyncify(|_: Probe| ());
    futures::executor::block_on(synchronous.invoke(&env));
    assert_eq!(count.load(Ordering::SeqCst), 1);
    let asynchronous = |_: Probe| async {};
    let bound = asynchronous.inject(&env);
    count.store(0, Ordering::SeqCst);
    futures::executor::block_on(bound());
    assert_eq!(count.load(Ordering::SeqCst), 1);
}
