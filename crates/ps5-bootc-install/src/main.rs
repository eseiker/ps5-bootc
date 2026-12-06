//! ps5-bootc-install: puts a ps5-bootc install on the PS5's M.2 SSD or, run by
//! stage-1, a USB drive.
mod auto;
mod bootc;
mod config;
mod m2;
mod migrate;
mod net;
mod root;
mod usb;

use ps5_bootc_common::backend::Backend;
use ps5_bootc_common::filesystem::BTRFS;
use ps5_bootc_common::mounts::mount_points;
use ps5_bootc_common::root::{INSTALLER, M2_ROOT};
use ps5_bootc_common::{cmdline, dev_name, replace};
use root::Root;
use std::fs::{self, File, OpenOptions};
use std::io::{Seek, SeekFrom, Write};
use std::os::unix::fs::{FileTypeExt, OpenOptionsExt};
use std::path::Path;
use std::process::{Command, Stdio, exit};
use std::sync::OnceLock;
use std::thread::sleep;
use std::time::{Duration, Instant};

const USAGE: &str = "\
Puts a ps5-bootc install on the PS5's M.2 SSD (stage-1 runs `auto` for USB
drives too). Run it on a PS5 booted from the USB drive.

  ps5-bootc-install init              partition the SSD
  ps5-bootc-install install [IMAGE]   install IMAGE (default: the image
                                      this install follows) and boot from
                                      the SSD

  -y, --yes              do not ask
  --dry-run              install: only look IMAGE up on ghcr.io
  --filesystem ext4|btrfs|xfs
                         install: the root's (default ext4); btrfs and xfs
                         go through bootc install in a runtime from ghcr.io
  --label NAME           install: the root's label (default ps5root-m2)
  --backend ostree|composefs
                         install: bootc's backend (default ostree); composefs
                         goes through bootc install and needs an ESP on the
                         root's disk (init makes one on the SSD)

  ps5-bootc-install migrate [IMAGE]   turn the SSD's ext4 root on ostree into
                                      btrfs on composefs, keeping /var and the
                                      changes to /etc (IMAGE: default, the one
                                      the old install follows)
  ps5-bootc-install migrate --rollback
                                      back to the old install, on btrfs
  ps5-bootc-install migrate --finish  delete the old install and ext4's copy

  ps5-bootc-install udev NAME         udev's partition properties of a
                                      disk with the PS5's GPT (udev rule)
  ps5-bootc-install boot-files DIR KERNEL STAGE1
                                      what the loader starts, into DIR";

const BLKRRPART: libc::Ioctl = 0x125f;

type Res<T = ()> = Result<T, String>;

static LOG_FILE: OnceLock<File> = OnceLock::new();

fn out(line: &str) {
    println!("{line}");
    if let Some(mut f) = LOG_FILE.get() {
        let _ = writeln!(f, "{line}");
    }
}

fn log(msg: &str) {
    out(&format!("ps5-bootc-install: {msg}"));
}

