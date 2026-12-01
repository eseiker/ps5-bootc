#[cfg(feature = "registry")]
pub mod registry;
pub mod kmod;
pub mod root;

use std::sync::OnceLock;
use std::sync::atomic::AtomicBool;

pub static CANCEL: AtomicBool = AtomicBool::new(false);

pub struct Hooks {
    pub log: fn(&str),
    /// Bytes done, of total (0: unknown), MiB/s.
    pub progress: fn(u64, u64, f64),
    pub tick: fn(),
}

static HOOKS: OnceLock<Hooks> = OnceLock::new();

pub fn set_hooks(h: Hooks) {
    let _ = HOOKS.set(h);
}

#[cfg_attr(not(feature = "registry"), allow(dead_code))]
pub(crate) fn log(msg: &str) {
    match HOOKS.get() {
        Some(h) => (h.log)(msg),
        None => println!("{msg}"),
    }
}

#[cfg_attr(not(feature = "registry"), allow(dead_code))]
pub(crate) fn progress(done: u64, total: u64, mib_s: f64) {
    if let Some(h) = HOOKS.get() {
        (h.progress)(done, total, mib_s)
    }
}

#[cfg_attr(not(feature = "registry"), allow(dead_code))]
pub(crate) fn tick() {
    if let Some(h) = HOOKS.get() {
        (h.tick)()
    }
}
