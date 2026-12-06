//! Overrides from the environment, read once. The tests use them to point the installer at files.
use ps5_bootc_common::conf;
use ps5_bootc_common::root::{EFI_MOUNT, STAGE1};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// Where the boot files go after an M.2 SSD install.
#[derive(Clone)]
pub enum Fat {
    /// The FAT partition, which has to be mounted here.
    Mounted(PathBuf),
    /// A directory standing in for it.
    Dir(PathBuf),
    /// No FAT partition: stage-1's installer, booted from /data.
    None,
}

pub struct Config {
    /// PS5_BOOTC_INSTALL_CONF: the settings `auto` follows.
    pub settings: PathBuf,
    /// PS5_BOOTC_INSTALL_SYS: where the block devices are listed.
    pub sys_block: PathBuf,
    /// PS5_BOOTC_INSTALL_NET: an interface that is up already; `auto` skips Wi-Fi and DHCP.
    pub net: Option<String>,
    /// PS5_BOOTC_INSTALL_DISK: the M.2 SSD.
    pub disk: Option<String>,
    /// PS5_BOOTC_INSTALL_PART: the partition `install` writes, instead of the M.2 SSD's.
    pub part: Option<String>,
    /// PS5_BOOTC_INSTALL_EFI: a directory, or `none`.
    pub fat: Fat,
    /// PS5_BOOTC_INSTALL_MODULES: the running kernel's modules directory.
    pub modules: Option<PathBuf>,
    /// PS5_BOOTC_INSTALL_STAGE1: the stage-1 image `install` copies to the FAT partition.
    pub stage1: PathBuf,
    /// PS5_BOOTC_INSTALL_RUNTIME: the image bootc runs in.
    pub runtime: Option<String>,
    /// PS5_BOOTC_INSTALL_BOOTC_ARGS: more arguments for `bootc install`.
    pub bootc_args: Vec<String>,
    /// PS5_BOOTC_INSTALL_ESP=0: `init` without the ESP, as older versions did (the migration test).
    pub init_esp: bool,
}

fn var(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

impl Config {
    pub fn from_env() -> Config {
        let v = |name: &str| var(&format!("PS5_BOOTC_INSTALL_{name}"));
        Config {
            settings: v("CONF").map_or_else(|| PathBuf::from("/").join(conf::INSTALL), PathBuf::from),
            sys_block: v("SYS").unwrap_or_else(|| "/sys/class/block".into()).into(),
            net: v("NET"),
            disk: v("DISK"),
            part: v("PART"),
            fat: match v("EFI") {
                None => Fat::Mounted(Path::new("/").join(EFI_MOUNT)),
                Some(n) if n == "none" => Fat::None,
                Some(d) => Fat::Dir(d.into()),
            },
            modules: v("MODULES").map(PathBuf::from),
            stage1: v("STAGE1").map_or_else(|| Path::new("/").join(STAGE1), PathBuf::from),
            runtime: v("RUNTIME"),
            bootc_args: v("BOOTC_ARGS").map(|a| a.split_whitespace().map(String::from).collect()).unwrap_or_default(),
            init_esp: v("ESP").is_none_or(|e| e != "0"),
        }
    }
}

static CONFIG: OnceLock<Config> = OnceLock::new();

/// Before the first [`config`].
pub fn set(c: Config) {
    let _ = CONFIG.set(c);
}

pub fn config() -> &'static Config {
    CONFIG.get_or_init(Config::from_env)
}
