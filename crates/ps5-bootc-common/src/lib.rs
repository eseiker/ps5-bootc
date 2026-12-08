//! What the installer and the payload agree on, over psboot-ps5's PS5 facts.
pub use ps5_platform::*;
pub mod backend;
pub mod filesystem;
pub mod mounts;
pub mod origin;

/// Stage-1's options the payload sets for one start; `cmdline::ROOT` names the root.
pub mod arg {
    /// Seconds the menu waits for a pick.
    pub const MENU: &str = "psboot.menu";
    /// The entry to boot.
    pub const ENTRY: &str = "psboot.entry";
    /// `=1`: the deployment before the default one.
    pub const ROLLBACK: &str = "psboot.ps5.rollback";
    /// `usb` or `data`: where the boot files came from (stage-1 chains to a newer UKI only after `data`).
    pub const FROM: &str = "psboot.ps5.from";
}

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
