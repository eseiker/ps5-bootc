//! ps5-m2-install: puts a ps5-bootc install on the PS5's M.2 SSD.
mod auto;
mod bootc;
mod usb;

use ps5_image::registry::{Image, find, find_layer, ghcr, partition, runtime, write_partition};
use serde_json::Value;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{FileExt, FileTypeExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, exit};
use std::sync::OnceLock;

const USAGE: &str = "\
Puts a ps5-bootc install on the PS5's M.2 SSD. Run it on a PS5 booted from
the USB drive.

  ps5-m2-install init              partition the SSD
  ps5-m2-install install [IMAGE]   install IMAGE (default: the image this
                                   install follows) and boot from the SSD

  -y, --yes              do not ask
  --dry-run              install: only look IMAGE up on ghcr.io
  --filesystem ext4|btrfs|xfs
                         install: the root's (default ext4); btrfs and xfs
                         go through bootc install in a runtime from ghcr.io
  --label NAME           install: the root's label (default ps5root-m2)";

/// The partition init makes, and the root's label by default.
const LABEL: &str = "ps5root-m2";

/// The root to make: its file system and label, and the runtime bootc runs in.
pub struct Root {
    pub fs: &'static str,
    pub label: String,
    pub runtime: String,
}

impl Root {
    fn new(fs: &str, label: &str, runtime: Option<String>) -> Res<Root> {
        let fs = bootc::filesystem(fs)?;
        bootc::check_label(fs, label)?;
        Ok(Root { fs, label: label.into(), runtime: runtime.unwrap_or_else(runtime_ref) })
    }
}

fn runtime_ref() -> String {
    env("PS5_M2_RUNTIME").unwrap_or_else(runtime)
}
/// ps5-linux-tools' m2_init layout: PS5 OS keeps the first 32 MiB and the last 34224 sectors.
const MBR_LBA: u64 = 65536;
const TAIL: u64 = 34224;
const ENTRIES: u64 = 32;
const ENTRY_SECTORS: u64 = ENTRIES * 128 / 512;
const LINUX_FS: [u8; 16] = [0xaf, 0x3d, 0xc6, 0x0f, 0x83, 0x84, 0x72, 0x47, 0x8e, 0x79, 0x3d, 0x69, 0xd8, 0x47, 0x7d, 0xe4];
const O_EXCL: i32 = 0o200;
const EBUSY: i32 = 16;
const BLKRRPART: u64 = 0x125f;

unsafe extern "C" {
    fn ioctl(fd: i32, req: u64, ...) -> i32;
    fn geteuid() -> u32;
    fn sync();
}

type Res<T = ()> = Result<T, String>;

static LOG_FILE: OnceLock<File> = OnceLock::new();

fn out(line: &str) {
    println!("{line}");
    if let Some(mut f) = LOG_FILE.get() {
        let _ = writeln!(f, "{line}");
    }
}

fn log(msg: &str) {
    out(&format!("ps5-m2-install: {msg}"));
}

fn env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

fn main() {
    ps5_image::set_hooks(ps5_image::Hooks { log, progress: |_, _, _| {}, tick: || {} });
    let (mut yes, mut dry, mut fs, mut label, mut args) = (false, false, "ext4".to_string(), LABEL.to_string(), Vec::new());
    let mut argv = std::env::args().skip(1);
    while let Some(a) = argv.next() {
        match a.as_str() {
            "-y" | "--yes" => yes = true,
            "--dry-run" => dry = true,
            "--filesystem" => fs = argv.next().unwrap_or_default(),
            _ if a.starts_with("--filesystem=") => fs = a["--filesystem=".len()..].to_string(),
            "--label" => label = argv.next().unwrap_or_default(),
            _ if a.starts_with("--label=") => label = a["--label=".len()..].to_string(),
            "-h" | "--help" => {
                println!("{USAGE}");
                exit(0);
            }
            _ => args.push(a),
        }
    }
    let r = match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        _ if unsafe { geteuid() } != 0 => Err("run as root".into()),
        ["init"] => init(yes),
        ["install", ref image @ ..] if image.len() < 2 => Root::new(&fs, &label, None).and_then(|r| install(image.first().copied(), yes, dry, &r)),
        ["auto", root] => auto::run(root),
        ["serve-log"] => auto::serve_log(),
        [event @ ("deconfig" | "bound" | "renew" | "leasefail" | "nak")] => Ok(auto::dhcp_event(event)),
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
    if yes {
        return Ok(());
    }
    print!("{what} Type ERASE to go on: ");
    let _ = std::io::stdout().flush();
    let mut answer = String::new();
    let _ = std::io::stdin().read_line(&mut answer);
    (answer.trim() == "ERASE").then_some(()).ok_or_else(|| "nothing written".into())
}

