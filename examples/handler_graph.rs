use dptree::{
    Handler,
    handler_graph::{GraphEdgeRole, GraphNodeKind},
};

fn main() {
    let pong = dptree::filter(|input: &'static str| input == "/ping")
        .endpoint(|| async { "pong" })
        .with_graph_label("ping");
    let tree: Handler<_> = dptree::entry().branch(pong);
    let graph = tree.handler_graph();
    assert_eq!(graph.nodes[0].kind, GraphNodeKind::Branch);
    assert!(graph.edges.iter().any(|edge| edge.role == GraphEdgeRole::BranchNested));
    assert!(graph.nodes.iter().any(|node| node.label == Some("ping")));
    for node in graph.nodes {
        println!("{:?}: {:?} {:?}", node.id, node.kind, node.label);
    }
}
