use super::*;
use crate::{Type, type_check};
use std::{
    collections::{BTreeMap, BTreeSet},
    panic::Location,
};

use crate::{
    deps, description, filter_map, filter_map_with_description,
    handler::{endpoint, filter, filter_async},
};

use std::{any::Any, collections::HashSet, iter::FromIterator};

use maplit::{btreemap, btreeset, hashset};

crate::cross_test! {
    async fn test_from_fn_break() {
        let input = 123;
        let output = "ABC";

        let input_types = [Type::of::<i32>()];
        let location = Location::caller();

        let result = help_inference(from_fn(
            |event, _cont: Cont<&'static str>| async move {
                assert_eq!(*event.get::<i32>(), input);
                ControlFlow::Break(output)
            },
            HandlerSignature::Other {
                obligations: BTreeMap::from_iter(
                    input_types.iter().cloned().map(|ty| (ty, location)),
                ),
                guaranteed_outcomes: btreeset! {},
                conditional_outcomes: btreeset! {},
                continues: false,
            },
        ))
        .dispatch(deps![input])
        .await;

        assert!(result == ControlFlow::Break(output));
    }

    async fn test_from_fn_continue() {
        let input = 123;
        type Output = &'static str;

        let input_types = [Type::of::<i32>()];
        let location = Location::caller();

        let result = help_inference(from_fn(
            |event, _cont: Cont<&'static str>| async move {
                assert_eq!(*event.get::<i32>(), input);
                ControlFlow::<Output, _>::Continue(event)
            },
            HandlerSignature::Other {
                obligations: BTreeMap::from_iter(
                    input_types.iter().cloned().map(|ty| (ty, location)),
                ),
                guaranteed_outcomes: btreeset! {Type::of::<i32>()},
                conditional_outcomes: btreeset! {},
                continues: true,
            },
        ))
        .dispatch(deps![input])
        .await;

        // #5: compare the value explicitly; `==` on DependencyMap is key-only.
        let ControlFlow::Continue(env) = result else { panic!("expected Continue") };
        assert_eq!(*env.get::<i32>(), input);
    }

    async fn test_entry() {
        let input = 123;
        type Output = &'static str;

        let result = help_inference(entry::<Output, _>()).dispatch(deps![input]).await;

        // #5: compare the value explicitly; `==` on DependencyMap is key-only.
        let ControlFlow::Continue(env) = result else { panic!("expected Continue") };
        assert_eq!(*env.get::<i32>(), input);
    }

    async fn test_execute() {
        let input = 123;
        let output = "ABC";

        let input_types = [Type::of::<i32>()];
        let location = Location::caller();

        let result = help_inference(from_fn(
            |event, cont| {
                assert_eq!(*event.get::<i32>(), input);
                cont(event)
            },
            HandlerSignature::Other {
                obligations: BTreeMap::from_iter(
                    input_types.iter().cloned().map(|ty| (ty, location)),
                ),
                guaranteed_outcomes: btreeset! {Type::of::<i32>()},
                conditional_outcomes: btreeset! {},
                continues: true,
            },
        ))
        .execute(deps![input], |event| async move {
            assert_eq!(*event.get::<i32>(), input);
            ControlFlow::Break(output)
        })
        .await;

        assert!(result == ControlFlow::Break(output));
    }

    async fn test_deeply_nested_tree() {
        #[derive(Debug, PartialEq)]
        enum Output {
            LT,
            MinusOne,
            Zero,
            One,
            GT,
        }

        let negative_handler = filter(|num: i32| num < 0)
            .branch(
                filter_async(|num: i32| async move { num == -1 })
                    .endpoint(|| async move { Output::MinusOne }),
            )
            .branch(endpoint(|| async move { Output::LT }));

        let zero_handler = filter_async(|num: i32| async move { num == 0 })
            .endpoint(|| async move { Output::Zero });

        let positive_handler = filter_async(|num: i32| async move { num > 0 })
            .branch(
                filter_async(|num: i32| async move { num == 1 })
                    .endpoint(|| async move { Output::One }),
            )
            .branch(endpoint(|| async move { Output::GT }));

        let dispatcher = help_inference(entry())
            .branch(negative_handler)
            .branch(zero_handler)
            .branch(positive_handler);

        assert_eq!(dispatcher.dispatch(deps![2]).await, ControlFlow::Break(Output::GT));
        assert_eq!(dispatcher.dispatch(deps![1]).await, ControlFlow::Break(Output::One));
        assert_eq!(dispatcher.dispatch(deps![0]).await, ControlFlow::Break(Output::Zero));
        assert_eq!(dispatcher.dispatch(deps![-1]).await, ControlFlow::Break(Output::MinusOne));
        assert_eq!(dispatcher.dispatch(deps![-2]).await, ControlFlow::Break(Output::LT));
    }

    async fn allowed_updates() {
        use crate::description::{EventKind, InterestSet};
        use UpdateKind::*;

        #[derive(Debug, Clone, PartialEq, Eq, Hash)]
        enum UpdateKind {
            A,
            B,
            C,
        }

        impl EventKind for UpdateKind {
            fn full_set() -> HashSet<Self> {
                hashset! { A, B, C }
            }

            fn empty_set() -> HashSet<Self> {
                hashset! {}
            }
        }

        #[derive(Clone)]
        #[allow(dead_code)]
        enum Update {
            A(i32),
            B(u8),
            C(u64),
        }

        fn filter_a<Out>() -> Handler<'static, Out, InterestSet<UpdateKind>>
        where
            Out: Send + Sync + 'static,
        {
            filter_map_with_description(
                InterestSet::new_filter(hashset! { A }),
                |update: Update| match update {
                    Update::A(x) => Some(x),
                    _ => None,
                },
            )
        }

        fn filter_b<Out>() -> Handler<'static, Out, InterestSet<UpdateKind>>
        where
            Out: Send + Sync + 'static,
        {
            filter_map_with_description(
                InterestSet::new_filter(hashset! { B }),
                |update: Update| match update {
                    Update::B(x) => Some(x),
                    _ => None,
                },
            )
        }

        fn filter_c<Out>() -> Handler<'static, Out, InterestSet<UpdateKind>>
        where
            Out: Send + Sync + 'static,
        {
            filter_map_with_description(
                InterestSet::new_filter(hashset! { C }),
                |update: Update| match update {
                    Update::C(x) => Some(x),
                    _ => None,
                },
            )
        }

        // User-defined filter that doesn't provide allowed updates
        fn user_defined_filter<Out>() -> Handler<'static, Out, InterestSet<UpdateKind>>
        where
            Out: Send + Sync + 'static,
        {
            filter_map(|update: Update| match update {
                Update::B(x) => Some(x),
                _ => None,
            })
        }

        #[track_caller]
        fn assert(
            handler: Handler<'static, (), description::InterestSet<UpdateKind>>,
            allowed: HashSet<UpdateKind>,
        ) {
            assert_eq!(handler.description().observed, allowed);
        }

        // Filters do not observe anything on their own.
        assert(filter_a(), hashset! {});
        assert(entry().chain(filter_b()), hashset! {});
        assert(filter_a().chain(filter_b()), hashset! {});
        assert(filter_a().branch(filter_b()), hashset! {});
        assert(filter_a().branch(filter_b()).branch(filter_c().chain(filter_c())), hashset! {});

        // Anything user-defined observes everything that it can observe.
        assert(filter_a().chain(filter(|| true)), hashset! { A });
        assert(user_defined_filter().chain(filter_a()), hashset! { A, B, C });
        assert(filter_a().chain(user_defined_filter()), hashset! { A });
        assert(
            entry().branch(filter_a()).branch(filter_b()).chain(user_defined_filter()),
            hashset! { A, B, C },
        );
        assert(
            entry()
                .branch(filter_a().endpoint(|| async {}))
                .branch(filter_b().endpoint(|| async {})),
            hashset! { A, B },
        );
        assert(user_defined_filter(), hashset! { A, B, C });
        assert(user_defined_filter().branch(filter_a()), hashset! { A, B, C });

        // An entry is "invisible".
        assert(entry(), hashset! {});
        assert(entry().chain(filter_a().endpoint(|| async {})), hashset! { A });
        assert(entry().branch(filter_a()), hashset! {});

        // Chained non-overlapping filters do not allow anything.
        assert(filter_a().chain(filter_b()).endpoint(|| async {}), hashset! {});
    }

    async fn type_check_success() {
        #[derive(Clone)]
        struct A;
        #[derive(Clone)]
        struct B;
        #[derive(Clone)]
        struct C;

        macro_rules! test {
            ($($key:ty),*) => {
                type_check(
                    &HandlerSignature::Other {
                        obligations: btreemap! {
                            $(Type::of::<$key>() => Location::caller(),)*
                        },
                        guaranteed_outcomes: btreeset! {},
                        conditional_outcomes: btreeset! {},
                        continues: true,
                    },
                    &deps![A, B, C],
                    &[],
                );
            };
        }

        // Type-checking an entry must succeed.
        type_check(&HandlerSignature::Entry, &deps![], &[]);

        // Type-checking subsets of provided types must succeed.
        test!(A, B, C);
        test!(A, B);
        test!(A, C);
        test!(B, C);
        test!(A);
        test!(B);
        test!(C);
    }

    fn type_check_panic() {
        #[derive(Clone)]
        struct A;
        #[derive(Clone)]
        struct B;
        #[derive(Clone)]
        struct C;

        let missing_location = Location::caller();
        let sig = HandlerSignature::Other {
            obligations: btreemap! {
                Type::of::<A>() => Location::caller(),
                Type::of::<B>() => Location::caller(),
                Type::of::<C>() => missing_location,
            },
            guaranteed_outcomes: btreeset! {},
            conditional_outcomes: btreeset! {},
            continues: true,
        };
        let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            type_check(&sig, &deps![A, B], &[]);
        })).expect_err("missing C must be rejected");
        let message = panic.downcast_ref::<String>().expect("formatted diagnostic");
        let expected = format!(
            "Your handler accepts the following types:\n    `{}`\n    `{}`\n    `{}`\nBut only the following values were given to it:\n    `{}`\n    `{}`\nThe missing values are:\n    `{}` from {}\n\nMake sure all the required values are provided to the handler. For more information, visit <https://docs.rs/dptree/latest/dptree>.\n",
            std::any::type_name::<A>(),
            std::any::type_name::<B>(),
            std::any::type_name::<C>(),
            std::any::type_name::<A>(),
            std::any::type_name::<B>(),
            std::any::type_name::<C>(),
            missing_location,
        );
        assert_eq!(message, &expected);
    }

    fn type_eq_ord_consistent() {
        #[derive(Clone)]
        struct A;

        let ta1 = Type { id: A.type_id(), name: "A1" };
        let ta2 = Type { id: A.type_id(), name: "A2" };

        // Identity is TypeId only (#7): the label is presentational, so
        // same-id values are equal and unordered relative to each other.
        assert!(ta1 == ta2);
        assert!(ta1.cmp(&ta2) == std::cmp::Ordering::Equal);
        assert!(ta1 >= ta2);
        assert!(ta1 <= ta2);
    }

    fn type_btreeset_not_contains_duplicate_name() {
        #[derive(Clone)]
        struct A;
        #[derive(Clone)]
        struct B;

        let ta = Type { id: A.type_id(), name: "DuplicateName" };
        let tb = Type { id: B.type_id(), name: "DuplicateName" };
        let set = btreeset! {ta};

        assert!(ta != tb);
        assert!(!set.contains(&tb));
    }

    async fn type_infer_check_chained_combinators() {
        #[derive(Clone)]
        struct A;
        #[derive(Clone)]
        struct B;
        #[derive(Clone)]
        struct C;
        #[derive(Clone)]
        struct D;
        #[derive(Clone)]
        struct E;
        #[derive(Clone)]
        struct F;
        #[derive(Clone)]
        struct G;
        #[derive(Clone, Debug, Eq, PartialEq)]
        struct H;

        let h: Handler<H> = entry()
            .map(|/* In the final input types. */ _: A| B)
            .inspect(
                |/* This type must be removed from the final input types because it is
                * provided by the `.map` above. */
                _: B,
                /* This type must "propagate" to the final input types. */
                _: E| (),
            )
            .filter_map(|/* In the final input types. */ _: C| Some(D))
            .filter(
                |/* This type is provided by the `.filter_map` above. */ _: D,
                /* Must propagate. */ _: F| true,
            )
            .endpoint(
                /* `B` and `D` are provided at this point. */
                |_: B, _: D, /* Must propagate. */ _: G| async { H },
            );

        let input_types =
            [Type::of::<A>(), Type::of::<C>(), Type::of::<E>(), Type::of::<F>(), Type::of::<G>()];
        let outcomes = btreeset! {Type::of::<B>(), Type::of::<D>()};

        if let HandlerSignature::Other {
            obligations: actual_obligations,
            guaranteed_outcomes: actual_guaranteed_outcomes,
            conditional_outcomes: actual_conditional_outcomes,
            continues: _continues,
        } = h.sig()
        {
            // #7: `Type` ordering is by TypeId, not label, so compare as sets.
            assert_eq!(
                actual_obligations.keys().copied().collect::<BTreeSet<_>>(),
                input_types.iter().copied().collect::<BTreeSet<_>>()
            );
            let all_outcomes = actual_guaranteed_outcomes
                .union(actual_conditional_outcomes)
                .cloned()
                .collect::<BTreeSet<_>>();
            assert_eq!(all_outcomes, outcomes);
        } else {
            panic!("Expected `HandlerSignature::Other`");
        }

        let deps = deps![A, C, E, F, G];

        type_check(h.sig(), &deps, &[]);

        // Must not panic during execution.
        assert_eq!(h.dispatch(deps).await, ControlFlow::Break(H));
    }

    async fn type_infer_check_branched_combinators() {
        #[derive(Clone)]
        struct A;
        #[derive(Clone)]
        struct B;
        #[derive(Clone)]
        struct C;
        #[derive(Clone)]
        struct D;
        #[derive(Clone)]
        struct E;
        #[derive(Clone, Debug, Eq, PartialEq)]
        struct F;

        let h: Handler<F> = entry()
            .branch(
                crate::inspect(|_: A| ()).map(|| B).map(|| C).map(|| D).endpoint(|| async { F }),
            )
            .branch(crate::inspect(|_: E| ()).map(|| B).map(|| D).endpoint(|| async { F }));

        // The first branch always stops; the second is unreachable.
        let input_types = btreeset! {Type::of::<A>()};
        // Branch-local bindings cannot escape to an outer continuation.
        let output_types = BTreeSet::new();

        if let HandlerSignature::Other {
            obligations: actual_obligations,
            guaranteed_outcomes: actual_guaranteed_outcomes,
            conditional_outcomes: actual_conditional_outcomes,
            continues: _continues,
        } = h.sig()
        {
            assert_eq!(
                actual_obligations.keys().collect::<Vec<_>>(),
                input_types.iter().collect::<Vec<_>>()
            );
            let all_outcomes = actual_guaranteed_outcomes
                .union(actual_conditional_outcomes)
                .cloned()
                .collect::<BTreeSet<_>>();
            assert_eq!(all_outcomes, output_types);
        } else {
            panic!("Expected `HandlerSignature::Other`");
        }

        let deps = deps![A];

        type_check(h.sig(), &deps, &[]);

        // Must not panic during execution.
        assert_eq!(h.dispatch(deps).await, ControlFlow::Break(F));
    }

    async fn obligations_priority() {
        #[derive(Clone)]
        struct A;
        #[derive(Clone)]
        struct B;
        #[derive(Clone, Debug, Eq, PartialEq)]
        struct C;

        fn obligation<T: 'static>(h: &Handler<C>) -> &'static Location<'static> {
            match h.sig() {
                HandlerSignature::Other { obligations, .. } =>
                    obligations[&Type::of::<T>()],
                _ => panic!("Expected HandlerSignature::Other"),
            }
        }

        let first: Handler<C> = crate::map(|_: A| ());
        let later: Handler<C> = endpoint(|_: A, _: B| async { C });
        let expected = obligation::<A>(&first);
        assert_ne!(expected, obligation::<A>(&later));
        let h = entry().chain(first).chain(later);
        assert_eq!(obligation::<A>(&h), expected);

        let first: Handler<C> = crate::map(|_: A| C);
        let later: Handler<C> = endpoint(|_: A, _: B| async { C });
        let expected = obligation::<A>(&first);
        assert_ne!(expected, obligation::<A>(&later));
        let h = entry().branch(first).branch(later);
        assert_eq!(obligation::<A>(&h), expected);
    }

    #[should_panic(expected = "Ill-typed handler chain: the second handler cannot be an entry")]
    fn chain_entry() {
        let _: Handler<()> = entry().chain(entry());
    }

    #[should_panic(expected = "Ill-typed handler branch: the second handler cannot be an entry")]
    fn branch_entry() {
        let _: Handler<()> = entry().branch(entry());
    }

    async fn chain_branch_type_check() {
        #[derive(Clone)]
        struct A;

        let handler: Handler<()> =
            entry().chain(crate::map(|| A)).branch(endpoint(|_: A| async {}));

        let _no_panic_here: ControlFlow<(), _> = handler.dispatch(deps![]).await;

        type_check(handler.sig(), &deps![], &[]);
    }

    async fn guaranteed_outcomes_chain_success() {
        #[derive(Clone)]
        struct A;
        #[derive(Clone)]
        struct B;

        let handler: Handler<()> = entry().map(|| A).map(|_: A| B).endpoint(|_: B| async {});

        let result = handler.dispatch(deps![]).await;
        assert_eq!(result, ControlFlow::Break(()));

        type_check(handler.sig(), &deps![], &[]);
    }

    async fn filter_map_guarantees_output_when_continuation_is_invoked() {
        #[derive(Clone)]
        struct A;

        let handler: Handler<()> = entry().filter_map(|| Some(A)).endpoint(|_: A| async {});

        let result = handler.dispatch(deps![]).await;
        assert_eq!(result, ControlFlow::Break(()));

        type_check(handler.sig(), &deps![], &[]);
    }

    async fn guaranteed_outcomes_branch_success() {
        #[derive(Clone)]
        struct A;

        let producer = entry().map(|| A);

        // In branch context, guaranteed outcomes can satisfy obligations.
        let handler: Handler<()> = producer.branch(endpoint(|_: A| async {}));

        let result = handler.dispatch(deps![]).await;
        assert_eq!(result, ControlFlow::Break(()));

        type_check(handler.sig(), &deps![], &[]);
    }

    async fn mixed_outcomes_chain() {
        #[derive(Clone)]
        struct A;
        #[derive(Clone)]
        struct B;
        #[derive(Clone)]
        struct C;

        let handler: Handler<()> = entry()
            .map(|| A) // guaranteed
            .filter_map(|_: A| Some(B)) // B exists whenever the continuation is invoked
            .map(|_: B| C) // B is available here
            .endpoint(|_: C| async {}); // consumes `C`

        let result = handler.dispatch(deps![]).await;
        assert_eq!(result, ControlFlow::Break(()));

        type_check(handler.sig(), &deps![], &[]);
    }

    async fn branch_with_guaranteed_continuation() {
        #[derive(Clone)]
        struct A;

        // The left handler supplies A to its continuation.
        let first_branch = entry().map(|| A).inspect(|_: A| ()); // `inspect` continues, keeping `A` available

        // The right branch is called inside that continuation's scope.
        let handler: Handler<()> = first_branch.branch(endpoint(|_: A| async {}));

        let result = handler.dispatch(deps![]).await;
        assert_eq!(result, ControlFlow::Break(()));

        type_check(handler.sig(), &deps![], &[]);
    }

    #[should_panic(expected = "Your handler accepts the following types:")]
    async fn deeply_nested_conditional_failure() {
        #[derive(Clone)]
        struct A;
        #[derive(Clone)]
        struct B;

        // Deep nesting where conditional outcome propagation should fail.
        let handler: Handler<()> = entry()
            .branch(
                entry()
                    .branch(crate::filter_map(|| Some(A)).endpoint(|| async {}))
                    .branch(crate::filter_map(|_: A| Some(B)).endpoint(|| async {})),
            )
            .branch(endpoint(|_: B| async {})); // `B` is not guaranteed to be available

        type_check(handler.sig(), &deps![], &[]);
    }

    #[should_panic(expected = "Dead code detected: since the first handler aborts execution, the \
                            second handler will never be called.")]
    fn chain_endpoint_with_handler() {
        let _: Handler<()> = endpoint(|| async {}).endpoint(|| async {});
    }

    #[should_panic(expected = "Dead code detected: since the first handler aborts execution, the \
                            second handler will never be called.")]
    fn chain_endpoint_with_filter() {
        let _: Handler<()> = endpoint(|| async {}).filter(|_: i32| true);
    }

    #[should_panic(expected = "Dead code detected: since the first handler aborts execution, the \
                            second handler will never be called.")]
    fn chain_endpoint_with_map() {
        let _: Handler<()> = endpoint(|| async {}).map(|| 42);
    }

    #[should_panic(expected = "Dead code detected: since the first handler aborts execution, the \
                            second handler will never be called.")]
    fn chain_complex_endpoint_dead_code() {
        let _: Handler<()> = entry()
            .chain(filter(|x: i32| x > 0))
            .chain(endpoint(|| async {}))
            .chain(crate::map(|| "Unreachable"));
    }
}