fn sysfs(dev: &str, file: &str) -> Option<String> {
    let name = fs::canonicalize(dev).ok()?.file_name()?.to_string_lossy().into_owned();
    fs::read_to_string(format!("/sys/class/block/{name}/{file}")).ok().map(|s| s.trim().to_string())
}

struct Dev {
    f: File,
    size: u64,
    block: bool,
}

/// O_EXCL on a block device: busy while anything on it is mounted.
fn open(path: &str, missing: &str) -> Res<Dev> {
    let block = fs::metadata(path).map_err(|_| format!("no {path}: {missing}"))?.file_type().is_block_device();
    let mut o = OpenOptions::new();
    o.read(true).write(true);
    if block {
        o.custom_flags(O_EXCL);
    }
    let mut f = o.open(path).map_err(|e| match e.raw_os_error() {
        Some(EBUSY) => format!("{path} is in use: something on it is mounted"),
        _ => format!("{path}: {e}"),
    })?;
    let size = f.seek(SeekFrom::End(0)).map_err(|e| format!("{path}: {e}"))?;
    Ok(Dev { f, size, block })
}

fn disk_path() -> String {
    env("PS5_M2_DISK").unwrap_or_else(|| "/dev/nvme0n1".into())
}

fn open_disk() -> Res<(Dev, u64)> {
    let path = disk_path();
    let d = open(&path, "is the M.2 SSD in?")?;
    if d.block && sysfs(&path, "queue/logical_block_size").as_deref() != Some("512") {
        return Err(format!("{path} does not have 512-byte sectors"));
    }
    let sectors = d.size / 512;
    if sectors < MBR_LBA + 4 * 2048 * 1024 + TAIL + 2 {
        return Err(format!("{path} is too small"));
    }
    Ok((d, sectors - 1 - TAIL))
}

fn zeros(f: &File, off: u64, len: u64) -> Res<bool> {
    let mut buf = vec![0; 1 << 20];
    for at in (off..off + len).step_by(buf.len()) {
        let n = (off + len - at).min(buf.len() as u64) as usize;
        f.read_exact_at(&mut buf[..n], at).map_err(|e| format!("read: {e}"))?;
        if buf[..n].iter().any(|&b| b != 0) {
            return Ok(false);
        }
    }
    Ok(true)
}

fn crc32(b: &[u8]) -> u32 {
    !b.iter().fold(!0u32, |c, &x| (0..8).fold(c ^ x as u32, |c, _| if c & 1 != 0 { c >> 1 ^ 0xedb8_8320 } else { c >> 1 }))
}

fn guid() -> Res<[u8; 16]> {
    let mut g = [0; 16];
    File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut g)).map_err(|e| format!("/dev/urandom: {e}"))?;
    g[7] = g[7] & 0x0f | 0x40;
    g[8] = g[8] & 0x3f | 0x80;
    Ok(g)
}

fn put(buf: &mut [u8], at: usize, v: u64, n: usize) {
    buf[at..at + n].copy_from_slice(&v.to_le_bytes()[..n]);
}

