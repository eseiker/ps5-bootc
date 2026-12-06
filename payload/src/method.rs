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
}

impl InstallMethod for Reinstall {
    const JOB: Job = Job::Reinstall;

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

/// Start Linux, with the page's choice for this start: a root and an entry.
#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct Linux {
    root: String,
    entry: String,
}

impl Linux {
    /// psboot.root= and psboot.entry= for this start.
    fn args(&self) -> Result<String, String> {
        let ok = |v: &str| v.len() <= 200 && v.bytes().all(|c| c.is_ascii_alphanumeric() || b"=-_.:/+~@".contains(&c));
        let mut out = vec![];
        for (k, arg, v) in [("root", cmdline::ROOT, &self.root), ("entry", "psboot.entry", &self.entry)] {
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
