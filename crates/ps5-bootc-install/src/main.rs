//! Installs ps5-bootc on the PS5's M.2 SSD, or, run by stage-1, on a USB drive.
mod auto;
mod bootc;
mod config;
mod m2;
mod migrate;
mod net;
mod root;
mod target;
mod usb;

use ps5_bootc_common::backend::Backend;
use ps5_bootc_common::filesystem::BTRFS;
use ps5_bootc_common::mounts::mount_points;
use ps5_bootc_common::root::{INSTALLER, M2_ROOT};
use ps5_bootc_common::{UKI, cmdline, dev_name, initrd_in, replace, write_boot_files};
use ps5_bootc_registry::{disk, find_layer, ghcr};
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
Installs a ps5-bootc image on the PS5's M.2 SSD. Run it on a PS5 started from a USB drive.

Usage:
  ps5-bootc-install init                 partition the SSD, erasing it
  ps5-bootc-install install [IMAGE]      install IMAGE (default: the image this install follows) and boot
                                         from the SSD
  ps5-bootc-install migrate [IMAGE]      turn the SSD's ext4 root on ostree into btrfs on composefs, keeping
                                         /var and the changes to /etc
  ps5-bootc-install migrate --rollback   go back to the old install, on btrfs
  ps5-bootc-install migrate --finish     delete the old install and ext4's copy

Options:
  -y, --yes                     do not ask
  --disk DEV                    the SSD (on a PS5, /dev/nvme0n1)
  --dry-run                     install: only look IMAGE up in its registry
  --filesystem ext4|btrfs|xfs   install: the root's file system (default ext4)
  --label NAME                  install: the root's label (default ps5root-m2)
  --backend ostree|composefs    install: bootc's backend (default ostree); composefs needs the ESP init makes
  -h, --help                    show this";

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

/// sysexits.h's EX_USAGE. Not 2, which `auto` exits with for stage-1 to reboot.
const EXIT_USAGE: i32 = 64;

#[derive(Default)]
struct Args {
    yes: bool,
    dry: bool,
    help: bool,
    rollback: bool,
    finish: bool,
    fs: String,
    label: Option<String>,
    backend: String,
    disk: Option<String>,
    words: Vec<String>,
}

impl Args {
    fn parse(argv: impl IntoIterator<Item = String>) -> Res<Args> {
        let mut a = Args::default();
        let mut argv = argv.into_iter();
        while let Some(arg) = argv.next() {
            let (name, inline) = match arg.split_once('=') {
                Some((n, v)) if n.starts_with("--") => (n, Some(v.to_string())),
                _ => (arg.as_str(), None),
            };
            let mut value = || inline.clone().or_else(|| argv.next()).ok_or_else(|| format!("{name} needs a value"));
            let switch = || inline.is_none().then_some(true).ok_or_else(|| format!("{name} takes no value"));
            match name {
                "-y" | "--yes" => a.yes = switch()?,
                "--dry-run" => a.dry = switch()?,
                "-h" | "--help" => a.help = switch()?,
                "--rollback" => a.rollback = switch()?,
                "--finish" => a.finish = switch()?,
                "--filesystem" => a.fs = value()?,
                "--label" => a.label = Some(value()?),
                "--backend" => a.backend = value()?,
                "--disk" => a.disk = Some(value()?),
                "--" => {
                    a.words.extend(argv);
                    break;
                }
                n if n.starts_with('-') && n.len() > 1 => return Err(format!("unknown option {n}")),
                _ => a.words.push(arg),
            }
        }
        Ok(a)
    }
}

fn usage_error(msg: &str) -> ! {
    eprintln!("ps5-bootc-install: {msg}\n\n{USAGE}");
    exit(EXIT_USAGE)
}

