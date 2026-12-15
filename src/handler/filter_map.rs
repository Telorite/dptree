use super::projection::{Projection as ProjectionEffect, ProjectionKind, project};

use crate::{
    Handler, HandlerDescription,
    di::{Asyncify, Injectable},
    send::{MaybeSend, MaybeSync},
};

/// Constructs a handler that optionally passes a value of a new type further.
///
/// If the `proj` function returns `Some(v)` then `v` will be added to the
/// container and passed further in a handler chain. If the function returns
/// `None`, then the handler will return [`std::ops::ControlFlow::Continue`]
/// with the old container.
///
/// The projected value temporarily shadows an existing binding of the same
/// type: downstream handlers observe the produced value instead of the old
/// binding. If the continuation returns `Break`, dispatch ends; the produced
/// value is the one downstream observed. If it returns `Continue`, the
/// entire environment from before this handler is restored (#6/#8): the
/// projected binding is rolled back, and any bindings downstream handlers
/// (such as custom [`crate::from_fn`] handlers) inserted, removed, or
/// overwritten while the projected value was in scope are discarded too.
/// This whole-environment restore — not a per-key rollback of only the
/// projected type — is what keeps branch-local bindings from leaking.
/// External side effects are not rolled back.
#[must_use]
#[track_caller]
pub fn filter_map<'a, Projection, Output, NewType, Args, Descr>(
    proj: Projection,
) -> Handler<'a, Output, Descr>
where
    Asyncify<Projection>: Injectable<Option<NewType>, Args> + MaybeSend + MaybeSync + 'a,
    Output: 'a,
    Descr: HandlerDescription,
    NewType: Send + Sync + 'static,
{
    filter_map_with_description(Descr::filter_map(), proj)
}

/// The asynchronous version of [`filter_map`].
#[must_use]
#[track_caller]
pub fn filter_map_async<'a, Projection, Output, NewType, Args, Descr>(
    proj: Projection,
) -> Handler<'a, Output, Descr>
where
    Projection: Injectable<Option<NewType>, Args> + MaybeSend + MaybeSync + 'a,
    Output: 'a,
    Descr: HandlerDescription,
    NewType: Send + Sync + 'static,
{
    filter_map_async_with_description(Descr::filter_map_async(), proj)
}

/// [`filter_map`] with a custom description.
#[must_use]
#[track_caller]
pub fn filter_map_with_description<'a, Projection, Output, NewType, Args, Descr>(
    description: Descr,
    proj: Projection,
) -> Handler<'a, Output, Descr>
where
    Asyncify<Projection>: Injectable<Option<NewType>, Args> + MaybeSend + MaybeSync + 'a,
    Output: 'a,
    NewType: Send + Sync + 'static,
{
    filter_map_async_with_description(description, Asyncify(proj))
}

/// [`filter_map_async`] with a custom description.
#[must_use]
#[track_caller]
pub fn filter_map_async_with_description<'a, Projection, Output, NewType, Args, Descr>(
    description: Descr,
    proj: Projection,
) -> Handler<'a, Output, Descr>
where
    Projection: Injectable<Option<NewType>, Args> + MaybeSend + MaybeSync + 'a,
    Output: 'a,
    NewType: Send + Sync + 'static,
{
    project(
        description,
        proj,
        |result| match result {
            Some(value) => ProjectionEffect::Bind(value),
            None => ProjectionEffect::Miss,
        },
        ProjectionKind::Optional,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{deps, help_inference};
    use std::ops::ControlFlow;

    crate::cross_test! {
        async fn test_some() {
            let value = 123;

            let result = help_inference(filter_map(move || Some(value)))
                .endpoint(move |event: i32| async move {
                    assert_eq!(event, value);
                    value
                })
                .dispatch(deps![])
                .await;

            assert!(result == ControlFlow::Break(value));
        }

        async fn test_none() {
            let result = help_inference(filter_map(|| None::<i32>))
                .endpoint(|| async move { unreachable!() })
                .dispatch(deps![])
                .await;

            let ControlFlow::Continue(env) = result;
            assert!(env.try_get::<i32>().is_none());
        }
    }
}
