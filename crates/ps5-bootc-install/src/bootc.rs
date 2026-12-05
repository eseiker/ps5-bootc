//! Roots other than ext4 on ostree: mkfs and `bootc install to-filesystem`,
//! run in a small Fedora runtime (stage1/installer/runtime) unpacked into RAM.
use crate::root::Root;
use crate::{Res, env, log, out, run};
use ps5_bootc_registry::{Image, find_layer};
use std::ffi::CString;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read};
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

const DIR: &str = "/run/ps5-install-runtime";
const FS_IOC_SETFSLABEL: libc::Ioctl = 0x4100_9432;

pub fn filesystem(name: &str) -> Res<&'static str> {
    ["ext4", "btrfs", "xfs"]
        .into_iter()
        .find(|f| *f == name)
        .ok_or_else(|| format!("filesystem {name}: ext4, btrfs or xfs"))
}

/// What fs holds and stage-1's LABEL= can name.
pub fn check_label(fs: &str, label: &str) -> Res {
    let max = match fs {
        "xfs" => 12,
        "ext4" => 16,
        _ => 255,
    };
    let ok = label.bytes().all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c));
    match (label.len(), ok) {
        (1.., true) if label.len() <= max => Ok(()),
        _ => Err(format!("label {label}: 1 to {max} letters, digits, -, _ or . on {fs}")),
    }
}

fn mounts_under(dir: &Path) -> Vec<PathBuf> {
    let m = fs::read_to_string("/proc/mounts").unwrap_or_default();
    m.lines().filter_map(|l| l.split(' ').nth(1)).map(PathBuf::from).filter(|p| p.starts_with(dir)).collect()
}

/// Unmounts what is mounted under dir, deepest first: umount -R, which busybox has not.
pub fn unmount(dir: &Path) -> Res {
    let mut m = mounts_under(dir);
    m.sort_by_key(|p| std::cmp::Reverse(p.as_os_str().len()));
    for p in &m {
        let _ = Command::new("umount").arg(p).status();
    }
    match mounts_under(dir).first() {
        Some(p) => Err(format!("{} is still mounted", p.display())),
        None => Ok(()),
    }
}

/// Unmounts what is under dir; removes dir only when nothing is left.
fn clean(dir: &Path) -> Res {
    unmount(dir)?;
    match fs::remove_dir_all(dir) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(format!("{}: {e}", dir.display())),
        _ => Ok(()),
    }
}

fn unpack(r: impl Read, dir: &Path) -> io::Result<()> {
    let mut a = tar::Archive::new(r);
    a.set_preserve_permissions(true);
    a.set_preserve_ownerships(true);
    a.unpack(dir)
}

fn fetch(runtime: &str, dir: &Path) -> Res {
    log(&format!("getting the installer runtime {runtime}"));
    let blob = find_layer(runtime)?;
    let mut img = Image::new(&blob);
    img.src.show = None;
    unpack(&mut img, dir).map_err(|e| format!("{runtime}: {e}"))?;
    io::copy(&mut img, &mut io::sink()).map_err(|e| format!("{runtime}: {e}"))?;
    img.src.verify().map_err(|e| format!("{runtime}: {e}"))
}

/// cmd in the runtime, its output in the log as it comes.
pub fn inside(root: &Path, cmd: &str, args: &[&str]) -> Res {
    match inside_code(root, cmd, args)? {
        0 => Ok(()),
        c => Err(format!("{cmd} {} failed (exit status: {c})", args.join(" "))),
    }
}

/// [`inside`], its exit status.
pub fn inside_code(root: &Path, cmd: &str, args: &[&str]) -> Res<i32> {
    let dir = CString::new(root.as_os_str().as_bytes()).map_err(|e| e.to_string())?;
    let mut c = Command::new(cmd);
    c.args(args)
        .env_clear()
        .env("PATH", "/usr/sbin:/usr/bin")
        .env("HOME", "/root")
        .env("TERM", "dumb")
        .env("LANG", "C.UTF-8")
        // bootctl checks the ESP's partition type with libblkid, which cannot read the M.2 SSD's table.
        .env("SYSTEMD_RELAX_ESP_CHECKS", "1")
        // An SELinux host where bootc still cannot enter install_t: permissive while it installs.
        .env("BOOTC_SETENFORCE0_FALLBACK", "1");
    c.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    unsafe {
        c.pre_exec(move || {
            if libc::chroot(dir.as_ptr()) != 0 || libc::chdir(c"/".as_ptr()) != 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        })
    };
    let mut child = c.spawn().map_err(|e| format!("{cmd}: {e}"))?;
    let err = child.stderr.take().unwrap();
    let t = std::thread::spawn(move || BufReader::new(err).lines().map_while(Result::ok).for_each(|l| out(&l)));
    BufReader::new(child.stdout.take().unwrap()).lines().map_while(Result::ok).for_each(|l| out(&l));
    let _ = t.join();
    let s = child.wait().map_err(|e| format!("{cmd}: {e}"))?;
    s.code().ok_or_else(|| format!("{cmd} {} failed ({s})", args.join(" ")))
}