fn main() {
    ps5_bootc_registry::set_hooks(ps5_bootc_registry::Hooks { log, progress: |_, _, _| {}, tick: || {} });
    let a = Args::parse(std::env::args().skip(1)).unwrap_or_else(|e| usage_error(&e));
    if a.help {
        println!("{USAGE}");
        exit(0);
    }
    let mut c = config::Config::from_env();
    c.disk = a.disk.clone().or(c.disk);
    config::set(c);
    if (a.rollback || a.finish) && (a.rollback == a.finish || a.words != ["migrate"]) {
        usage_error("migrate takes --rollback or --finish, and nothing else with it");
    }
    let (yes, dry, label) = (a.yes, a.dry, a.label.as_deref().unwrap_or(M2_ROOT));
    let r = match a.words.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["udev", name] => {
            for (k, v) in ps5_bootc_common::udev::props(name) {
                println!("{k}={v}");
            }
            Ok(())
        }
        ["boot-files", dir, kernel, stage1] => boot_files(Path::new(dir), Path::new(kernel), Path::new(stage1), None),
        ["boot-files", dir, kernel, stage1, was_kernel, was_stage1] => {
            let was = Some((Path::new(was_kernel), Path::new(was_stage1)));
            boot_files(Path::new(dir), Path::new(kernel), Path::new(stage1), was)
        }
        _ if unsafe { libc::geteuid() } != 0 => Err("run as root".into()),
        ["init"] => m2::init(yes),
        ["migrate"] if a.rollback => migrate::rollback(yes),
        ["migrate"] if a.finish => migrate::finish(yes),
        ["install", ref image @ ..] if image.len() < 2 => {
            Root::parse(&a.fs, label, &a.backend, None).and_then(|r| install(image.first().copied(), yes, dry, &r))
        }
        ["migrate", ref image @ ..] if image.len() < 2 => Root::new(&BTRFS, label, Backend::Composefs, None)
            .and_then(|r| migrate::start(image.first().copied(), yes, &r)),
        ["auto", root] => auto::run(root),
        ["serve-log"] => auto::serve_log(),
        [event @ ("deconfig" | "bound" | "renew" | "leasefail" | "nak")] => {
            net::dhcp_event(event);
            Ok(())
        }
        [] => usage_error("no command"),
        _ => usage_error(&format!("unknown command: {}", a.words.join(" "))),
    };
    if let Err(e) = r {
        log(&e);
        exit(1);
    }
}

/// `install`: on the M.2 SSD, the one target the command line has.
fn install(image: Option<&str>, yes: bool, dry: bool, root: &Root) -> Res {
    let image = match image {
        Some(i) => i.to_string(),
        None => followed_image()?,
    };
    if dry {
        let blob = find_layer(&disk(&image)?)?;
        log(&format!("{image}: {} MiB disk image; dry run, nothing written", blob.size >> 20));
        if root.via_bootc() {
            find_layer(&root.runtime)?;
            log(&format!("{}: there", root.runtime));
        }
        return Ok(());
    }
    target::install(&mut m2::M2::new(config::config().fat.clone()), &image, yes, root)
}

