//! The fixed numbers, addresses and paths the payload works with.
use std::time::Duration;

/// The page and its API, on every address.
pub const PORT: u16 = 8085;
/// HTTP workers: the PS5 browser can leave a response unsent for a minute.
pub const WORKERS: usize = 4;
pub const MAX_BODY: usize = 64 << 10;
/// Before the answer to a wrong token: guessing one takes long.
pub const WRONG_TOKEN_WAIT: Duration = Duration::from_secs(1);
/// What the page's log keeps.
pub const LOG_BYTES: usize = 64 << 10;

/// Taking the port over from a running payload, and reaching the ELF loader: tries and the wait between.
pub const TRIES: u32 = 20;
pub const RETRY_WAIT: Duration = Duration::from_millis(250);

/// The ELF loader that runs ps5-linux-loader.
pub const ELF_LOADER: &str = "127.0.0.1:9021";
/// Any address off the LAN: the route to it gives the PS5's own address. Nothing is sent.
pub const ROUTE_PROBE: &str = "1.1.1.1:53";

/// Stack size of a job's thread and of an image lookup's.
pub const STACK: usize = 8 << 20;
pub const LOOKUP_THREADS: usize = 4;
pub const IMAGE_CACHE: Duration = Duration::from_secs(600);
/// How long a lookup that failed is not tried again.
pub const IMAGE_RETRY: Duration = Duration::from_secs(30);

/// The settings, on the PS5's internal storage.
pub const CONF: &str = "/data/ps5-bootc.conf";
/// The boot files without a USB drive, unless data_dir= names another folder.
pub const DATA_DIR: &str = "/data/ps5-linux/";
/// Where ps5-linux-loader looks for the boot files on USB drives, in its order.
pub const USB_DIRS: [&str; 8] = [
    "/mnt/usb0/",
    "/mnt/usb1/",
    "/mnt/usb2/",
    "/mnt/usb3/",
    "/mnt/usb0/PS5/Linux/",
    "/mnt/usb1/PS5/Linux/",
    "/mnt/usb2/PS5/Linux/",
    "/mnt/usb3/PS5/Linux/",
];
/// USB disks as PS5 OS has them, /dev/da0../dev/da15, and the partitions looked at on each.
pub const USB_DISKS: u32 = 16;
pub const USB_PARTITIONS: u32 = 8;

/// The loader's buffers after its markers, as payload/loader/*.patch declares them.
pub const DATA_DIR_BUF: usize = 192;
pub const CMDLINE_BUF: usize = 512;
pub const CPIO_BUF: usize = 8 << 20;
