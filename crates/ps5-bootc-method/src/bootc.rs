//! `install`, as ps5-install asks its runtime's method: the file systems, then `bootc install to-filesystem`.
use ps5_install::runtime::{TARGET, TREE};
use ps5_install::{Res, log, ok, run};
use ps5_platform::backend::Backend;
use ps5_platform::dev_name;
use ps5_platform::filesystem::Filesystem;
use ps5_platform::root::EFI_MOUNT;
use std::fs;
use std::path::Path;
use std::process::Command;

pub struct Install<'a> {
    pub image: &'a str,
    pub part: &'a str,
    pub esp: Option<&'a str>,
    pub fs: &'static Filesystem,
    pub backend: Backend,
    pub label: &'a str,
    /// More for bootc install.
    pub args: &'a [String],
}

pub fn mkfs_esp(esp: &str) -> Res {
    log(&format!("making a FAT file system on {esp}, the ESP"));
    run("mkfs.vfat", &["-F", "32", esp], 0)
}

/// part mounted at [`TARGET`].
pub fn mount_target(part: &str, fs: &Filesystem) -> Res {
    fs::create_dir_all(TARGET).map_err(|e| format!("{TARGET}: {e}"))?;
    run("mount", &["-t", fs.name, "-o", fs.mount_options, part, TARGET], 0)
}

pub fn install(i: &Install) -> Res {
    if let Some(esp) = i.esp {
        mkfs_esp(esp)?;
    }
    log(&format!("making a {} file system on {}", i.fs.name, i.part));
    run(&format!("mkfs.{}", i.fs.name), &[i.fs.mkfs, &[i.part]].concat(), 0)?;
    // The new file systems' change events, before bootc looks at them.
    ok("udevadm", &["settle", "--timeout=10"]);
    mount_target(i.part, i.fs)?;
    deploy(i)?;
    // bootc leaves it read-only; ps5-install labels it.
    run("mount", &["-o", "remount,rw", TARGET], 0)?;
    let tree = match i.backend {
        Backend::Composefs => {
            let d = "/deployment";
            fs::create_dir_all(d).map_err(|e| format!("{d}: {e}"))?;
            run("bootc", &["install", "mount", &format!("--sysroot={TARGET}"), "--latest", "--read-only", d], 0)?;
            d.to_string()
        }
        Backend::Ostree => {
            // boot-efi.mount's mount point, as in the disk images.
            let efi = Path::new(TARGET).join(EFI_MOUNT);
            fs::create_dir_all(&efi).map_err(|e| format!("{}: {e}", efi.display()))?;
            TARGET.to_string()
        }
    };
    let dir = Path::new(TREE).parent().unwrap();
    fs::create_dir_all(dir).and_then(|_| fs::write(TREE, tree)).map_err(|e| format!("{TREE}: {e}"))
}

/// `bootc install to-filesystem` onto [`TARGET`], mounted.
pub fn deploy(i: &Install) -> Res {
    // bootc finds the ESP with lsblk, which reads udev's database; udev cannot read the M.2 SSD's GPT.
    if let Some(name) = dev_name(i.part) {
        ps5_platform::udev::write_db(Path::new("/"), &name).map_err(|e| format!("udev database: {e}"))?;
    }
    log(&format!("bootc install to-filesystem from {}; the download goes straight onto {}", i.image, i.part));
    let (source, target_ref) =
        (format!("--source-imgref=registry:{}", i.image), format!("--target-imgref={}", i.image));
    let spec = format!("--root-mount-spec=LABEL={}", i.label);
    let mut args = vec!["install", "to-filesystem", &source, &target_ref, &spec, "--skip-fetch-check"];
    args.extend(backend_args(i.backend));
    args.extend(i.fs.kargs.iter().flat_map(|k| ["--karg", k]));
    args.extend(i.args.iter().map(String::as_str));
    args.push(TARGET);
    // An SELinux host where bootc still cannot enter install_t: permissive while it installs.
    live_env("bootc", &args, &[("BOOTC_SETENFORCE0_FALLBACK", "1")])
}

/// Runs cmd with its output going straight to ours, which ps5-install logs as it comes.
pub fn live(cmd: &str, args: &[&str]) -> Res {
    live_env(cmd, args, &[])
}

fn live_env(cmd: &str, args: &[&str], env: &[(&str, &str)]) -> Res {
    match Command::new(cmd).args(args).envs(env.iter().copied()).status() {
        Ok(s) if s.success() => Ok(()),
        Ok(s) => Err(format!("{cmd} {} failed ({s})", args.join(" "))),
        Err(e) => Err(format!("{cmd}: {e}")),
    }
}

/// composefs: kernels and entries go to the ESP on the root's disk, for systemd-boot, which psboot stands
/// in for. ostree: entries in the root's /boot.
fn backend_args(backend: Backend) -> &'static [&'static str] {
    match backend {
        Backend::Composefs => &["--composefs-backend", "--bootloader=systemd", "--generic-image"],
        Backend::Ostree => &["--bootloader=none"],
    }
}