/// Bytes the network interfaces have received.
fn received() -> u64 {
    let nets = fs::read_dir("/sys/class/net").into_iter().flatten().flatten().filter(|e| e.file_name() != "lo");
    nets.filter_map(|e| fs::read_to_string(e.path().join("statistics/rx_bytes")).ok()?.trim().parse::<u64>().ok()).sum()
}

/// Bytes written to part: its stat's seventh field, in sectors.
fn written(part: &str) -> u64 {
    let name = fs::canonicalize(part).ok().and_then(|p| Some(p.file_name()?.to_string_lossy().into_owned()));
    let stat = name.and_then(|n| fs::read_to_string(format!("/sys/class/block/{n}/stat")).ok());
    stat.and_then(|s| s.split_whitespace().nth(6)?.parse::<u64>().ok()).map_or(0, |s| s * 512)
}

/// bootc says nothing while it pulls off a terminal: what came in and went
/// onto part, every 20 s while f runs, with the rates since the last time.
/// Nothing says how much bootc will write: the registry has the compressed size only.
fn watch<T>(image: &str, part: &str, f: impl FnOnce() -> T) -> T {
    let total = ps5_bootc_registry::size(image).ok().filter(|&t| t > 0);
    let (tx, rx) = mpsc::channel::<()>();
    let part = part.to_string();
    let t = thread::spawn(move || {
        let (r0, w0) = (received(), written(&part));
        let (mut last, mut at) = ((0, 0), Instant::now());
        while rx.recv_timeout(Duration::from_secs(20)) == Err(RecvTimeoutError::Timeout) {
            let (r, w) = (received().saturating_sub(r0), written(&part).saturating_sub(w0));
            let s = at.elapsed().as_secs_f64() * (1 << 20) as f64;
            let rate = |now: u64, then: u64| now.saturating_sub(then) as f64 / s;
            let of = total.map_or(String::new(), |t| format!(" of {} MiB ({}%)", t >> 20, (r * 100 / t).min(100)));
            log(&format!(
                "download: {} MiB{of}, {:.1} MiB/s; write: {} MiB to {part}, {:.1} MiB/s",
                r >> 20,
                rate(r, last.0),
                w >> 20,
                rate(w, last.1)
            ));
            (last, at) = ((r, w), Instant::now());
        }
    });
    let r = f();
    drop(tx);
    let _ = t.join();
    r
}

