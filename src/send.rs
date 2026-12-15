//! Target-dependent execution bounds. Native and Emscripten handlers require thread
//! safety; other wasm32 handlers may use local futures and callbacks.

use std::{future::Future, pin::Pin};

/// Requires Send on native and Emscripten targets; no extra bound on other wasm32 targets.
#[cfg(any(not(target_arch = "wasm32"), target_os = "emscripten"))]
pub trait MaybeSend: Send {}
#[cfg(any(not(target_arch = "wasm32"), target_os = "emscripten"))]
impl<T: Send + ?Sized> MaybeSend for T {}

/// Requires Send on native and Emscripten targets; no extra bound on other wasm32 targets.
#[cfg(all(target_arch = "wasm32", not(target_os = "emscripten")))]
pub trait MaybeSend {}
#[cfg(all(target_arch = "wasm32", not(target_os = "emscripten")))]
impl<T: ?Sized> MaybeSend for T {}

/// Requires Sync on native and Emscripten targets; no extra bound on other wasm32 targets.
#[cfg(any(not(target_arch = "wasm32"), target_os = "emscripten"))]
pub trait MaybeSync: Sync {}
#[cfg(any(not(target_arch = "wasm32"), target_os = "emscripten"))]
impl<T: Sync + ?Sized> MaybeSync for T {}

/// Requires Sync on native and Emscripten targets; no extra bound on other wasm32 targets.
#[cfg(all(target_arch = "wasm32", not(target_os = "emscripten")))]
pub trait MaybeSync {}
#[cfg(all(target_arch = "wasm32", not(target_os = "emscripten")))]
impl<T: ?Sized> MaybeSync for T {}

/// A pinned, erased future; Send is required on native and Emscripten targets.
#[cfg(any(not(target_arch = "wasm32"), target_os = "emscripten"))]
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;
#[cfg(all(target_arch = "wasm32", not(target_os = "emscripten")))]
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + 'a>>;
