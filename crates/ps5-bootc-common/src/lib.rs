//! What the installer and the payload agree on, over psboot-ps5's PS5 facts.
pub use ps5_platform::*;
pub mod backend;
pub mod filesystem;
pub mod mounts;
pub mod origin;

/// Kernel arguments without a cmdline.txt next to the boot files.
pub const DEFAULT_CMDLINE: &str = "console=ttyTitania0 console=tty0 idle=halt preempt=full";
/// VRAM without a vram.txt there.
pub const DEFAULT_VRAM: u64 = 512 << 20;