fn set_label(dir: &Path, label: &str) -> Res {
    let f = File::open(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut buf = [0u8; 256];
    buf[..label.len()].copy_from_slice(label.as_bytes());
    if unsafe { libc::ioctl(f.as_raw_fd(), FS_IOC_SETFSLABEL, buf.as_ptr()) } != 0 {
        return Err(format!("label {label}: {}", io::Error::last_os_error()));
    }
    Ok(())
}

/// Runs f with the runtime unpacked at DIR, ready to chroot into; removes it after.
pub fn with_runtime(runtime: &str, f: impl FnOnce(&Path) -> Res) -> Res {
    let root = Path::new(DIR);
    clean(root)?;
    fs::create_dir_all(root).map_err(|e| format!("{DIR}: {e}"))?;
    let r = (|| {
        fetch(runtime, root)?;
        // bootc's podman wants cgroup v2 and /dev/shm.
        for (at, how) in [
            ("dev", ["-o", "bind", "/dev"]),
            ("dev/shm", ["-t", "tmpfs", "tmpfs"]),
            ("proc", ["-t", "proc", "proc"]),
            ("sys", ["-t", "sysfs", "sysfs"]),
            ("sys/fs/cgroup", ["-t", "cgroup2", "cgroup2"]),
            // Without nosuid, which /run has: SELinux lets bootc's copy of itself there enter install_t.
            ("tmp", ["-t", "tmpfs", "tmpfs"]),
        ] {
            let at = root.join(at);
            fs::create_dir_all(&at).map_err(|e| format!("{}: {e}", at.display()))?;
            run("mount", &[&how[..], &[&*at.to_string_lossy()]].concat(), 0)?;
        }
        // bootc binds these from PID 1's root unless they are already the same
        // file system there: stage-1, whose root holds the runtime too, has none.
        for d in ["/var/lib/containers", "/var/tmp", "/run/udev"] {
            fs::create_dir_all(d).map_err(|e| format!("{d}: {e}"))?;
        }
        let resolv = root.join("etc/resolv.conf");
        let _ = fs::remove_file(&resolv);
        let _ = fs::copy("/etc/resolv.conf", &resolv);
        f(root)
    })();
    let c = clean(root);
    r.and(c)
}

/// root's file system on part with image on it, labelled once installed;
/// then runs with it mounted, or for composefs its deployment. esp: a FAT
/// to make first, where the composefs backend puts kernels and entries.
pub fn install(image: &str, part: &str, esp: Option<&str>, r: &Root, then: impl FnOnce(&Path) -> Res) -> Res {
    with_runtime(&r.runtime, |root| {
        if let Some(esp) = esp {
            mkfs_esp(root, esp)?;
        }
        log(&format!("making a {} file system on {part}", r.fs));
        // composefs wants fs-verity, which ext4 has only when asked.
        let mkfs: &[&str] = match r.fs {
            "ext4" => &["-F", "-O", "verity"],
            _ => &["-f"],
        };
        inside(root, &format!("mkfs.{}", r.fs), &[mkfs, &[part]].concat())?;
        // The new file systems' change events, before bootc looks at them.
        crate::ok("udevadm", &["settle", "--timeout=10"]);
        mount_target(root, part, r.fs)?;
        deploy(root, image, part, r, then)
    })
}

pub fn mkfs_esp(root: &Path, esp: &str) -> Res {
    log(&format!("making a FAT file system on {esp}, the ESP"));
    inside(root, "mkfs.vfat", &["-F", "32", esp])
}

/// part mounted at the runtime's /target.
pub fn mount_target(root: &Path, part: &str, fs: &str) -> Res<PathBuf> {
    let target = root.join("target");
    fs::create_dir_all(&target).map_err(|e| format!("{}: {e}", target.display()))?;
    let opts = if fs == "btrfs" { "compress=zstd:1" } else { "defaults" };
    run("mount", &["-t", fs, "-o", opts, part, &target.to_string_lossy()], 0)?;
    Ok(target)
}

/// bootc install to-filesystem of image onto part, mounted at the runtime's
/// /target; labels it, then runs then as [`install`] says.
pub fn deploy(root: &Path, image: &str, part: &str, r: &Root, then: impl FnOnce(&Path) -> Res) -> Res {
    let (fs, label) = (r.fs, r.label.as_str());
    let target = root.join("target");
    let t = target.to_string_lossy().into_owned();
    // What udev would know of the M.2 SSD's partitions, file systems made: bootc finds the ESP with lsblk.
    let name = fs::canonicalize(part).ok().and_then(|p| Some(p.file_name()?.to_string_lossy().into_owned()));
    if let Some(name) = name {
        ps5_bootc_common::udev::write_db(root, &name).map_err(|e| format!("udev database: {e}"))?;
    }
    log(&format!("bootc install to-filesystem from {image}; the download goes straight onto {part}"));
    let (source, target_ref) = (format!("--source-imgref=registry:{image}"), format!("--target-imgref={image}"));
    let spec = format!("--root-mount-spec=LABEL={label}");
    let mut args = vec!["install", "to-filesystem", &source, &target_ref, &spec, "--skip-fetch-check"];
    // composefs: entries and kernels go to the ESP on part's disk, with
    // systemd-boot that psboot stands in for; ostree: entries in /boot.
    args.extend(match r.composefs {
        true => &["--composefs-backend", "--bootloader=systemd", "--generic-image"][..],
        false => &["--bootloader=none"][..],
    });
    if fs == "btrfs" {
        args.extend(["--karg", "rootflags=compress=zstd:1"]);
    }
    let extra = env("PS5_BOOTC_INSTALL_BOOTC_ARGS").unwrap_or_default();
    args.extend(extra.split_whitespace());
    args.push("/target");
    watch(image, part, || inside(root, "bootc", &args))?;

    // bootc leaves it read-only.
    run("mount", &["-o", "remount,rw", &t], 0)?;
    set_label(&target, label)?;
    if r.composefs {
        let d = root.join("deployment");
        fs::create_dir_all(&d).map_err(|e| format!("{}: {e}", d.display()))?;
        inside(root, "bootc", &["install", "mount", "--sysroot=/target", "--latest", "--read-only", "/deployment"])?;
        let done = then(&d);
        unmount(&d)?;
        done?;
    } else {
        // boot-efi.mount's mount point, as make-disk.sh.
        fs::create_dir_all(target.join("boot/efi")).map_err(|e| format!("boot/efi: {e}"))?;
        then(&target)?;
    }
    unsafe { libc::sync() };
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::check_label;

    #[test]
    fn labels() {
        assert!(check_label("ext4", "ps5root-m2").is_ok());
        assert!(check_label("xfs", "ps5root-m2").is_ok());
        assert!(check_label("xfs", "ps5root-games").is_err());
        assert!(check_label("btrfs", "ps5root-games").is_ok());
        assert!(check_label("ext4", "").is_err());
        assert!(check_label("ext4", "a b").is_err());
    }
}
