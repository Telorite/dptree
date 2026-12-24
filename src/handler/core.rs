use crate::{
    HandlerDescription, PollContext, description,
    di::Injectable,
    prelude::DependencyMap,
    send::{BoxFuture, MaybeSend, MaybeSync},
};

#[cfg(feature = "diagnostics")]
use super::handler_graph::{GraphNodeKind, HandlerGraph, Node};
#[cfg(feature = "hot-reload")]
use super::reload::ReloadHandle;
use super::signature::{HandlerSignature, SignatureFlow};
use std::{future::Future, ops::ControlFlow, sync::Arc};

/// A composable asynchronous handler with a declared dependency signature.
///
/// A handler receives an environment and a one-shot continuation. It may invoke
/// the continuation, return Continue without invoking it, or terminate with
/// Break.
///
/// ## The difference between chaining and branching
///
/// `a.chain(b).chain(c)` passes control from a to b to c. If b declines,
/// c is not invoked.
///
/// `a.branch(b).chain(c)` runs b with its own terminal continuation inside a.
/// If b returns Continue, c is invoked with that returned environment.
/// If b returns Break, dispatch terminates.
///
/// Built-in projections restore the entire pre-projection environment on
/// Continue — including discarding downstream custom-handler mutations —
/// which is what keeps branch-local bindings from leaking (#6).
/// External effects are not rolled back.
///
/// ## Depth limit (#4)
///
/// Dispatch polling and dropping recurse once per composition level, so an
/// unbounded chain/branch tree eventually overflows the stack and aborts
/// the process instead of failing recoverably. Built-in composition
/// therefore enforces [`MAX_HANDLER_DEPTH`]: `chain`, `branch`,
/// `with_poll_context`, and `reloadable` (feature `hot-reload`) panic at
/// construction time (catchable with `catch_unwind`, like the existing
/// dead-code panic) when the composed depth would exceed the limit. Trees
/// composed solely of built-in combinators at or below the limit dispatch and
/// drop safely on ordinary thread stacks. A custom [`from_fn`] handler that
/// manually nests another handler's dispatch inside itself is not counted by
/// this limit; the custom handler owns that recursion, so the safety claim
/// covers built-in trees only.
pub struct Handler<'a, Output, Descr = description::Unspecified> {
    data: Arc<HandlerData<Descr, DynFn<'a, Output>>>,
    #[cfg(feature = "diagnostics")]
    graph: Arc<Node>,
}

/// Maximum composition depth of a built-in handler tree (issue #4).
///
/// Depth is a conservative bound on the number of handler nodes visited
/// along one dispatch path, not the tree height: it is 1 for a leaf,
/// `a + b + 1` for `chain`/`branch` composing trees of depths `a` and `b`
/// (the left side's poll frames stay live while the right side runs via
/// the continuation, so nesting accumulates over both sides), and
/// wrapped-plus-one for `with_poll_context`. `Handler::clone` shares a
/// node, so composing both clones of a shared subtree counts both visits.
/// Composing past this limit panics at construction instead of letting
/// dispatch or drop overflow the stack.
pub const MAX_HANDLER_DEPTH: u32 = 1024;

#[track_caller]
fn checked_composed_depth(depth: u32) -> u32 {
    assert!(
        depth <= MAX_HANDLER_DEPTH,
        "handler depth {depth} exceeds the maximum supported depth {MAX_HANDLER_DEPTH}: dispatch \
         and drop recurse per composition level and would overflow the stack; split the tree with \
         `dispatch` boundaries"
    );
    depth
}

struct HandlerData<Descr, F: ?Sized> {
    description: Descr,
    flow: SignatureFlow,
    /// Composition depth of this tree (1 for a leaf); see
    /// [`MAX_HANDLER_DEPTH`].
    depth: u32,
    f: F,
}