fn main() {
    ps5_bootc_registry::set_hooks(ps5_bootc_registry::Hooks { log, progress: |_, _, _| {}, tick: || {} });
    let (mut yes, mut dry, mut fs, mut label, mut backend, mut args) =
        (false, false, String::new(), M2_ROOT.to_string(), String::new(), Vec::new());
    let mut argv = std::env::args().skip(1);
    while let Some(a) = argv.next() {
        match a.as_str() {
            "-y" | "--yes" => yes = true,
            "--dry-run" => dry = true,
            "--filesystem" => fs = argv.next().unwrap_or_default(),
            _ if a.starts_with("--filesystem=") => fs = a["--filesystem=".len()..].to_string(),
            "--label" => label = argv.next().unwrap_or_default(),
            _ if a.starts_with("--label=") => label = a["--label=".len()..].to_string(),
            "--backend" => backend = argv.next().unwrap_or_default(),
            _ if a.starts_with("--backend=") => backend = a["--backend=".len()..].to_string(),
            "-h" | "--help" => {
                println!("{USAGE}");
                exit(0);
            }
            _ => args.push(a),
        }
    }
    let r = match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["udev", name] => {
            for (k, v) in ps5_bootc_common::udev::props(name) {
                println!("{k}={v}");
            }
            Ok(())
        }
        ["boot-files", dir, kernel, stage1] => boot_files(Path::new(dir), Path::new(kernel), Path::new(stage1)),
        _ if unsafe { libc::geteuid() } != 0 => Err("run as root".into()),
        ["init"] => m2::init(yes),
        ["install", ref image @ ..] if image.len() < 2 => Root::parse(&fs, &label, &backend, None)
            .and_then(|r| m2::install(image.first().copied(), yes, dry, &r, &config::config().fat)),
        ["migrate", "--rollback"] => migrate::rollback(yes),
        ["migrate", "--finish"] => migrate::finish(yes),
        ["migrate", ref image @ ..] if image.len() < 2 && !image.iter().any(|i| i.starts_with('-')) => {
            Root::new(&BTRFS, &label, Backend::Composefs, None)
                .and_then(|r| migrate::start(image.first().copied(), yes, &r))
        }
        ["auto", root] => auto::run(root),
        ["serve-log"] => auto::serve_log(),
        [event @ ("deconfig" | "bound" | "renew" | "leasefail" | "nak")] => Ok(net::dhcp_event(event)),
        _ => {
            eprintln!("{USAGE}");
            exit(2);
        }
    };
    if let Err(e) = r {
        log(&e);
        exit(1);
    }
}

fn confirm(yes: bool, what: &str) -> Res {
    ask(yes, what, "ERASE")
}

fn ask(yes: bool, what: &str, word: &str) -> Res {
    if yes {
        return Ok(());
    }
    print!("{what} Type {word} to go on: ");
    let _ = std::io::stdout().flush();
    let mut answer = String::new();
    let _ = std::io::stdin().read_line(&mut answer);
    (answer.trim() == word).then_some(()).ok_or_else(|| "nothing written".into())
}

fn sysfs(dev: &str, file: &str) -> Option<String> {
    let name = dev_name(dev)?;
    fs::read_to_string(format!("/sys/class/block/{name}/{file}")).ok().map(|s| s.trim().to_string())
}

struct Dev {
    f: File,
    size: u64,
    block: bool,
}

/// O_EXCL on a block device: busy while anything on it is mounted. Read-only
/// where nothing is written: udev re-reads a disk's partitions when a writer
/// closes it, and only the PS5 kernel finds the M.2 SSD's.
fn open(path: &str, missing: &str, write: bool) -> Res<Dev> {
    let block = fs::metadata(path).map_err(|_| format!("no {path}: {missing}"))?.file_type().is_block_device();
    let mut o = OpenOptions::new();
    o.read(true).write(write);
    if block {
        o.custom_flags(libc::O_EXCL);
    }
    let mut f = o.open(path).map_err(|e| match e.raw_os_error() {
        Some(libc::EBUSY) => format!("{path} is in use: something on it is mounted"),
        _ => format!("{path}: {e}"),
    })?;
    let size = f.seek(SeekFrom::End(0)).map_err(|e| format!("{path}: {e}"))?;
    Ok(Dev { f, size, block })
}

fn mounted(dir: &Path) -> bool {
    mount_points().iter().any(|m| m == dir)
}

fn run(cmd: &str, args: &[&str], ok_up_to: i32) -> Res {
    let o = Command::new(cmd).args(args).output().map_err(|e| format!("{cmd}: {e}"))?;
    String::from_utf8_lossy(&[o.stdout, o.stderr].concat()).lines().for_each(out);
    let s = o.status;
    match s.code() {
        Some(c) if c <= ok_up_to => Ok(()),
        _ => Err(format!("{cmd} {} failed ({s})", args.join(" "))),
    }
}

fn ok(cmd: &str, args: &[&str]) -> bool {
    Command::new(cmd).args(args).stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|s| s.success())
}

/// Polls there until it is true, for up to secs seconds.
fn wait_for(secs: u32, mut there: impl FnMut() -> bool) -> bool {
    const POLL: Duration = Duration::from_millis(100);
    let until = Instant::now() + Duration::from_secs(secs.into());
    loop {
        if there() {
            return true;
        }
        if Instant::now() >= until {
            return false;
        }
        sleep(POLL);
    }
}

