use std::cell::Cell;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::task::{Context, Poll};

use crate::clients::{Client, IMPORTING, Listed};
use crate::{NEVER, SYNTAX_ERROR, replicas, tracking};

const NOT_ON: &str = "-ERR Server is not in import mode\r\n";

static IS_ON: AtomicBool = AtomicBool::new(false);

thread_local! {
    static IS_SOURCE: Cell<bool> = const { Cell::new(false) };
}

pub struct Served<F> {
    client: Arc<Listed>,
    served: F,
}

impl<F: Future> Future for Served<F> {
    type Output = F::Output;

    fn poll(self: Pin<&mut Self>, context: &mut Context) -> Poll<F::Output> {
        IS_SOURCE.set(self.client.has(IMPORTING));
        self.client.keep_waker(context.waker());
        let id = self.client.id();
        let served = unsafe { self.map_unchecked_mut(|whole| &mut whole.served) };
        let polled = tracking::serve(id, || served.poll(context));
        IS_SOURCE.set(false);
        polled
    }
}

pub fn serve<F: Future>(client: Arc<Listed>, served: F) -> Served<F> {
    Served { client, served }
}

pub fn is_on() -> bool {
    IS_ON.load(Relaxed)
}

pub fn switch(is_on: bool) {
    IS_ON.store(is_on, Relaxed);
}

pub fn sees_ended() -> bool {
    IS_SOURCE.get() && is_on()
}

/// The time up to which ended things are removed, if they are.
pub fn removal_time(now: i64) -> i64 {
    let leaves = is_on() || replicas::is_applying();
    if leaves { NEVER } else { now }
}

pub fn set_source(client: &Client, is_source: bool) {
    client.listed.set(IMPORTING, is_source);
    IS_SOURCE.set(is_source);
}

pub fn change_source(client: &Client, word: &[u8]) -> Result<(), Vec<u8>> {
    let is_end = word.eq_ignore_ascii_case(b"OFF");
    (is_end || is_on()).then_some(()).ok_or(NOT_ON)?;
    let is_start = word.eq_ignore_ascii_case(b"ON");
    (is_end || is_start).then_some(()).ok_or(SYNTAX_ERROR)?;
    set_source(client, is_start);
    Ok(())
}
