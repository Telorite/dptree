use dptree::{di::CompiledFn, Handler};

#[cfg(any(not(target_arch = "wasm32"), target_os = "emscripten"))]
fn main() {
    fn thread_safe<T: Send + Sync>() {}
    fn send<T: Send>(_: T) {}

    thread_safe::<Handler<'static, ()>>();
    thread_safe::<CompiledFn<'static, ()>>();
    let handler: Handler<'static, ()> = dptree::endpoint(|| async {});
    send(handler.dispatch(dptree::deps![]));
}

#[cfg(all(target_arch = "wasm32", not(target_os = "emscripten")))]
fn main() {
    use std::{future::ready, rc::Rc};

    let local = Rc::new(1_u32);
    let handler: Handler<'static, u32> = dptree::endpoint(move || {
        let local = Rc::clone(&local);
        async move {
            ready(()).await;
            *local
        }
    });
    let _ = handler;
    let _: Option<CompiledFn<'_, u32>> = None;
}
