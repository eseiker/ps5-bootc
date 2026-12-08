//! The ways the payload installs or starts Linux: each a request of the page, run as a job.
use crate::{Job, compat, databoot, disk, images, loader};
use ps5_bootc_common::cmdline;
use serde::Deserialize;
use serde::de::DeserializeOwned;

/// A request's arguments, checked before its job starts.
pub trait InstallMethod: DeserializeOwned + Default + Send + 'static {
    const JOB: Job;

    /// Why the request is refused, before anything runs.
    fn check(&self) -> Result<(), String> {
        Ok(())
    }

    fn run(self) -> Result<(), String>;
}

/// The USB drive's root from ghcr.io: the disk image now, or the installer at the next start ([`disk::reinstall`]).
#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct Reinstall {
    image: String,
    filesystem: String,
    backend: String,
    /// The user was told that the Linux on the USB drive is erased.
    erase_ok: bool,
}

impl InstallMethod for Reinstall {
    const JOB: Job = Job::Reinstall;

    fn check(&self) -> Result<(), String> {
        match self.erase_ok {
            true => Ok(()),
            false => Err("this erases the Linux on the USB drive: erase_ok is needed".into()),
        }
    }

    fn run(self) -> Result<(), String> {
        disk::reinstall(&images::normalize(&self.image), &self.filesystem, &self.backend)
    }
}

/// Boot files in /data: the M.2 SSD's installer, or the kernel and stage-1 that keep the Linux on it.
#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct DataBoot {
    install: bool,
    /// The user was told that the installer erases the M.2 SSD, games and apps too.
    erase_ok: bool,
}

impl InstallMethod for DataBoot {
    const JOB: Job = Job::DataBoot;

    fn check(&self) -> Result<(), String> {
        match self.install && !self.erase_ok {
            true => Err("the installer erases the M.2 SSD: erase_ok is needed".into()),
            false => Ok(()),
        }
    }

    fn run(self) -> Result<(), String> {
        databoot::run(if self.install { databoot::M2::Install } else { databoot::M2::Keep })
    }
}

/// New boot files from ps5-boot wherever there are some: the USB drive and /data.
#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct BootFiles {
    #[serde(rename = "ref")]
    reference: String,
}

impl InstallMethod for BootFiles {
    const JOB: Job = Job::BootFiles;

    fn run(self) -> Result<(), String> {
        databoot::update(&self.reference)
    }
}

/// Start Linux, with the page's choice for this start: a root and an entry, with `rollback` the deployment
/// stage-1 finds before the default one, or with `menu` stage-1's menu, which has none by itself. `from` picks
/// the boot files, `usb` or `data`; without it the loader's order holds (a USB drive's first).
#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct Linux {
    root: String,
    entry: String,
    rollback: bool,
    menu: bool,
    from: String,
}

/// psboot.menu= for a menu that waits for a pick.
const MENU_WAITS: u64 = u64::MAX;
/// Stage-1 boots the previous deployment of the root it finds.
const ROLLBACK: &str = "psboot.ps5.rollback=1";

impl Linux {
    /// psboot.root= and psboot.entry= for this start; or [`ROLLBACK`], with the menu a stage-1 from before that
    /// option shows instead of booting the default one.
    fn args(&self) -> Result<String, String> {
        let from = match self.from.as_str() {
            "" => String::new(),
            f @ ("usb" | "data") => format!(" psboot.ps5.from={f}"),
            f => return Err(format!("from {f}: usb or data")),
        };
        self.start_args().map(|a| format!("{a}{from}").trim_start().to_string())
    }

    fn start_args(&self) -> Result<String, String> {
        let waits = compat::stage1_args("psboot.menu", &MENU_WAITS.to_string()).join(" ");
        if self.rollback {
            return Ok(format!("{waits} {ROLLBACK}"));
        }
        if self.menu {
            return Ok(waits);
        }
        let (root, entry) = (self.root.as_str(), self.entry.as_str());
        let ok = |v: &str| v.len() <= 200 && v.bytes().all(|c| c.is_ascii_alphanumeric() || b"=-_.:/+~@".contains(&c));
        let mut out = vec![];
        for (k, arg, v) in [("root", cmdline::ROOT, root), ("entry", "psboot.entry", entry)] {
            match v.trim() {
                "" => {}
                v if ok(v) => out.extend(compat::stage1_args(arg, v)),
                v => return Err(format!("{k} {v}: letters, digits or =-_.:/+~@")),
            }
        }
        Ok(out.join(" "))
    }
}

impl InstallMethod for Linux {
    const JOB: Job = Job::Linux;

    fn check(&self) -> Result<(), String> {
        self.args().map(drop)
    }

    fn run(self) -> Result<(), String> {
        loader::start(&self.args()?)
    }
}