#[cfg(any(not(target_arch = "wasm32"), target_os = "emscripten"))]
type DynFn<'a, Output> =
    dyn Fn(DependencyMap, Cont<'a, Output>) -> HandlerResult<'a, Output> + Send + Sync + 'a;
#[cfg(all(target_arch = "wasm32", not(target_os = "emscripten")))]
type DynFn<'a, Output> = dyn Fn(DependencyMap, Cont<'a, Output>) -> HandlerResult<'a, Output> + 'a;

/// The one-shot continuation of a handler.
pub type Cont<'a, Output> = ContInner<'a, Output>;
#[cfg(any(not(target_arch = "wasm32"), target_os = "emscripten"))]
type ContInner<'a, Output> =
    Box<dyn FnOnce(DependencyMap) -> HandlerResult<'a, Output> + Send + Sync + 'a>;
#[cfg(all(target_arch = "wasm32", not(target_os = "emscripten")))]
type ContInner<'a, Output> = Box<dyn FnOnce(DependencyMap) -> HandlerResult<'a, Output> + 'a>;

/// The erased future returned by an executing handler.
pub type HandlerResult<'a, Output> = BoxFuture<'a, ControlFlow<Output, DependencyMap>>;

// `#[derive(Clone)]` obligates all type parameters to satisfy `Clone` as well,
// but we do not need it here because of `Arc`.
impl<Output, Descr> Clone for Handler<'_, Output, Descr> {
    fn clone(&self) -> Self {
        Handler {
            data: Arc::clone(&self.data),
            #[cfg(feature = "diagnostics")]
            graph: Arc::clone(&self.graph),
        }
    }
}

