//! Predicate execution shared by fallible and infallible filters.
use super::{core::from_fn_with_flow, signature::{PrimitiveKind, SignatureFlow}};
use crate::{di::Injectable, send::{MaybeSend, MaybeSync}, Handler};
use std::{ops::ControlFlow, sync::Arc};

pub(super) enum Decision<Output> {
    Pass,
    Miss,
    Stop(Output),
}

#[track_caller]
pub(super) fn guard<'a, P, R, Output, Args, Descr>(
    description: Descr,
    predicate: P,
    decide: fn(R) -> Decision<Output>,
) -> Handler<'a, Output, Descr>
where
    P: Injectable<R, Args> + MaybeSend + MaybeSync + 'a,
    R: 'static,
    Output: 'a,
{
    let predicate = Arc::new(predicate);
    from_fn_with_flow(
        description,
        move |env, cont| {
            let predicate = Arc::clone(&predicate);
            async move {
                // Consume the decision before awaiting: Output need not be Send.
                match decide(predicate.invoke(&env).await) {
                    Decision::Pass => {}
                    Decision::Miss => return ControlFlow::Continue(env),
                    Decision::Stop(output) => return ControlFlow::Break(output),
                }
                cont(env).await
            }
        },
        SignatureFlow::primitive(P::obligations(), PrimitiveKind::Guard),
        #[cfg(feature = "diagnostics")]
        super::handler_graph::GraphNodeKind::Guard,
    )
}
