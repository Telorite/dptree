use std::{
    future::{Future, poll_fn},
    ops::ControlFlow,
    rc::Rc,
    task::{Context, Poll, Waker},
};

#[derive(Clone, Copy)]
struct Event(u32);

#[derive(Clone, Copy)]
struct Projected(u32);

/// Poll a synthetic future that yields once and wakes itself. No executor,
/// timer, or external I/O is needed inside the test Worker.
fn run<T>(future: impl Future<Output = T>) -> T {
    let mut future = std::pin::pin!(future);
    let mut context = Context::from_waker(Waker::noop());
    for _ in 0..2 {
        if let Poll::Ready(value) = future.as_mut().poll(&mut context) {
            return value;
        }
    }
    panic!("fixture did not complete after its explicit yield");
}

#[unsafe(no_mangle)]
pub extern "C" fn route(event: u32) -> u32 {
    let local = Rc::new(1_u32);
    let handler: dptree::Handler<'_, u32> = dptree::entry()
        .branch(
            dptree::filter(|e: Event| e.0 != 0)
                .map(|e: Event| Projected(20 + e.0))
                .filter(|e: Event| e.0 == 1)
                .endpoint(move |value: Projected| {
                    let local = Rc::clone(&local);
                    async move {
                        let mut first = true;
                        poll_fn(|cx| {
                            if std::mem::take(&mut first) {
                                cx.waker().wake_by_ref();
                                Poll::Pending
                            } else {
                                Poll::Ready(())
                            }
                        })
                        .await;
                        value.0 + *local
                    }
                }),
        )
        .endpoint(|value: Projected| async move { value.0 });

    let env = dptree::deps![Event(event), Projected(7)];
    let ControlFlow::Break(value) = run(handler.dispatch(env)) else {
        panic!("one endpoint must handle every fixture input");
    };
    value
}
