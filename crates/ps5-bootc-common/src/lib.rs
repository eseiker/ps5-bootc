//! What the installer and the payload agree on, over psboot-ps5's PS5 facts.
pub use ps5_platform::*;
pub mod backend;
pub mod filesystem;
pub mod mounts;
pub mod origin;

/// Next to the boot files, optional: the kernel arguments' first line, and VRAM in hex.
pub const CMDLINE_TXT: &str = "cmdline.txt";
pub const VRAM_TXT: &str = "vram.txt";
/// The kernel and initrd as upstream's loader has them, read when [`SHIM`] is missing.
pub const BZIMAGE: &str = "bzImage";
pub const INITRD: &str = "initrd.img";
/// The installer U-Boot gives the UKI's kernel after its own initrd (an 8.3 name for the payload's FAT reader).
pub const INSTALL_IMG: &str = "install.img";

/// Kernel arguments without a cmdline.txt next to the boot files.
pub const DEFAULT_CMDLINE: &str = "console=tty0 idle=halt preempt=full";
/// VRAM without a vram.txt there.
pub const DEFAULT_VRAM: u64 = 512 << 20;
