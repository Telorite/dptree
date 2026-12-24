# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## 0.6.1

Adds the opt-in `hot-reload` feature: `Handler::reloadable` splits a
prepared handler into a stable route and a `ReloadHandle` that atomically
publishes replacement generations. Each route entry executes one snapshot
with the caller's original continuation, so `chain`/`branch` semantics are
preserved; in-flight calls finish on their entry generation. Candidates
must match the route's signature (ignoring diagnostic source locations)
and description, and must not exceed its depth. Incompatible candidates
are rejected without touching the installed handler. Disabling the feature
omits the reload API and its optional dependency.

Adds optional `diagnostics` structural handler graph snapshots and static
labels, with a stable opaque reloadable boundary when used together with
`hot-reload`. Adds optional `declarative` validated JSON rules, compiled
predicate/action factories, and sequential multi-match execution. The
default dependency tree remains unchanged.

Adds the fallible `try_type_check` API and `TypeCheckError` to validate
declared dependency obligations without panicking. The existing
`type_check` remains the panicking convenience API.

## 0.6.0

The first stable 0.6 release of this fork. It includes the rc.1 and rc.2
runtime changes below and the subsequent source-linked verification work
for reachability/effects and InterestSet. Initially released as a GitHub
source tag, then published to crates.io as `telorite-dptree` 0.6.0.
The proof scope does not include arbitrary handlers, the full async
dispatcher, stack usage, or Workers execution.

Emscripten dispatch uses native-equivalent thread-safety bounds so a
Tokio worker can own and poll a handler. Bare WASM keeps local callbacks
and futures.

When upgrading from registry dptree 0.5.1, use the same Git source and
revision across crate boundaries. See the README for conditional output,
continuation, composition-budget, and WebAssembly support contracts.

## 0.6.0-rc.2 — GitHub prerelease

The candidate builds on 0.6.0-rc.1 and addresses fork issues #4–#8.

### Fixed

- #4: built-in composition now enforces `MAX_HANDLER_DEPTH` (1024) at construction. `chain`, `branch`, and `with_poll_context` panic recoverably (catchable with `catch_unwind`) instead of letting dispatch polling or drop overflow the stack and abort on deeply nested trees. Depth accounting counts handler nodes visited on a dispatch path (`a + b + 1` per composition, including shared subtrees composed via clones), not tree height. Trees at the limit dispatch and drop safely on ordinary thread stacks; regression tests cover deep chains, branches, and balanced clone-doubled trees in debug and release.
- #7: `Type` equality, ordering, and hashing now agree on `TypeId` identity only; the label is purely presentational. Alias-labelled obligations/assumptions deduplicate in signature composition, and diagnostics sort by label at print time to preserve alphabetical output. Note: iteration order of `BTreeMap`/`BTreeSet` keyed by `Type` now follows `TypeId`, not the label.
- #5: `DependencyMap` equality remains key-only by deliberate decision (values are `dyn Any` and cannot be compared generally), now documented prominently on `DependencyMap` (and at its `PartialEq` impl), with in-repo tests/doctests that used `==` as value assertions rewritten to compare values via `get`.
- #6: the whole-environment rollback of `map`/`filter_map`/`try_map`/`try_filter_map` on `Continue` is now documented as the contract on all four projections (including that downstream custom-handler inserts/removals/overwrites are discarded, which is what prevents branch-local leaks), pinned by mixed builtin+custom regression tests. Per-key rollback was rejected: it would leak branch-local bindings.
- #8: overwrite semantics documented uniformly: `insert_container` replacements are not returned (unlike `insert`), and projection shadowing is pinned on both paths — the produced value wins downstream on `Break`, the original binding is restored on `Continue`.

## 0.6.0-rc.1 — GitHub prerelease

This fork release candidate targets Rust 1.85+ and is not published to crates.io.
Use the pinned fork revision for evaluation. This is not a stable release: the
full reproducibility and negative/differential proof gates are still open.

### Fixed

- Fix dependency inference across branches: scoped projections no longer satisfy sibling/outer inputs, and conditional outputs no longer discharge required inputs. A statically terminal branch cannot revive its continuation; chaining after it is rejected as dead code. Unreachable branch inputs are not required. The public signature layout is unchanged; custom handlers must preserve input bindings on Continue.

### Changed

- Native-first CI; retain existing wasm32-compatible callback and future bounds without requiring WASM jobs on every PR. Active WASM support requires downstream consumers and a responsible maintainer.
- Remove normal Cargo dependencies; diagnostics are plain text.
- Use copy-on-write dependency tables. Logical snapshots and value identity are preserved; Arc strong counts are an implementation detail.
- Consolidate projection execution and signature inference; bypass bound-callable allocation and redundant continuation boxing for built-in dispatch.