impl<'a, Output, Descr> Handler<'a, Output, Descr>
where
    Output: 'a,
    Descr: HandlerDescription,
{
    /// Chain two handlers to form a [chain of responsibility].
    ///
    /// Chaining is different from branching. See ["The difference between
    /// chaining and
    /// branching"](#the-difference-between-chaining-and-branching).
    ///
    /// This method makes use of [`HandlerSignature`] (stored in every handler)
    /// to perform run-time type inference of the resulting handler
    /// signature; this information is used by [`crate::type_check`] to make
    /// sure that all required types are provided _before_ execution.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[tokio::main(flavor = "current_thread")]
    /// # async fn main() {
    /// use dptree::prelude::*;
    ///
    /// let handler: Handler<_> =
    ///     dptree::filter(|x: i32| x > 0).chain(dptree::endpoint(|| async { "done" }));
    ///
    /// assert_eq!(handler.dispatch(dptree::deps![10]).await, ControlFlow::Break("done"));
    /// // `DependencyMap` equality is key-only (#5), so check the value via `get`.
    /// let ControlFlow::Continue(env) = handler.dispatch(dptree::deps![-10]).await else {
    ///     panic!("filter decline must fall through with Continue")
    /// };
    /// assert_eq!(*env.get::<i32>(), -10);
    ///
    /// # }
    /// ```
    ///
    /// [chain of responsibility]: https://en.wikipedia.org/wiki/Chain-of-responsibility_pattern
    #[must_use]
    #[track_caller]
    pub fn chain(self, next: Self) -> Self {
        let description = self.description().merge_chain(next.description());

        let flow = self.data.flow.chain(&next.data.flow);
        let depth = checked_composed_depth(
            self.data.depth.saturating_add(next.data.depth).saturating_add(1),
        );

        #[cfg(feature = "diagnostics")]
        let graph = Node::binary(GraphNodeKind::Chain, &self.graph, &next.graph);
        from_fn_with_flow_depth(
            description,
            move |event, cont| {
                let this = self.clone();
                let next = next.clone();

                this.execute(event, |event| next.execute_boxed(event, cont))
            },
            flow,
            depth,
            #[cfg(feature = "diagnostics")]
            graph,
        )
    }

    /// Branch into a nested handler, then fall through on `Continue`.
    ///
    /// Chaining is different from branching. See ["The difference between
    /// chaining and
    /// branching"](#the-difference-between-chaining-and-branching).
    ///
    /// This method makes use of [`HandlerSignature`] (stored in every handler)
    /// to perform run-time type inference of the resulting handler
    /// signature; this information is used by [`crate::type_check`] to make
    /// sure that all required types are provided _before_ execution.
    ///
    /// # Examples
    ///
    /// ```
    /// use dptree::prelude::*;
    ///
    /// # #[tokio::main(flavor = "current_thread")]
    /// # async fn main() {
    ///
    /// #[derive(Debug, PartialEq)]
    /// enum Output {
    ///     Five,
    ///     One,
    ///     GT,
    /// }
    ///
    /// let dispatcher: Handler<_> = dptree::entry()
    ///     .branch(dptree::filter(|num: i32| num == 5).endpoint(|| async move { Output::Five }))
    ///     .branch(dptree::filter(|num: i32| num == 1).endpoint(|| async move { Output::One }))
    ///     .branch(dptree::filter(|num: i32| num > 2).endpoint(|| async move { Output::GT }));
    ///
    /// assert_eq!(dispatcher.dispatch(dptree::deps![5]).await, ControlFlow::Break(Output::Five));
    /// assert_eq!(dispatcher.dispatch(dptree::deps![1]).await, ControlFlow::Break(Output::One));
    /// assert_eq!(dispatcher.dispatch(dptree::deps![3]).await, ControlFlow::Break(Output::GT));
    /// let ControlFlow::Continue(env) = dispatcher.dispatch(dptree::deps![0]).await else {
    ///     panic!("no branch matched, must fall through with Continue")
    /// };
    /// assert_eq!(*env.get::<i32>(), 0);
    /// # }
    /// ```
    #[must_use]
    #[track_caller]
    pub fn branch(self, next: Self) -> Self
    where
        Output: MaybeSend,
    {
        let required_update_kinds_set = self.description().merge_branch(next.description());

        let flow = self.data.flow.branch(&next.data.flow);
        let depth = checked_composed_depth(
            self.data.depth.saturating_add(next.data.depth).saturating_add(1),
        );

        #[cfg(feature = "diagnostics")]
        let graph = Node::binary(GraphNodeKind::Branch, &self.graph, &next.graph);
        from_fn_with_flow_depth(
            required_update_kinds_set,
            move |event, cont| {
                let this = self.clone();
                let next = next.clone();

                this.execute(event, |event| async move {
                    match next.dispatch(event).await {
                        ControlFlow::Continue(event) => cont(event).await,
                        ControlFlow::Break(output) => ControlFlow::Break(output),
                    }
                })
            },
            flow,
            depth,
            #[cfg(feature = "diagnostics")]
            graph,
        )
    }

    /// Runs a context factory before this handler and enters the context for
    /// each poll and normal destruction of the wrapped future.
    /// During unwinding the remaining future is dropped without re-entering
    /// the context; see [`PollContext`].
    ///
    /// The factory's requirements are added before the wrapped requirements.
    /// The wrapped handler's continuation effects and reachability are
    /// retained. The description conservatively includes arbitrary
    /// factory/context effects. The factory is run even if a subsequent filter
    /// declines the event.
    ///
    /// Unlike a general future transformer, this API always polls the actual
    /// handler and returns its unchanged control-flow result.
    #[must_use]
    #[track_caller]
    pub fn with_poll_context<F, C, Args>(self, factory: F) -> Self
    where
        F: Injectable<C, Args> + MaybeSend + MaybeSync + 'a,
        C: PollContext + MaybeSend + 'static,
    {
        let description = Descr::user_defined().merge_chain(self.description());
        let flow = self.data.flow.prepend_obligations(F::obligations());
        let depth = checked_composed_depth(self.data.depth.saturating_add(1));
        #[cfg(feature = "diagnostics")]
        let graph = Node::context(&self.graph);
        let factory = Arc::new(factory);
        from_fn_with_flow_depth(
            description,
            move |deps, cont| {
                let factory = Arc::clone(&factory);
                let handler = self.clone();
                async move {
                    let context = factory.invoke(&deps).await;
                    let mut scoped =
                        super::context::Scoped::new(context, handler.execute_boxed(deps, cont));
                    std::future::poll_fn(|cx| scoped.poll(cx)).await
                }
            },
            flow,
            depth,
            #[cfg(feature = "diagnostics")]
            graph,
        )
    }

    /// Executes this handler with a continuation.
    ///
    /// Usually, you do not want to call this method by yourself, if you do not
    /// write your own handler implementation. If you wish to execute handler
    /// without a continuation, take a look at the [`Handler::dispatch`] method.
    ///
    /// **NOTE**: If you are using [`DependencyMap`], you should first call
    /// [`crate::type_check`] to type-check your handler against a container;
    /// otherwise, type checking will be delayed until the actual execution,
    /// which can make things harder to debug.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[tokio::main(flavor = "current_thread")]
    /// # async fn main() {
    /// use dptree::prelude::*;
    ///
    /// let handler: Handler<_> = dptree::filter(|x: i32| x > 0);
    ///
    /// let output = handler.execute(dptree::deps![10], |_| async { ControlFlow::Break("done") }).await;
    /// assert_eq!(output, ControlFlow::Break("done"));
    ///
    /// # }
    /// ```
    pub async fn execute<Cont, ContFut>(
        self,
        input: DependencyMap,
        cont: Cont,
    ) -> ControlFlow<Output, DependencyMap>
    where
        Cont: FnOnce(DependencyMap) -> ContFut,
        Cont: MaybeSend + MaybeSync + 'a,
        ContFut: Future<Output = ControlFlow<Output, DependencyMap>> + MaybeSend + 'a,
    {
        (self.data.f)(input, Box::new(|event| Box::pin(cont(event)))).await
    }

    // The continuation already has the erased representation. Do not box it
    // again when passing it between composed handlers.
    async fn execute_boxed(
        self,
        input: DependencyMap,
        cont: Cont<'a, Output>,
    ) -> ControlFlow<Output, DependencyMap> {
        (self.data.f)(input, cont).await
    }

    /// Executes this handler.
    ///
    /// Returns [`ControlFlow::Break`] when a handler terminates dispatch
    /// (including fallible handler errors), or [`ControlFlow::Continue`] on
    /// fallthrough.
    ///
    /// **NOTE**: If you are using [`DependencyMap`], you should first call
    /// [`crate::type_check`] to type-check your handler against a container;
    /// otherwise, type checking will be delayed until the actual execution,
    /// which can make things harder to debug.
    pub async fn dispatch(&self, input: DependencyMap) -> ControlFlow<Output, DependencyMap> {
        (self.data.f)(
            input,
            Box::new(|event| Box::pin(async move { ControlFlow::Continue(event) })),
        )
        .await
    }

    /// Returns the description associated with this handler.
    pub fn description(&self) -> &Descr {
        &self.data.description
    }

    /// Returns this handler's run-time type signature.
    pub fn sig(&self) -> &HandlerSignature {
        &self.data.flow.signature
    }

    /// Give this occurrence a static developer-chosen diagnostic label.
    ///
    /// Changes only metadata, not closure, depth, signature or description.
    #[cfg(feature = "diagnostics")]
    #[must_use]
    pub fn with_graph_label(mut self, label: &'static str) -> Self {
        self.graph = self.graph.with_label(label);
        self
    }

    /// Snapshot built-in composition without executing a handler or inspecting
    /// callback bodies.
    #[cfg(feature = "diagnostics")]
    #[must_use]
    pub fn handler_graph(&self) -> HandlerGraph {
        self.graph.snapshot(self.sig())
    }
    /// Composition depth of this handler tree; see [`MAX_HANDLER_DEPTH`].
    #[cfg(feature = "hot-reload")]
    pub(crate) fn composition_depth(&self) -> u32 {
        self.data.depth
    }
}