fn init(yes: bool) -> Res {
    let path = disk_path();
    let (d, last_lba) = open_disk()?;
    // Never formatted by PS5 OS: it would ask to, erasing this.
    if zeros(&d.f, 0, MBR_LBA * 512)? && zeros(&d.f, (last_lba + 1) * 512, TAIL * 512)? {
        return Err(format!("{path} looks blank. Format it in PS5 OS first: Settings > Storage > M.2 SSD Storage."));
    }
    let first = MBR_LBA + 1 + ENTRY_SECTORS + 1;
    let last = last_lba - ENTRY_SECTORS - 1;
    let start = first.div_ceil(2048) * 2048;
    let end = (last + 1) / 2048 * 2048 - 1;
    let model = sysfs(&path, "device/model").map(|m| format!(" ({m})")).unwrap_or_default();
    log(&format!("{path}{model} {} GiB", d.size >> 30));
    log(&format!("partition 1: LBA {start}..{end} ({} GiB), named {LABEL}", (end - start + 1) >> 21));
    confirm(yes, &format!("This erases what PS5 OS stored on {path} (games, apps) and Linux on it, if any."))?;

    let mut entries = vec![0; (ENTRIES * 128) as usize];
    entries[..16].copy_from_slice(&LINUX_FS);
    entries[16..32].copy_from_slice(&guid()?);
    put(&mut entries, 32, start, 8);
    put(&mut entries, 40, end, 8);
    for (i, c) in LABEL.encode_utf16().enumerate() {
        put(&mut entries, 56 + 2 * i, c as u64, 2);
    }
    let disk_guid = guid()?;
    let header = |my: u64, alt: u64, at: u64| {
        let mut h = vec![0; 512];
        h[..8].copy_from_slice(b"EFI PART");
        put(&mut h, 8, 0x10000, 4);
        put(&mut h, 12, 92, 4);
        put(&mut h, 24, my, 8);
        put(&mut h, 32, alt, 8);
        put(&mut h, 40, first, 8);
        put(&mut h, 48, last, 8);
        h[56..72].copy_from_slice(&disk_guid);
        put(&mut h, 72, at, 8);
        put(&mut h, 80, ENTRIES, 4);
        put(&mut h, 84, 128, 4);
        put(&mut h, 88, crc32(&entries) as u64, 4);
        let crc = crc32(&h[..92]);
        put(&mut h, 16, crc as u64, 4);
        h
    };
    // Protective MBR as m2_init writes it.
    let mut mbr = vec![0; 512];
    mbr[446 + 4] = 0xee;
    put(&mut mbr, 446 + 8, MBR_LBA + 1, 4);
    put(&mut mbr, 446 + 12, (last_lba - MBR_LBA).min(u32::MAX as u64), 4);
    mbr[510..].copy_from_slice(&[0x55, 0xaa]);

    let w = |buf: &[u8], lba: u64| d.f.write_all_at(buf, lba * 512).map_err(|e| format!("{path}: write: {e}"));
    // Backup first, so the primary header only points at a finished table.
    w(&entries, last_lba - ENTRY_SECTORS)?;
    w(&header(last_lba, MBR_LBA + 1, last_lba - ENTRY_SECTORS), last_lba)?;
    w(&entries, MBR_LBA + 2)?;
    w(&header(MBR_LBA + 1, last_lba, MBR_LBA + 2), MBR_LBA + 1)?;
    w(&mbr, MBR_LBA)?;
    d.f.sync_all().map_err(|e| format!("{path}: fsync: {e}"))?;
    if d.block {
        drop(d);
        let rr = File::open(&path).map(|f| unsafe { ioctl(f.as_raw_fd(), BLKRRPART) });
        if !matches!(rr, Ok(0)) {
            log("the kernel did not re-read the partition table; reboot before installing");
        }
    }
    log("done. Now boot PS5 OS once and check that it does not ask to format the M.2 SSD");
    log("(if it does, do not format: the SSD is not usable this way). Then boot Linux");
    log("from the USB drive again and run: sudo ps5-m2-install install");
    Ok(())
}

