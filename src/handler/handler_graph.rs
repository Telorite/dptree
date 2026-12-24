//! Optional, read-only snapshot of a handler's built-in composition.
//!
//! Enable Cargo feature `diagnostics`. This module never executes or reflects
//! on closures. It emits no event payloads, source locations, or type IDs.

use super::signature::HandlerSignature;
use std::sync::Arc;

/// One structural occurrence ID, assigned in preorder within a snapshot.
/// Not a persistent ID or a handler execution trace.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct GraphNodeId(pub usize);

/// Known construction, not inferred callback behavior.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum GraphNodeKind {
    Entry,
    Chain,
    Branch,
    PollContext,
    Endpoint,
    Inspect,
    Guard,
    Projection,
    /// Stable reloadable boundary; its active generation is intentionally
    /// opaque.
    Reloadable,
    /// Custom `from_fn` (including custom descriptions).
    Opaque,
}

impl GraphNodeKind {
    /// Whether this node wraps an uninspected callback. For a known primitive
    /// only its combinator category is known (e.g. not a guard's predicate).
    #[must_use]
    pub const fn callback_is_opaque(self) -> bool {
        !matches!(self, Self::Entry | Self::Chain | Self::Branch)
    }
}

/// Ordered role of a structural child. Edges are not executed transitions.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum GraphEdgeRole {
    /// Left operand; runs with the composition's continuation.
    Left,
    /// Right operand; invoked as the left operand's continuation.
    ChainNext,
    /// Nested right operand; invoked with its own terminal continuation.
    /// Its Continue can reach the composition's outer continuation.
    BranchNested,
    /// Handler polled by a context wrapper.
    ContextInner,
}

/// Debug hints from the existing DI signature. Names are sorted display
/// labels within this build, not equality, portable identity or ABI.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GraphSignatureHints {
    pub required_type_names: Vec<&'static str>,
    pub guaranteed_type_names: Vec<&'static str>,
    pub conditional_type_names: Vec<&'static str>,
    pub may_invoke_continuation: bool,
}

impl GraphSignatureHints {
    fn new(signature: &HandlerSignature) -> Self {
        fn names(iter: impl Iterator<Item = &'static str>) -> Vec<&'static str> {
            let mut names: Vec<_> = iter.collect();
            names.sort_unstable();
            names.dedup();
            names
        }

        match signature {
            HandlerSignature::Entry => Self {
                required_type_names: Vec::new(),
                guaranteed_type_names: Vec::new(),
                conditional_type_names: Vec::new(),
                may_invoke_continuation: true,
            },
            HandlerSignature::Other {
                obligations,
                guaranteed_outcomes,
                conditional_outcomes,
                continues,
            } => Self {
                required_type_names: names(obligations.keys().map(|ty| ty.name)),
                guaranteed_type_names: names(guaranteed_outcomes.iter().map(|ty| ty.name)),
                conditional_type_names: names(conditional_outcomes.iter().map(|ty| ty.name)),
                may_invoke_continuation: *continues,
            },
        }
    }
}

/// A flattened structural occurrence. Equal shared children appear at their
/// respective occurrence IDs; memory addresses are never used as IDs.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GraphNode {
    pub id: GraphNodeId,
    pub kind: GraphNodeKind,
    pub label: Option<&'static str>,
    /// Declared DI contribution for a leaf. Aggregate DI lives on the
    /// snapshot rather than storing a second whole signature at every edge.
    pub leaf_signature: Option<GraphSignatureHints>,
}

/// A parent and its ordered child role.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct GraphEdge {
    pub parent: GraphNodeId,
    pub child: GraphNodeId,
    pub role: GraphEdgeRole,
}

/// Deterministic, in-memory snapshot of the exact composed handler.
/// It does not report runtime route acceptance or catch custom handlers that
/// dispatch a second tree inside an opaque callback.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HandlerGraph {
    pub nodes: Vec<GraphNode>,
    pub edges: Vec<GraphEdge>,
    pub root_signature: GraphSignatureHints,
}

#[derive(Clone)]
enum Links {
    Leaf(Arc<GraphSignatureHints>),
    Binary(Arc<Node>, Arc<Node>),
    Context(Arc<Node>),
    /// Temporary empty state for iterative drop.
    Empty,
}

pub(super) struct Node {
    kind: GraphNodeKind,
    label: Option<&'static str>,
    links: Links,
}