#[cfg(feature = "hot-reload")]
impl<'a, Output, Descr> Handler<'a, Output, Descr>
where
    Output: 'a,
    Descr: HandlerDescription + Clone + PartialEq,
{
    /// Splits this handler into a stable route and a [`ReloadHandle`] that
    /// can atomically publish a replacement generation (feature
    /// `hot-reload`).
    ///
    /// The route executes the snapshot installed at entry with the
    /// caller's original continuation, so `chain`/`branch` composition
    /// around the route behaves exactly as it would around `self`. Every
    /// clone of the route shares the handle's storage. A call suspended
    /// inside the subtree finishes on the generation it entered with.
    ///
    /// The route keeps `self`'s signature and description; the flow is
    /// sealed conservatively (`may_skip`), like [`from_fn`]. Replacements
    /// must match the signature and description and not exceed this
    /// handler's depth; see [`ReloadHandle::replace`].
    /// With `diagnostics`, the stable route graph describes the opaque reload
    /// boundary and declared signature, not any installed generation.
    /// Inspect `handle.load().handler_graph()` for an explicit snapshot of
    /// the generation loaded at that moment.
    ///
    /// # Panics
    ///
    /// Panics if the route's composed depth would exceed
    /// [`MAX_HANDLER_DEPTH`] (i.e. `self` is already at the limit), like
    /// the other built-in composition constructors.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[tokio::main(flavor = "current_thread")]
    /// # async fn main() {
    /// use dptree::prelude::*;
    ///
    /// let initial: Handler<'static, &'static str> = dptree::endpoint(|| async { "a" });
    /// let (route, handle) = initial.reloadable();
    ///
    /// assert_eq!(route.dispatch(dptree::deps![]).await, ControlFlow::Break("a"));
    /// handle.replace(dptree::endpoint(|| async { "b" })).expect("compatible swap");
    /// assert_eq!(route.dispatch(dptree::deps![]).await, ControlFlow::Break("b"));
    /// # }
    /// ```
    #[must_use]
    #[track_caller]
    pub fn reloadable(self) -> (Self, ReloadHandle<'a, Output, Descr>) {
        let description = self.description().clone();
        let flow = SignatureFlow::custom(self.sig().clone());
        let depth = checked_composed_depth(self.data.depth.saturating_add(1));
        #[cfg(feature = "diagnostics")]
        let graph = Node::leaf(GraphNodeKind::Reloadable, &flow.signature);
        let handle = ReloadHandle::new(self, depth - 1);
        let storage = handle.storage();
        let route = from_fn_with_flow_depth(
            description,
            move |event, cont| {
                let snapshot = storage.load_full();
                let next = (*snapshot).clone();
                next.execute_boxed(event, cont)
            },
            flow,
            depth,
            #[cfg(feature = "diagnostics")]
            graph,
        );
        (route, handle)
    }
}