fn mounted(dir: &str) -> bool {
    fs::read_to_string("/proc/mounts").is_ok_and(|m| m.lines().any(|l| l.split(' ').nth(1) == Some(dir)))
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

fn followed_image() -> Res<String> {
    Command::new("bootc")
        .args(["status", "--format=json"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| serde_json::from_slice::<Value>(&o.stdout).ok())
        .and_then(|v| v["spec"]["image"]["image"].as_str().map(str::to_string))
        .ok_or_else(|| format!("cannot tell which image this install follows; name one, e.g. {}:latest", ghcr("bazzite")))
}

fn install(image: Option<&str>, yes: bool, dry: bool, root: &Root) -> Res {
    let (fs, runtime) = (root.fs, &root.runtime);
    let image = match image {
        Some(i) => i.to_string(),
        None => followed_image()?,
    };
    if dry {
        let blob = find(&image)?;
        log(&format!("{image}: {} MiB disk image; dry run, nothing written", blob.size >> 20));
        if fs != "ext4" {
            find_layer(runtime)?;
            log(&format!("{runtime}: there"));
        }
        return Ok(());
    }
    let part = match env("PS5_M2_PART") {
        Some(p) => p,
        None => {
            open_disk()?;
            format!("{}p1", disk_path())
        }
    };
    if fs::metadata(&part).is_ok_and(|m| m.file_type().is_block_device())
        && sysfs(&part, "uevent").is_none_or(|u| !u.lines().any(|l| l == format!("PARTNAME={LABEL}")))
    {
        return Err(format!("{part} is not the partition ps5-m2-install init makes. Run: sudo ps5-m2-install init"));
    }
    let p = open(&part, "run: sudo ps5-m2-install init")?;
    let efi = env("PS5_M2_EFI").unwrap_or_else(|| "/boot/efi".into());
    let efi = (efi != "none").then_some(efi);
    let kver = fs::read_to_string("/proc/sys/kernel/osrelease").unwrap_or_default().trim().to_string();
    let kdir = PathBuf::from(env("PS5_M2_MODULES").unwrap_or_else(|| format!("/usr/lib/modules/{kver}")));
    if let Some(efi) = &efi {
        if env("PS5_M2_EFI").is_none() && !mounted(efi) {
            return Err(format!("the FAT partition is not mounted at {efi}"));
        }
        // Stage-1 runs the FAT's kernel, and it has to see the SSD.
        let config = fs::read_to_string(kdir.join("config")).unwrap_or_default();
        let builtin = |o: &str| config.lines().any(|l| l == format!("CONFIG_{o}=y"));
        if !builtin("BLK_DEV_NVME") || (fs != "ext4" && !builtin(&format!("{}_FS", fs.to_uppercase()))) {
            return Err(format!(
                "kernel {kver} has NVMe or {fs} as a module, stage-1 could not boot the SSD. Update first: sudo bootc upgrade, reboot"
            ));
        }
    }
    write_root(&image, &part, p, root, yes, |_| Ok(()))?;
    let Some(efi) = efi else {
        log("done");
        return Ok(());
    };

    log(&format!("FAT partition: kernel and stage-1 of {kver}, ps5boot.root=LABEL={}", root.label));
    let efi = Path::new(&efi);
    let stage1 = env("PS5_M2_STAGE1").unwrap_or_else(|| "/usr/lib/ps5-boot/stage1.img".into());
    replace_files(efi, &[(kdir.join("vmlinuz"), "bzImage"), (PathBuf::from(stage1), "initrd.img")])?;
    let line = set_root_arg(efi, &root.label)?;
    unsafe { sync() };
    println!("{line}");
    let root = format!("ps5boot.root=LABEL={}", root.label);
    log("done. Reboot to start from the M.2 SSD. To start from the USB drive again, remove");
    log(&format!("{root} from cmdline.txt on the FAT partition."));
    log("To start without the USB drive: boot from the SSD once with the USB drive in, then run");
    log("the ps5-bootc payload's \"Keep the Linux on the M.2 SSD\" in PS5 OS and take the USB drive out.");
    Ok(())
}

fn replace_files(dir: &Path, files: &[(PathBuf, &str)]) -> Res {
    for (src, name) in files {
        fs::copy(src, dir.join(format!("{name}.new"))).map_err(|e| format!("{}: {e}", src.display()))?;
    }
    for (_, name) in files {
        fs::rename(dir.join(format!("{name}.new")), dir.join(name)).map_err(|e| format!("{name}: {e}"))?;
    }
    Ok(())
}

/// cmdline.txt in the FAT dir boots the root labelled label; returns the line.
fn set_root_arg(dir: &Path, label: &str) -> Res<String> {
    let cmdline = dir.join("cmdline.txt");
    let old = match fs::read_to_string(&cmdline) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        r => r.map_err(|e| format!("{}: {e}", cmdline.display()))?,
    };
    let root = format!("ps5boot.root=LABEL={label}");
    let line: Vec<&str> = old.split_whitespace().filter(|a| !a.starts_with("ps5boot.root=")).chain([root.as_str()]).collect();
    let line = line.join(" ");
    fs::write(&cmdline, format!("{line}\n")).map_err(|e| format!("{}: {e}", cmdline.display()))?;
    Ok(line)
}

/// image's root on part as root says: ext4 from the disk image, the others
/// through bootc. then runs with it mounted.
fn write_root(image: &str, part: &str, p: Dev, root: &Root, yes: bool, then: impl FnOnce(&Path) -> Res) -> Res {
    let (fs, label) = (root.fs, root.label.as_str());
    if fs != "ext4" {
        log(&format!("installs {image} as {fs} to {part} ({} MiB)", p.size >> 20));
        confirm(yes, &format!("This erases {part}."))?;
        drop(p);
        return bootc::install(image, part, root, then);
    }
    let blob = find(image)?;
    log(&format!("installs {image} ({} MiB download) to {part} ({} MiB)", blob.size >> 20, p.size >> 20));
    confirm(yes, &format!("This erases {part}."))?;
    let mut img = Image::new(&blob);
    let mut gpt = vec![0; 1 << 20];
    img.read_exact(&mut gpt).map_err(|e| format!("download: {e}"))?;
    let (start, size) = partition(&gpt, "ps5root")?;
    if size > p.size {
        return Err(format!("the image's root ({} MiB) does not fit into {part}", size >> 20));
    }
    // No file system until the download is in and checked.
    p.f.write_all_at(&vec![0; size.min(1 << 20) as usize], 0).map_err(|e| format!("{part}: {e}"))?;
    let head = write_partition(&mut img, start, size, &p.f, part)?;
    p.f.write_all_at(&head, 0).and_then(|_| p.f.sync_all()).map_err(|e| format!("{part}: {e}"))?;
    drop(p);

    log(&format!("root written; new UUID, label {label}, grow to the partition"));
    run("e2fsck", &["-f", "-y", part], 1)?;
    // The USB drive's root is a copy of the same image: same UUID, same label.
    run("tune2fs", &["-U", "random", "-L", label, part], 0)?;
    run("resize2fs", &[part], 0)?;
    // ostree copies the current entry's arguments into new deployments, so the label sticks.
    with_mounted(part, |m| fix_entries(&m.join("boot/loader/entries"), label).and_then(|_| then(m)))?;
    unsafe { sync() };
    Ok(())
}

/// Not /tmp: a user could have put a link there.
fn with_mounted(dev: &str, f: impl FnOnce(&Path) -> Res) -> Res {
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let m = Path::new("/run").join(format!("ps5-m2-install.{}.{n}", std::process::id()));
    fs::create_dir_all("/run").and_then(|_| fs::create_dir(&m)).map_err(|e| format!("{}: {e}", m.display()))?;
    let dir = m.to_string_lossy().into_owned();
    let r = run("mount", &[dev, &dir], 0).and_then(|_| {
        let r = f(&m);
        r.and(run("umount", &[&dir], 0))
    });
    let _ = fs::remove_dir(&m);
    r
}

fn fix_entries(dir: &Path, label: &str) -> Res {
    let err = |e: std::io::Error| format!("{}: {e}", dir.display());
    let mut n = 0;
    for e in fs::read_dir(dir).map_err(err)? {
        let p = e.map_err(err)?.path();
        if p.extension().is_none_or(|x| x != "conf") {
            continue;
        }
        let text = fs::read_to_string(&p).map_err(err)?;
        let fixed: String = text
            .lines()
            .map(|l| match l.strip_prefix("options ") {
                Some(o) => {
                    let args: Vec<String> = o
                        .split_whitespace()
                        .map(|a| if a.starts_with("root=") { format!("root=LABEL={label}") } else { a.to_string() })
                        .collect();
                    let l = format!("options {}", args.join(" "));
                    out(&l);
                    l + "\n"
                }
                None => format!("{l}\n"),
            })
            .collect();
        let tmp = p.with_extension("conf.new");
        fs::write(&tmp, fixed).and_then(|_| fs::rename(&tmp, &p)).map_err(err)?;
        n += 1;
    }
    if n == 0 {
        return Err(format!("no boot entries in {}", dir.display()));
    }
    Ok(())
}
