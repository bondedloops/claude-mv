//! SIGINT/SIGTERM are recorded in a flag and acted on at checkpoints, so an
//! interrupted --apply rolls back instead of dying half-way.

use std::sync::atomic::{AtomicI32, Ordering};

static PENDING: AtomicI32 = AtomicI32::new(0);

pub fn install() {
    for sig in [libc::SIGINT, libc::SIGTERM] {
        // SAFETY: the handler only stores into an atomic (async-signal-safe).
        let _ = unsafe {
            signal_hook::low_level::register(sig, move || PENDING.store(sig, Ordering::SeqCst))
        };
    }
}

/// The signal received since start, if any.
pub fn pending() -> Option<i32> {
    match PENDING.load(Ordering::SeqCst) {
        0 => None,
        s => Some(s),
    }
}

pub fn name(sig: i32) -> &'static str {
    match sig {
        libc::SIGINT => "SIGINT",
        libc::SIGTERM => "SIGTERM",
        _ => "signal",
    }
}