/// Constructs a handler from a function.
///
/// `sig` is the run-time handler signature used for type inference and
/// checking. Custom handlers must honor their declared obligations and
/// continuation outputs, and preserve incoming types both when calling the
/// continuation and when returning Continue. New bindings returned by a
/// custom branch are not inferred by the built-in analyzer.
///
/// Note the interaction with ancestor projections (#6): when a custom
/// handler runs downstream of a `map`/`filter_map` (or their `try_*`
/// variants) and the continuation then returns `Continue`, the projection
/// restores the whole pre-projection environment, discarding bindings the
/// custom handler inserted, removed, or overwrote in the meantime. Custom
/// handlers that manually nest dispatch also own the recursion depth of
/// that nesting; the built-in [`MAX_HANDLER_DEPTH`] limit does not count it.
///
/// Most of the time, you do not want to use this function. Take a look at more
/// specialised functions: [`crate::endpoint`], [`crate::filter`],
/// [`crate::filter_map`], etc.
#[must_use]
pub fn from_fn<'a, F, Fut, Output, Descr>(f: F, sig: HandlerSignature) -> Handler<'a, Output, Descr>
where
    F: Fn(DependencyMap, Cont<'a, Output>) -> Fut,
    F: MaybeSend + MaybeSync + 'a,
    Fut: Future<Output = ControlFlow<Output, DependencyMap>> + MaybeSend + 'a,
    Descr: HandlerDescription,
{
    from_fn_with_description(Descr::user_defined(), f, sig)
}

/// [`from_fn`] with a custom description.
#[must_use]
pub fn from_fn_with_description<'a, F, Fut, Output, Descr>(
    description: Descr,
    f: F,
    sig: HandlerSignature,
) -> Handler<'a, Output, Descr>
where
    F: Fn(DependencyMap, Cont<'a, Output>) -> Fut,
    F: MaybeSend + MaybeSync + 'a,
    Fut: Future<Output = ControlFlow<Output, DependencyMap>> + MaybeSend + 'a,
{
    from_fn_with_flow(
        description,
        f,
        SignatureFlow::custom(sig),
        #[cfg(feature = "diagnostics")]
        GraphNodeKind::Opaque,
    )
}

pub(super) fn from_fn_with_flow<'a, F, Fut, Output, Descr>(
    description: Descr,
    f: F,
    flow: SignatureFlow,
    #[cfg(feature = "diagnostics")] kind: GraphNodeKind,
) -> Handler<'a, Output, Descr>
where
    F: Fn(DependencyMap, Cont<'a, Output>) -> Fut,
    F: MaybeSend + MaybeSync + 'a,
    Fut: Future<Output = ControlFlow<Output, DependencyMap>> + MaybeSend + 'a,
{
    // Leaf constructors are a tree of depth 1; only composition grows depth.
    #[cfg(feature = "diagnostics")]
    let graph = Node::leaf(kind, &flow.signature);
    from_fn_with_flow_depth(
        description,
        f,
        flow,
        1,
        #[cfg(feature = "diagnostics")]
        graph,
    )
}

pub(super) fn from_fn_with_flow_depth<'a, F, Fut, Output, Descr>(
    description: Descr,
    f: F,
    flow: SignatureFlow,
    depth: u32,
    #[cfg(feature = "diagnostics")] graph: Arc<Node>,
) -> Handler<'a, Output, Descr>
where
    F: Fn(DependencyMap, Cont<'a, Output>) -> Fut,
    F: MaybeSend + MaybeSync + 'a,
    Fut: Future<Output = ControlFlow<Output, DependencyMap>> + MaybeSend + 'a,
{
    from_boxed_with_flow(
        description,
        move |event, cont| Box::pin(f(event, cont)) as HandlerResult<'a, Output>,
        flow,
        depth,
        #[cfg(feature = "diagnostics")]
        graph,
    )
}

// A separate constructor for functions that already return an erased future.
fn from_boxed_with_flow<'a, F, Output, Descr>(
    description: Descr,
    f: F,
    flow: SignatureFlow,
    depth: u32,
    #[cfg(feature = "diagnostics")] graph: Arc<Node>,
) -> Handler<'a, Output, Descr>
where
    F: Fn(DependencyMap, Cont<'a, Output>) -> HandlerResult<'a, Output>
        + MaybeSend
        + MaybeSync
        + 'a,
{
    Handler {
        data: Arc::new(HandlerData { f, description, flow, depth }),
        #[cfg(feature = "diagnostics")]
        graph,
    }
}

/// Constructs an entry point handler.
///
/// The entry forwards its input unchanged to the supplied continuation.
///
/// # Signature
///
/// The run-time type signature of this handler is `HandlerSignature::Entry`.
#[must_use]
#[track_caller]
pub fn entry<'a, Output, Descr>() -> Handler<'a, Output, Descr>
where
    Output: 'a,
    Descr: HandlerDescription,
{
    from_boxed_with_flow(
        Descr::entry(),
        |event, cont| cont(event),
        SignatureFlow::entry(),
        1,
        #[cfg(feature = "diagnostics")]
        Node::leaf(GraphNodeKind::Entry, &HandlerSignature::Entry),
    )
}

#[cfg(test)]
pub(crate) fn help_inference<Output>(h: Handler<Output>) -> Handler<Output> {
    h
}

#[cfg(test)]
#[path = "core_tests.rs"]
mod tests;
