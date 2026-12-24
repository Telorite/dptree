# dptree

**Telorite package:** the registry package name for this fork is `telorite-dptree`.

**Asynchronous dispatch and typed dependency injection for Rust.** Chains
and branches select a route; they do not broadcast an event to every handler.

[Telorite](https://github.com/Telorite) · [CI](https://github.com/Telorite/dptree/actions/workflows/rust.yml) · [Verification](docs/verification.md) · [MIT](LICENSE)

This is the Telorite-maintained fork of [upstream dptree](https://github.com/teloxide/dptree).
The upstream crates.io package is separate. Use the same package source
everywhere handlers cross crate boundaries; a Git revision and a registry
package are different Cargo sources.

## Getting started

dptree 0.6.0 requires Rust 1.85+ (edition 2024) and has no normal Cargo
dependencies with default features. To use the Telorite registry package and keep the existing
import:

```toml
[dependencies]
dptree = { package = "telorite-dptree", version = "0.6.0" }
```

For Git-based distribution instead, use the immutable release tag:

```toml
[dependencies]
dptree = { git = "https://github.com/Telorite/dptree.git", tag = "v0.6.0" }
# Optional: features = ["tagged-dependencies"]
```

For local API documentation, run `cargo doc --all-features --no-deps --open` from the revision you use.


[[`examples/web_server.rs`](examples/web_server.rs)]
```rust
use dptree::prelude::*;

type WebHandler = Endpoint<'static, String>;

#[rustfmt::skip]
#[tokio::main(flavor = "current_thread")]
async fn main() {
    let web_server = dptree::entry()
        .branch(smiles_handler())
        .branch(sqrt_handler())
        .branch(not_found_handler());

    dptree::type_check(web_server.sig(), &dptree::deps!["/smile"], &[]);

    assert_eq!(
        web_server.dispatch(dptree::deps!["/smile"]).await,
        ControlFlow::Break("🙃".to_owned())
    );
    assert_eq!(
        web_server.dispatch(dptree::deps!["/sqrt 16"]).await,
        ControlFlow::Break("4".to_owned())
    );
    assert_eq!(
        web_server.dispatch(dptree::deps!["/lol"]).await,
        ControlFlow::Break("404 Not Found".to_owned())
    );
}

fn smiles_handler() -> WebHandler {
    dptree::filter(|req: &'static str| req.starts_with("/smile"))
        .endpoint(|| async { "🙃".to_owned() })
}

fn sqrt_handler() -> WebHandler {
    dptree::filter_map(|req: &'static str| {
        if req.starts_with("/sqrt") {
            let (_, n) = req.split_once(' ')?;
            n.parse::<f64>().ok()
        } else {
            None
        }
    })
    .endpoint(|n: f64| async move { format!("{}", n.sqrt()) })
}

fn not_found_handler() -> WebHandler {
    dptree::endpoint(|| async { "404 Not Found".to_owned() })
}
```

## Features

- Declarative sync/async filters, projections, inspections and async endpoints; enum destructuring with `case!`.
- Fallible filters and projections (`try_filter`, `try_map`, `try_filter_map` and async variants) stop the route with an error.
- Exact-type dependency injection with copy-on-write binding snapshots and scoped projections.
- Startup validation of declared dependency requirements, scope-aware signature inference and reachability analysis.
- Optional `tagged-dependencies` feature for distinct roles of the same value type.
- Handler descriptions for interest-set composition; optional `diagnostics` for a structural handler graph.
- Poll-scoped instrumentation through `Handler::with_poll_context` and `PollContext`.
- Standard-library-only runtime implementation; no required executor.

### Optional structural diagnostics

`handler.handler_graph()` reports the composition of that same handler,
not which route any input takes. Enable `diagnostics` to opt in. Snapshot IDs
are preorder occurrences: repeated clones retain shared internal metadata
but each occurrence gets its own ID. Static labels added with
`with_graph_label` do not affect dispatch or dependency injection.
Signature type names are diagnostic strings, not identity. Custom handlers,
predicate/projection bodies and context factories are opaque. The API
returns no input values, type IDs or source locations and does not
automatically instrument or log a handler. When combined with `hot-reload`,
the route reports a stable opaque `Reloadable` boundary, not the initial
or latest generation. The caller can explicitly inspect a generation via
`handle.load().handler_graph()`; that snapshot is not a dispatch trace.

```sh
cargo run --locked --features diagnostics --example handler_graph
```

A Telorite-tests consumer can snapshot the deliberately labelled route
immediately before passing the very same handler to its mock dispatcher:

```rust,ignore
let tree: teloxide::dispatching::UpdateHandler<teloxide::RequestError> =
    build_handler_tree().with_graph_label("service-replies");
let graph = tree.handler_graph();
let mut mock = teloxide_tests::MockBot::new(synthetic_update, tree);
mock.dispatch().await;
// Match expected labelled occurrences to separately declared synthetic probes.
// The graph alone does not discover Telegram command names or authorize a route.
```

For local evaluation of 0.6.1 before publication, update all exact consumer
version requirements to 0.6.1 and use a single local override for
**all** registry-identity dptree edges. A path patch cannot satisfy a
consumer pinned to `=0.6.0`. After publication the patch is unnecessary.
Enable the feature via the direct dev dependency; do not mix a Git Telorite
core with another registry core just to enable the graph:

```toml
[dev-dependencies]
dptree = { package = "telorite-dptree", version = "=0.6.1", features = ["diagnostics"] }

[patch.crates-io]
telorite-dptree = { path = "../dptree" }
```

Only `diagnostics`-enabled builds carry graph metadata; the default build
has no graph allocation, API, or dispatch instrumentation.

## Platform support

Native Rust is the primary supported environment of this fork. Existing
`wasm32` compatibility is retained where practical; we do not intentionally
break it merely to simplify native code.

Compile checks cover two distinct contracts: `wasm32-unknown-unknown`
allows local, non-`Send` callbacks and futures; `wasm32-unknown-emscripten`
requires the same `Send`/`Sync` bounds as native targets. The latter is
needed by the [Teloxide Tokio/Workers fixture](https://github.com/Mar2ianen/teloxide-fork/tree/next/experiments/cloudflare-tokio).
`bash tests/workerd/check.sh` builds the bare-WASM fixture and runs it in
pinned Workerd. The Worker asserts routing, local-future suspension/resume,
and restoration of shadowed dependencies after a branch declines. The
Emscripten Tokio/Workerd runtime is also exercised by the separate Teloxide
consumer fixture. Neither fixture is a general Workers deployment guarantee.

## Dispatch semantics

| Primitive | Meaning |
| --- | --- |
| `entry()` | Pass the input to the continuation. |
| `chain(next)` | Run the next handler when the current handler invokes its continuation. |
| `branch(next)` | Run a nested route; a declining nested route allows the outer continuation, a Break terminates it. |
| `filter` / `filter_map` | Continue on a match; otherwise decline. `filter_map` introduces a scoped binding on a match. |
| `map` | Introduce a scoped binding and invoke the continuation. |
| `inspect` | Execute a side effect and continue without introducing a binding. |
| `endpoint` | Return `ControlFlow::Break(output)` without invoking the continuation. |
| `try_*` | On Err, return Break carrying the error via the `Fallible` output contract; do not fall through. |

The web example uses first-match routing: a successful endpoint terminates dispatch. A returned `Continue(map)` is not the same thing as invoking the outer continuation. The analysis distinguishes these paths. Chaining after a statically terminal route is rejected; unreachable sibling requirements are not demanded. See [handler implementation](src/handler/core.rs) and [signature analysis](src/handler/signature.rs).

Built-in composition enforces a maximum tree depth (`MAX_HANDLER_DEPTH`, 1024): `chain`, `branch`, and `with_poll_context` panic at construction past the limit, because dispatch and drop recurse per level and an unbounded tree would overflow the stack and abort. Split deeper trees at `dispatch` boundaries.

## Dependency injection and scope

`deps!` builds a `DependencyMap`. Each exact concrete `TypeId` identifies one binding; inserting the same type replaces the old value. Built-in injection clones values into callback arguments (use an explicit shared type such as `Arc<T>` for expensive values). `get` returns an Arc and panics if absent; `try_get` returns an Option. Trait objects must be coerced to their requested exact type before insertion. Type names are diagnostic labels, not identifiers.

Cloning a map shares its binding table and stored values. Mutation uses copy-on-write; logical snapshots have independent bindings, but shared interior mutability and external side effects are not isolated. Equality compares the set of types, not their values. Neither reference counts nor allocation strategy are API guarantees.

Built-in projections restore the complete original dependency environment on Continue, including shadowed values; they do not export local bindings into siblings or roll back external effects. `HandlerSignature` records required inputs, guaranteed/conditional continuation outputs and whether the outer continuation may be invoked. Conditional outcomes cannot discharge required inputs. These summaries describe continuation effects, not the environment returned by dispatch.

Call `dptree::type_check(handler.sig(), &deps, &[])` before dispatch. The final slice can declare additional assumed types (via `Type::of::<T>()`); callers must actually supply those values at runtime. Validation checks declared type availability, not callback behavior. Missing dependencies panic with source locations and type-identity collision diagnostics. Custom `from_fn` handlers and `Injectable` implementations must honor their signatures and preserve incoming bindings on continuation/Continue as required by their contracts. See [DI](src/di.rs), [diagnostics](src/handler/diagnostics.rs) and [verification contract](docs/verification.md).

### Tagged dependency roles

Enable `tagged-dependencies` to distinguish otherwise identical value types:

```rust
use dptree::{deps, Tagged};

enum Original {}
enum Replied {}

let env = deps![100_u32, Tagged::<Original, _>::new(80_u32),
                Tagged::<Replied, _>::new(50_u32)];
assert_eq!(*env.get::<u32>(), 100);
assert_eq!(*env.get::<Tagged<Original, u32>>().as_inner(), 80);
assert_eq!(*env.get::<Tagged<Replied, u32>>().as_inner(), 50);
```

Tags are compile-time markers, not stored values. The whole tagged type is the key; identical tags and value types still replace one another. Tags do not make missing dependencies compile-time errors. Handlers can receive `Tagged<Role, T>` as an ordinary typed argument.

## Instrumentation

`Handler::with_poll_context(factory)` creates a context through dependency injection and enters it around each poll and normal destruction of the wrapped future, including cancellation after context creation. Its guard does not survive Pending or an await. It preserves the wrapped control-flow result, includes the factory's dependency requirements and conservatively accounts for context effects in descriptions. A factory runs even if a later filter declines the event. Panics propagate; destruction during unwinding does not re-enter the context. See [PollContext](src/handler/context.rs) and [tests](tests/poll_context.rs). No tracing or telemetry backend is required.

## Implementation and verification

The runtime is continuation-passing. Built-in handlers use `Injectable::invoke` to avoid constructing a bound callable per invocation; the default method preserves custom injectors. The DI table is lazily allocated and copy-on-write, not a persistent path-copy tree. Scope/reachability algebra is separated from execution. See [verification contract](docs/verification.md) for the property, differential, fuzz, mutation, Lean and benchmark work, including open proof/reproducibility gates. Independent model proofs do not establish end-to-end Rust correctness. Performance numbers apply only to their measured revisions and workloads.

Useful local checks (development dependencies and verification tools may require newer toolchains than the library MSRV):

```sh
cargo test --all-features
cargo test --no-default-features
cargo doc --all-features --no-deps
```

For prospective features, see [TODO](TODO.md). Future event-driven composition is a design proposal, not an implemented broadcast or subscription API.

## Troubleshooting

### `the trait bound [closure@examples/state_machine.rs:150:20: 150:92]: Injectable<_, bool, _> is not satisfied`

This error means that your handler does not implement the `Injectable` trait. Ensure that your update type implements `Clone`. If it is too expensive to clone every single update, you can wrap it into `Arc`.

## License

[MIT](LICENSE).