impl Node {
    pub(super) fn leaf(kind: GraphNodeKind, signature: &HandlerSignature) -> Arc<Self> {
        Arc::new(Self {
            kind,
            label: None,
            links: Links::Leaf(Arc::new(GraphSignatureHints::new(signature))),
        })
    }

    pub(super) fn binary(kind: GraphNodeKind, left: &Arc<Self>, right: &Arc<Self>) -> Arc<Self> {
        Arc::new(Self { kind, label: None, links: Links::Binary(left.clone(), right.clone()) })
    }

    pub(super) fn context(inner: &Arc<Self>) -> Arc<Self> {
        Arc::new(Self {
            kind: GraphNodeKind::PollContext,
            label: None,
            links: Links::Context(inner.clone()),
        })
    }

    pub(super) fn with_label(&self, label: &'static str) -> Arc<Self> {
        Arc::new(Self { kind: self.kind, label: Some(label), links: self.links.clone() })
    }

    pub(super) fn snapshot(&self, root_signature: &HandlerSignature) -> HandlerGraph {
        let mut result = HandlerGraph {
            nodes: Vec::new(),
            edges: Vec::new(),
            root_signature: GraphSignatureHints::new(root_signature),
        };
        let mut stack = vec![(self, None)];
        while let Some((node, edge)) = stack.pop() {
            let id = GraphNodeId(result.nodes.len());
            if let Some((parent, role)) = edge {
                result.edges.push(GraphEdge { parent, child: id, role });
            }
            let leaf_signature = match &node.links {
                Links::Leaf(signature) => Some((**signature).clone()),
                Links::Binary(left, right) => {
                    let right_role = match node.kind {
                        GraphNodeKind::Chain => GraphEdgeRole::ChainNext,
                        GraphNodeKind::Branch => GraphEdgeRole::BranchNested,
                        _ => unreachable!("binary node has a composition kind"),
                    };
                    stack.push((right.as_ref(), Some((id, right_role))));
                    stack.push((left.as_ref(), Some((id, GraphEdgeRole::Left))));
                    None
                }
                Links::Context(inner) => {
                    stack.push((inner.as_ref(), Some((id, GraphEdgeRole::ContextInner))));
                    None
                }
                Links::Empty => unreachable!("empty links only exist during drop"),
            };
            result.nodes.push(GraphNode { id, kind: node.kind, label: node.label, leaf_signature });
        }
        result
    }
}

fn take_children(links: &mut Links, pending: &mut Vec<Arc<Node>>) {
    match std::mem::replace(links, Links::Empty) {
        Links::Binary(left, right) => pending.extend([left, right]),
        Links::Context(inner) => pending.push(inner),
        Links::Leaf(_) | Links::Empty => {}
    }
}

impl Drop for Node {
    fn drop(&mut self) {
        // Arc::into_inner guarantees one owner of a shared node receives its
        // value, including when shared graph roots drop concurrently.
        // Consume its child links before dropping the value, avoiding recursive
        // metadata destruction independent of the runtime's existing bound.
        let mut pending = Vec::new();
        take_children(&mut self.links, &mut pending);
        while let Some(shared) = pending.pop() {
            if let Some(mut unique) = Arc::into_inner(shared) {
                take_children(&mut unique.links, &mut pending);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn topology_labels_and_composition_share_allocations() {
        let left = Node::leaf(GraphNodeKind::Entry, &HandlerSignature::Entry);
        let root = Node::binary(GraphNodeKind::Chain, &left, &left);
        let relabeled = root.with_label("new");
        let Links::Binary(a, b) = &relabeled.links else { panic!("expected binary") };
        assert!(Arc::ptr_eq(a, &left) && Arc::ptr_eq(b, &left));
        assert_eq!(root.label, None);
        drop(root);
        assert_eq!(Arc::strong_count(&left), 3);
    }

    #[test]
    fn graph_drop_does_not_need_the_dispatch_stack_bound() {
        // Test the metadata mechanism in isolation; production handlers
        // still refuse to compose larger than MAX_HANDLER_DEPTH.
        let leaf = Node::leaf(GraphNodeKind::Entry, &HandlerSignature::Entry);
        let root = (0..16_384)
            .fold(leaf.clone(), |root, _| Node::binary(GraphNodeKind::Branch, &root, &leaf));
        let snapshot = root.snapshot(&HandlerSignature::Entry);
        assert_eq!(snapshot.nodes.len(), 32_769);
        drop(root);
        assert_eq!(Arc::strong_count(&leaf), 1);
    }
}
