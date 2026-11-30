//! ps5-<variant>-disk images on ghcr.io, for the ps5-bootc payload and
//! ps5-m2-install.
pub mod registry;

use std::sync::OnceLock;
use std::sync::atomic::AtomicBool;

/// Set to stop a download.
pub static CANCEL: AtomicBool = AtomicBool::new(false);

pub struct Hooks {
    pub log: fn(&str),
    /// Bytes done, of total (0: unknown), MiB/s.
    pub progress: fn(u64, u64, f64),
    /// Every 30 s of a download.
    pub tick: fn(),
}

static HOOKS: OnceLock<Hooks> = OnceLock::new();

pub fn set_hooks(h: Hooks) {
    let _ = HOOKS.set(h);
}

pub(crate) fn log(msg: &str) {
    match HOOKS.get() {
        Some(h) => (h.log)(msg),
        None => println!("{msg}"),
    }
}

pub(crate) fn progress(done: u64, total: u64, mib_s: f64) {
    if let Some(h) = HOOKS.get() {
        (h.progress)(done, total, mib_s)
    }
}

pub(crate) fn tick() {
    if let Some(h) = HOOKS.get() {
        (h.tick)()
    }
}