fn followed_image() -> Res<String> {
    Command::new("bootc")
        .args(["status", "--format=json"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| serde_json::from_slice::<serde_json::Value>(&o.stdout).ok())
        .and_then(|v| v["spec"]["image"]["image"].as_str().map(str::to_string))
        .ok_or_else(|| {
            format!("cannot tell which image this install follows; name one, e.g. {}:latest", ghcr("bazzite"))
        })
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

/// O_EXCL makes it fail on a block device while anything on it is mounted. Read-only unless writing: when a
/// writer closes a disk, udev re-reads its partitions, and only the PS5 kernel can read the M.2 SSD's.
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

/// The loader's bzImage and its initrd, by name: the kernel and stage-1 as initrd.img, or, when uboot-shim and
/// psboot-stub.efi are beside stage-1, U-Boot and a UKI of the two as EFI/BOOT/BOOTX64.EFI, so that the OS starts
/// on UEFI.
fn built(kernel: &Path, stage1: &Path) -> Res<[(&'static str, Vec<u8>); 2]> {
    let read = |p: &Path| fs::read(p).map_err(|e| format!("{}: {e}", p.display()));
    let (shim, stub) = (stage1.with_file_name("uboot-shim"), stage1.with_file_name("psboot-stub.efi"));
    if !(shim.is_file() && stub.is_file()) {
        return Ok([("bzImage", read(kernel)?), ("initrd.img", read(stage1)?)]);
    }
    let (initrd, linux) = (read(stage1)?, read(kernel)?);
    let uki = psboot_core::uki::build(&read(&stub)?, &[(".initrd", &initrd), (".linux", &linux)])
        .map_err(|e| format!("{}: {e}", stub.display()))?;
    Ok([("bzImage", read(&shim)?), (UKI, uki)])
}

/// Writes [`built`] into dir ([`write_boot_files`]). With was, only when dir holds what that kernel and stage-1
/// make, or already part of the new files: files put there by hand (a test build) stay.
fn boot_files(dir: &Path, kernel: &Path, stage1: &Path, was: Option<(&Path, &Path)>) -> Res {
    let [(_, bz), (name, rd)] = built(kernel, stage1)?;
    let (at, held) = (initrd_in(dir), |p: &Path| fs::read(p).ok());
    let (have_bz, have_rd) = (held(&dir.join("bzImage")), held(&at));
    if have_bz.as_ref() == Some(&bz) && have_rd.as_ref() == Some(&rd) && at == dir.join(name) {
        return Ok(());
    }
    if let Some((k, s)) = was {
        let [(_, was_bz), (_, was_rd)] = built(k, s)?;
        let ours =
            |have: &Option<Vec<u8>>, was: &[u8], new: &[u8]| have.as_deref().is_some_and(|h| h == was || h == new);
        if !(ours(&have_bz, &was_bz, &bz) && ours(&have_rd, &was_rd, &rd)) {
            log(&format!("{}: boot files not made from {}; left alone", dir.display(), s.display()));
            return Ok(());
        }
    }
    if write_boot_files(dir, &bz, name, &rd).map_err(|e| format!("{}: {e}", dir.display()))? {
        File::open(dir).and_then(|d| d.sync_all()).map_err(|e| format!("{}: {e}", dir.display()))?;
        log(&format!("{}: boot files from {}", dir.display(), stage1.display()));
    }
    Ok(())
}

/// Sets the root in the FAT dir's cmdline.txt to the one labelled label; returns the new line.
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

/// Runs f with dev mounted on a new directory in /run, not /tmp, where another user could plant a symlink.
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
    fn args() {
        let p = |v: &[&str]| Args::parse(v.iter().map(|s| s.to_string()));
        let a = p(&["install", "--label=x", "--filesystem", "btrfs", "-y", "img"]).unwrap();
        assert_eq!(
            (a.words, a.label.as_deref(), a.fs.as_str(), a.yes),
            (vec!["install".into(), "img".into()], Some("x"), "btrfs", true)
        );
        assert!(p(&["migrate", "--finish"]).unwrap().finish);
        assert_eq!(p(&["--", "-x"]).unwrap().words, ["-x"]);
        assert_eq!(p(&["install", "--frobnicate"]).err().as_deref(), Some("unknown option --frobnicate"));
        assert_eq!(p(&["install", "--label"]).err().as_deref(), Some("--label needs a value"));
        assert_eq!(p(&["install", "--yes=1"]).err().as_deref(), Some("--yes takes no value"));
    }

    #[test]
    fn root_arg() {
        let d = std::env::temp_dir().join(format!("ps5-bootc-root-arg-{}", std::process::id()));
        fs::create_dir_all(&d).unwrap();
        assert_eq!(set_root_arg(&d, "a").unwrap(), "psboot.root=LABEL=a");
        fs::write(d.join("cmdline.txt"), "quiet ps5boot.root=LABEL=a ps5boot.menu=0\r\n").unwrap();
        assert_eq!(set_root_arg(&d, "b").unwrap(), "quiet ps5boot.menu=0 psboot.root=LABEL=b");
        assert_eq!(fs::read_to_string(d.join("cmdline.txt")).unwrap(), "quiet ps5boot.menu=0 psboot.root=LABEL=b\n");
        fs::remove_dir_all(&d).unwrap();
    }
}
