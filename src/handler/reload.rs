//! Hot replacement of a prepared handler subtree (feature `hot-reload`).
//!
//! [`Handler::reloadable`] installs a single stable entry point into a
//! replaceable subtree. Every entry into the route loads one immutable
//! snapshot of the current handler, keeps that snapshot alive for the whole
//! call, and executes it with the caller's original continuation — so
//! `chain` semantics are preserved exactly, unlike a nested `dispatch`
//! (which would substitute a terminal continuation; see
//! [`Handler::branch`]). A call already suspended inside the subtree
//! finishes on the generation it entered with; the next entry after a
//! successful replacement sees the new generation. Clones of the route
//! share the same storage and observe replacements.
//!
//! Replacement is deliberately conservative: the candidate must have the
//! same [`HandlerSignature`] as the handler the route was created with
//! (compared ignoring diagnostic source locations, which are not part of
//! the interface), must not be deeper than it (the route's declared
//! composition depth stays truthful for built-in compositions; custom
//! handlers own their recursion, as everywhere in dptree), and must carry
//! a [`HandlerDescription`] equal to the route's. The description check
//! is what keeps pre-dispatch filtering by description (e.g.
//! `InterestSet`) sound across swaps: a generation observing different
//! event kinds than the route advertises is rejected. This is why the
//! hot-reload entry points require `Descr: Clone + PartialEq` — a new
//! API, so no existing handler gains bounds.
//!
//! The snapshot is taken per route entry. An owner that must pin one
//! generation across several entries within a single event can call
//! [`ReloadHandle::load`] once and execute that handler value directly.
//!
//! Hot-swapping new machine code into a running binary is out of scope:
//! both generations are ordinary `Handler` values compiled into the same
//! binary. Filesystem watching and on-disk rollback belong to the
//! application layer, not to this mechanism.

use std::{fmt, sync::Arc};

use arc_swap::ArcSwap;

use super::{Handler, HandlerDescription, HandlerSignature, description};

/// Handle to the storage behind a [`Handler::reloadable`] route.
///
/// Cloning is cheap and all clones share one storage: a replacement made
/// through any clone is visible to every clone of the route.
///
/// Do not capture a handle (or route clone) inside an installed
/// generation's closures: storage → generation → handle → storage is a
/// reference cycle that keeps the generation alive after all external
/// references drop. Capture [`ReloadHandle::load`] snapshots instead.
pub struct ReloadHandle<'a, Output, Descr = description::Unspecified> {
    current: Arc<ArcSwap<Handler<'a, Output, Descr>>>,
    expected_signature: HandlerSignature,
    expected_description: Descr,
    max_depth: u32,
}

impl<Output, Descr: Clone> Clone for ReloadHandle<'_, Output, Descr> {
    fn clone(&self) -> Self {
        ReloadHandle {
            current: Arc::clone(&self.current),
            expected_signature: self.expected_signature.clone(),
            expected_description: self.expected_description.clone(),
            max_depth: self.max_depth,
        }
    }
}

impl<'a, Output, Descr> ReloadHandle<'a, Output, Descr>
where
    Output: 'a,
    Descr: HandlerDescription + Clone + PartialEq,
{
    pub(super) fn new(initial: Handler<'a, Output, Descr>, max_depth: u32) -> Self {
        ReloadHandle {
            expected_signature: initial.sig().clone(),
            expected_description: initial.description().clone(),
            current: Arc::new(ArcSwap::from_pointee(initial)),
            max_depth,
        }
    }

    pub(super) fn storage(&self) -> Arc<ArcSwap<Handler<'a, Output, Descr>>> {
        Arc::clone(&self.current)
    }

    /// Atomically publishes `next` as the handler seen by subsequent route
    /// entries and returns the previously installed handler.
    ///
    /// The candidate is accepted only if its [`HandlerSignature`] matches
    /// the route's (ignoring diagnostic locations), its description
    /// equals the route's, and its composition depth does not exceed the
    /// initial handler's. An incompatible candidate is returned inside
    /// [`IncompatibleHandler`] and the installed handler is left
    /// unchanged; this method never panics on mismatch.
    pub fn replace(
        &self,
        next: Handler<'a, Output, Descr>,
    ) -> Result<Handler<'a, Output, Descr>, IncompatibleHandler<'a, Output, Descr>> {
        let compatible = signatures_compatible(next.sig(), &self.expected_signature)
            && *next.description() == self.expected_description
            && next.composition_depth() <= self.max_depth;
        if !compatible {
            return Err(IncompatibleHandler(next));
        }
        let previous = self.current.swap(Arc::new(next));
        Ok((*previous).clone())
    }
}

impl<'a, Output, Descr> ReloadHandle<'a, Output, Descr>
where
    Output: 'a,
    Descr: HandlerDescription,
{

    /// Loads the currently installed handler as an owned snapshot value.
    ///
    /// The returned handler keeps its generation alive independently of
    /// later replacements.
    pub fn load(&self) -> Handler<'a, Output, Descr> {
        (*self.current.load_full()).clone()
    }

    /// The signature a replacement candidate must match.
    ///
    /// Compatibility comparison ignores diagnostic source locations, so
    /// do not compare candidates against this value with `==`: a handler
    /// built at another call site carries different obligation locations
    /// despite being compatible.
    pub fn expected_signature(&self) -> &HandlerSignature {
        &self.expected_signature
    }

    /// The description a replacement candidate must equal.
    pub fn expected_description(&self) -> &Descr {
        &self.expected_description
    }
}

/// Structural signature equality ignoring diagnostic source locations.
///
/// `HandlerSignature` stamps obligations with the `#[track_caller]`
/// location of the constructing call, which is presentation detail, not
/// interface: two filters built at different call sites are the same
/// contract. Compatibility compares obligation type keys, guaranteed and
/// conditional outcomes, and the `continues` flag.
fn signatures_compatible(a: &HandlerSignature, b: &HandlerSignature) -> bool {
    use HandlerSignature::{Entry, Other};
    match (a, b) {
        (Entry, Entry) => true,
        (
            Other {
                obligations: a_obligations,
                guaranteed_outcomes: a_guaranteed,
                conditional_outcomes: a_conditional,
                continues: a_continues,
            },
            Other {
                obligations: b_obligations,
                guaranteed_outcomes: b_guaranteed,
                conditional_outcomes: b_conditional,
                continues: b_continues,
            },
        ) => {
            a_obligations.keys().eq(b_obligations.keys())
                && a_guaranteed == b_guaranteed
                && a_conditional == b_conditional
                && a_continues == b_continues
        }
        _ => false,
    }
}

/// A candidate handler rejected by [`ReloadHandle::replace`].
///
/// The rejected handler is handed back so the caller can inspect, adapt,
/// or simply drop it; the installed generation is unchanged.
pub struct IncompatibleHandler<'a, Output, Descr = description::Unspecified>(
    pub Handler<'a, Output, Descr>,
);

impl<'a, Output, Descr> IncompatibleHandler<'a, Output, Descr> {
    /// Returns the rejected handler value.
    pub fn into_handler(self) -> Handler<'a, Output, Descr> {
        self.0
    }
}

impl<Output, Descr> fmt::Debug for IncompatibleHandler<'_, Output, Descr> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IncompatibleHandler").finish_non_exhaustive()
    }
}

impl<Output, Descr> fmt::Display for IncompatibleHandler<'_, Output, Descr> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("handler is incompatible with the reloadable route: signature or depth differs")
    }
}

impl<Output, Descr> std::error::Error for IncompatibleHandler<'_, Output, Descr> {}