fn me() -> std::path::PathBuf {
    std::env::current_exe().unwrap_or_else(|_| Path::new("/").join(INSTALLER))
}

/// The loader's bzImage and initrd.img in dir. With uboot-shim and psboot-stub.efi
/// beside stage-1 they are U-Boot and a UKI of the kernel and stage-1, which
/// U-Boot starts as an EFI application, so the OS gets UEFI; else the kernel and stage-1.
fn boot_files(dir: &Path, kernel: &Path, stage1: &Path) -> Res {
    let new = |name: &str| dir.join(format!("{name}.new"));
    let copy = |src: &Path, name| fs::copy(src, new(name)).map_err(|e| format!("{}: {e}", src.display()));
    let (shim, stub) = (stage1.with_file_name("uboot-shim"), stage1.with_file_name("psboot-stub.efi"));
    if shim.is_file() && stub.is_file() {
        copy(&shim, "bzImage")?;
        let read = |p: &Path| fs::read(p).map_err(|e| format!("{}: {e}", p.display()));
        let (initrd, linux) = (read(stage1)?, read(kernel)?);
        let uki = psboot_core::uki::build(&read(&stub)?, &[(".initrd", &initrd), (".linux", &linux)])
            .map_err(|e| format!("{}: {e}", stub.display()))?;
        fs::write(new("initrd.img"), uki).map_err(|e| format!("initrd.img: {e}"))?;
    } else {
        copy(kernel, "bzImage")?;
        copy(stage1, "initrd.img")?;
    }
    for name in ["bzImage", "initrd.img"] {
        fs::rename(new(name), dir.join(name)).map_err(|e| format!("{name}: {e}"))?;
    }
    Ok(())
}

/// cmdline.txt in the FAT dir boots the root labelled label; returns the line.
fn set_root_arg(dir: &Path, label: &str) -> Res<String> {
    let file = dir.join("cmdline.txt");
    let old = match fs::read_to_string(&file) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        r => r.map_err(|e| format!("{}: {e}", file.display()))?,
    };
    let line = cmdline::set(&old, cmdline::ROOT, &format!("LABEL={label}"));
    replace(&file, format!("{line}\n").as_bytes()).map_err(|e| format!("{}: {e}", file.display()))?;
    Ok(line)
}

/// Not /tmp: a user could have put a link there.
fn with_mounted(dev: &str, f: impl FnOnce(&Path) -> Res) -> Res {
    with_mounted_as(dev, &[], f)
}

/// [`with_mounted`] with mount's options, such as `-o ro`.
fn with_mounted_as(dev: &str, opts: &[&str], f: impl FnOnce(&Path) -> Res) -> Res {
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let m = Path::new("/run").join(format!("ps5-bootc-install.{}.{n}", std::process::id()));
    fs::create_dir_all("/run").and_then(|_| fs::create_dir(&m)).map_err(|e| format!("{}: {e}", m.display()))?;
    let dir = m.to_string_lossy().into_owned();
    let r = run("mount", &[opts, &[dev, &dir]].concat(), 0).and_then(|_| {
        let r = f(&m);
        r.and(run("umount", &[&dir], 0))
    });
    let _ = fs::remove_dir(&m);
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn root_arg() {
        let d = std::env::temp_dir().join(format!("ps5-bootc-root-arg-{}", std::process::id()));
        fs::create_dir_all(&d).unwrap();
        assert_eq!(set_root_arg(&d, "a").unwrap(), "psboot.root=LABEL=a");
        // As it was spelled before psboot.root=.
        fs::write(d.join("cmdline.txt"), "quiet ps5boot.root=LABEL=a ps5boot.menu=0\r\n").unwrap();
        assert_eq!(set_root_arg(&d, "b").unwrap(), "quiet ps5boot.menu=0 psboot.root=LABEL=b");
        assert_eq!(fs::read_to_string(d.join("cmdline.txt")).unwrap(), "quiet ps5boot.menu=0 psboot.root=LABEL=b\n");
        fs::remove_dir_all(&d).unwrap();
    }
}