### Added

- Add a default `Injectable::invoke` method, preserving custom `inject` implementations.
- Add `Handler::with_poll_context` and `PollContext` for poll-scoped instrumentation with unchanged control-flow results.
- Optional `tagged-dependencies` feature: inject values of the same type under distinct role tags without overwriting an untagged value.

 - Support for the trailing comma in the `deps` macro ([PR #37](https://github.com/teloxide/dptree/pull/37)).
  - Fallible handlers `try_filter`, `try_map`, `try_filter_map` (and their `_async` variants), which let a function return `Result` and short-circuit the whole handler chain with `ControlFlow::Break` on `Err`. Requires the handler `Output` to implement the new `Fallible` trait.
 - The `Fallible` trait (with a blanket implementation for `Result<T, E>`), used by the fallible handlers to build the `Err` half of the output.

## 0.5.1 - 2025-07-10

### Fixed

 - Fix `PartialEq` and `Ord` implementations. ([PR #36](https://github.com/teloxide/dptree/pull/36))
   - For `Type` they were inconsistent and are replaced by the standard derived implementations.
   - Adding a length check when checking equality of `DependencyMap`.

## 0.5.0 - 2025-06-19

### Added

 - The `continues` field in `HandlerSignature::Other { ... }` that allows us to detect some instances of dead code [**BC**].

### Changed

 - Panic in the `chain` method if the second handler is considered dead code [**BC**].

## 0.4.3 - 2025-06-10

### Changed

 - Make the type checker's error message more user-friendly.

## 0.4.2 - 2025-06-02

### Fixed

 - Outdated run-time signatures in the documentation.

## 0.4.1 - 2025-06-02

### Fixed

 - The failing crates.io build and outdated documentation.

## 0.4.0 - 2025-06-02

### Added

 - The `type_check` function that performs run-time type checking. Call this function to ensure that all types required by your handler are present in `di::DependencyMap` ([PR #23](https://github.com/teloxide/dptree/pull/23)).
 - The `HandlerSignature` and `Type` types.
 - The `Handler::sig` function.
 - The `di::Injectable::input_types` associated function [**BC**].
 - The `DependencyMap::try_get` method ([PR #29](https://github.com/teloxide/dptree/pull/29)).

### Changed

 - `Handler` now accepts only the `Output` and `Descr` type parameters, without `Input` [**BC**].
 - The `Output` generic of `di::Injectable` is now required to be `'static` [**BC**].
 - Function parameters in the implementation of `di::Injectable` for functions are now required to be `'static` [**BC**].
 - `Handler::{chain, branch}` now panic if the second handler is `dptree::entry()` [**BC**].
 - The following functions now accept the `sig: HandlerSignature` parameter [**BC**]:
   - `from_fn`
   - `from_fn_with_description`
 - Always use `di::DependencyMap` instead of a generic `Input` type.
 - The handlers now can accept up to 12 parameters instead of 9 ([PR #28](https://github.com/teloxide/dptree/pull/28)).

### Removed

 - The `di::{Insert, DependencySupplier}` traits.

## 0.3.0 - 2022-07-19

### Added

 - `inspect{,_async}{,_with_description}` functions for creating inspection handlers.
 - `Handler::{filter,filter_map,map,inspect}{,_async}` convenience methods.

### Changed

 - Removed a few useless bounds from several methods ([PR #13](https://github.com/teloxide/dptree/pull/13)).
 - `Cont` is now `FnOnce` instead of `Fn` ([PR #15](https://github.com/teloxide/dptree/pull/15)).

### Fixed

 - Fix the inference algorithm of allowed updates ([PR #16](https://github.com/teloxide/dptree/pull/16)).

## 0.2.1 - 2022-04-27

### Added

 - The `dptree::case!` macro for enumeration destructuring.

## 0.2.0 - 2022-04-18

### Added

 - Introspection facilities:
   - The `HandlerDescription` trait.
   - Build-in description types: `crate::description::{Unspecified, EventKind}`.
   - Functions constructing handlers with descriptions: `filter_async_with_description`, `filter_map_async_with_description`, `filter_map_with_description`, `filter_with_description`, `from_fn_with_description`, `map_async_with_description`, `map_with_description`.

## 0.1.2 - 2022-04-04

### Added

 - `DependencyMap::insert_container` ([PR #7](https://github.com/teloxide/dptree/pull/7)).
 - `map` and `map_async` ([PR #8](https://github.com/teloxide/dptree/pull/8)).

## 0.1.1 - 2022-03-21

### Fixed

 - Emit a full list of available types on `DependencyMap::get` panic ([PR #6](https://github.com/teloxide/dptree/pull/6)).

## 0.1.0 - 2022-02-05

### Added

 - This badass library.
