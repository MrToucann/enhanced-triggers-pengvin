//! Leaving the title: the host calls `shutdown`; the worker threads end, the hooks come
//! out and the triggers and lights are let go.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::*};
use std::time::{Duration, Instant};

static GONE: AtomicBool = AtomicBool::new(false);
/// How many threads are inside a hook now.
static INSIDE: AtomicUsize = AtomicUsize::new(0);

pub(crate) fn gone() -> bool {
    GONE.load(Acquire)
}

pub(crate) struct Inside(());

impl Inside {
    #[inline]
    pub(crate) fn enter() -> Self {
        INSIDE.fetch_add(1, AcqRel);
        Self(())
    }
}

impl Drop for Inside {
    #[inline]
    fn drop(&mut self) {
        INSIDE.fetch_sub(1, AcqRel);
    }
}

pub(crate) fn run() {
    if GONE.swap(true, AcqRel) {
        return;
    }
    crate::menu::leave();
    crate::out::leave();
    crate::haptics::leave();
    crate::update::leave();
    // SAFETY: the hooks pass everything on from now; nothing else patches.
    if !unsafe { crate::loader::undo() } {
        tracing::warn!("shutdown: a place was changed again after this mod hooked it; it is left");
    }
    crate::out::join();
    crate::pad::join();
    crate::haptics::join();
    if !crate::update::join(Duration::from_secs(5)) {
        tracing::warn!("shutdown: the update check still runs");
    }
    // A thread may still be on its way out of a hook.
    let start = Instant::now();
    while INSIDE.load(Acquire) != 0 && start.elapsed() < Duration::from_secs(2) {
        std::thread::sleep(Duration::from_millis(2));
    }
}
