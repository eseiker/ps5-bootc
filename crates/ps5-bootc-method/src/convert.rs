//! A root converted in place, on the M.2 SSD or the USB drive: ext4 to btrfs (btrfs-convert), ostree to composefs
//! (an ESP after the M.2 SSD's root if it has none, the image installed beside the old install, whose /var and
//! changes to /etc come along), or both. The old install stays in /ps5-ostree, ext4's copy in ext2_saved, until
//! `--finish`. Runs in the runtime, which has the tools.
use crate::bootc::{self, Install, live};
use ps5_install::m2::{self, disk_path, layout, open_disk, part};
use ps5_install::runtime::TARGET;
use ps5_install::{Res, ask, log, ok, out, run, wait_for, with_mounted, with_mounted_as};
use ps5_platform::backend::Backend;
use ps5_platform::filesystem::{BTRFS, EXT4, Filesystem};
use ps5_platform::origin::image_ref;
use ps5_platform::probe::probe;
use ps5_platform::root::{M2_ESP, M2_ROOT, USB_FAT, USB_ROOT};
use ps5_platform::{dev_name, gpt, part_path};
use std::fs::{self, File};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::Command;

const OLD: &str = "ps5-ostree";
const SAVED: &str = "ext2_saved";
/// Top-level entries that are not the new install's.
const KEEP: [&str; 3] = [OLD, SAVED, "lost+found"];

/// The old install's default deployment.
struct Old {
    /// Relative to the physical root: ostree/deploy/<stateroot>/deploy/<checksum>.<serial>.
    deploy: PathBuf,
    stateroot: String,
    image: Option<String>,
    options: String,
    packages: String,
}

fn err(p: &Path) -> impl Fn(io::Error) -> String + '_ {
    move |e| format!("{}: {e}", p.display())
}

/// The highest version BLS entry's deployment, as ostree boots by default.
fn old_install(root: &Path) -> Res<Old> {
    let dir = root.join("boot/loader/entries");
    let mut best: Option<(u64, String)> = None;
    for e in fs::read_dir(&dir).map_err(err(&dir))?.flatten() {
        let text = fs::read_to_string(e.path()).unwrap_or_default();
        let field = |k: &str| text.lines().find_map(|l| l.strip_prefix(k).map(|v| v.trim().to_string()));
        let (Some(v), Some(o)) = (field("version "), field("options ")) else { continue };
        let v = v.parse().unwrap_or(0);
        if best.as_ref().is_none_or(|b| v > b.0) {
            best = Some((v, o));
        }
    }
    let options = best.ok_or_else(|| format!("no ostree boot entries in {}", dir.display()))?.1;
    let link = options
        .split_whitespace()
        .find_map(|a| a.strip_prefix("ostree="))
        .ok_or_else(|| format!("no ostree= in the default entry: {options}"))?;
    let root = fs::canonicalize(root).map_err(err(root))?;
    let at = root.join(link.trim_start_matches('/'));
    let deploy = fs::canonicalize(&at).map_err(err(&at))?;
    let deploy = deploy.strip_prefix(&root).map_err(|_| format!("{link} leads out of the root"))?.to_path_buf();
    let stateroot = match deploy.iter().map(|c| c.to_string_lossy()).collect::<Vec<_>>()[..] {
        [ref o, ref d, ref s, ref d2, _] if o == "ostree" && d == "deploy" && d2 == "deploy" => s.to_string(),
        _ => return Err(format!("{} is not an ostree deployment", deploy.display())),
    };
    let mut o = root.join(&deploy).into_os_string();
    o.push(".origin");
    let origin = fs::read_to_string(&o).unwrap_or_default();
    let packages = origin
        .lines()
        .filter(|l| l.starts_with("requested=") || l.starts_with("remove=") || l.starts_with("override-"))
        .collect::<Vec<_>>()
        .join(" ");
    Ok(Old { deploy, stateroot, image: image_ref(&origin), options, packages })
}

/// What changed in old, a deployment's /etc, against base, its /usr/etc:
/// what to copy and what to delete, relative to both.
fn etc_changes(old: &Path, base: &Path) -> io::Result<(Vec<PathBuf>, Vec<PathBuf>)> {
    let (mut copy, mut delete) = (vec![], vec![]);
    let mut dirs = vec![PathBuf::new()];
    while let Some(rel) = dirs.pop() {
        let mut names: Vec<_> = fs::read_dir(old.join(&rel))?.flatten().map(|e| e.file_name()).collect();
        names.sort();
        for n in names {
            let r = rel.join(&n);
            let om = fs::symlink_metadata(old.join(&r))?;
            match fs::symlink_metadata(base.join(&r)) {
                Ok(bm) if om.is_dir() && bm.is_dir() => dirs.push(r),
                Ok(bm) if same(&old.join(&r), &om, &base.join(&r), &bm) => {}
                _ => copy.push(r),
            }
        }
        for e in fs::read_dir(base.join(&rel))?.flatten() {
            let r = rel.join(e.file_name());
            if fs::symlink_metadata(old.join(&r)).is_err() {
                delete.push(r);
            }
        }
    }
    delete.sort();
    Ok((copy, delete))
}

fn same(a: &Path, am: &fs::Metadata, b: &Path, bm: &fs::Metadata) -> bool {
    if (am.mode(), am.uid(), am.gid()) != (bm.mode(), bm.uid(), bm.gid()) {
        return false;
    }
    if am.is_symlink() {
        return fs::read_link(a).ok() == fs::read_link(b).ok();
    }
    am.is_file() && am.len() == bm.len() && fs::read(a).ok() == fs::read(b).ok()
}

/// Applies to new, the new deployment's /etc, what old, the old one's /etc, changed against base, its /usr/etc.
fn carry_etc(old: &Path, base: &Path, new: &Path) -> Res {
    let (copy, delete) = etc_changes(old, base).map_err(|e| format!("/etc changes: {e}"))?;
    log(&format!("/etc: {} changed or added, {} deleted", copy.len(), delete.len()));
    let rm = |p: &Path| match fs::symlink_metadata(p) {
        Ok(m) if m.is_dir() => fs::remove_dir_all(p).map_err(err(p)),
        Ok(_) => fs::remove_file(p).map_err(err(p)),
        Err(_) => Ok(()),
    };
    for d in &delete {
        out(&format!("  deleted: /etc/{}", d.display()));
        rm(&new.join(d))?;
    }
    for c in &copy {
        out(&format!("  copied: /etc/{}", c.display()));
        let (src, dst) = (fs::symlink_metadata(old.join(c)), fs::symlink_metadata(new.join(c)));
        if let (Ok(s), Ok(d)) = (src, dst)
            && (s.is_dir() != d.is_dir() || !s.is_dir())
        {
            rm(&new.join(c))?;
        }
    }
    // GNU cp keeps owners, modes and xattrs (SELinux labels).
    for chunk in copy.chunks(200) {
        let o = Command::new("cp")
            .args(["-a", "--parents", "-t"])
            .arg(new)
            .args(chunk)
            .current_dir(old)
            .output()
            .map_err(|e| format!("cp: {e}"))?;
        String::from_utf8_lossy(&o.stderr).lines().for_each(out);
        if !o.status.success() {
            return Err(format!("copying /etc changes failed ({})", o.status));
        }
    }
    Ok(())
}

const FS_IOC_GETFLAGS: libc::Ioctl = 0x8008_6601u32 as _;
const FS_IOC_SETFLAGS: libc::Ioctl = 0x4008_6602u32 as _;
const FS_IMMUTABLE_FL: i32 = 0x10;

/// chattr -i: ostree makes its root and deployments immutable.
fn mutable(p: &Path) -> Res {
    let f = File::open(p).map_err(err(p))?;
    let mut flags: i32 = 0;
    if unsafe { libc::ioctl(f.as_raw_fd(), FS_IOC_GETFLAGS, &mut flags) } != 0 || flags & FS_IMMUTABLE_FL == 0 {
        return Ok(());
    }
    flags &= !FS_IMMUTABLE_FL;
    match unsafe { libc::ioctl(f.as_raw_fd(), FS_IOC_SETFLAGS, &flags) } {
        0 => Ok(()),
        _ => Err(format!("{}: {}", p.display(), io::Error::last_os_error())),
    }
}

/// Top-level entries but [`KEEP`].
fn new_entries(root: &Path) -> Res<Vec<PathBuf>> {
    let rd = fs::read_dir(root).map_err(err(root))?;
    Ok(rd.flatten().filter(|e| !KEEP.iter().any(|k| e.file_name() == *k)).map(|e| e.path()).collect())
}

fn remove(p: &Path) -> Res {
    let m = fs::symlink_metadata(p).map_err(err(p))?;
    if m.is_dir() { fs::remove_dir_all(p) } else { fs::remove_file(p) }.map_err(err(p))
}

/// The composefs deployment's directory in state/deploy, if bootc got that far.
fn deployment(root: &Path) -> Option<PathBuf> {
    fs::read_dir(root.join("state/deploy")).ok()?.flatten().map(|e| e.path()).find(|p| p.is_dir())
}

const BLKPG: libc::Ioctl = 0x1269;
const BLKPG_ADD_PARTITION: i32 = 1;
const BLKPG_DEL_PARTITION: i32 = 2;
const BLKPG_RESIZE_PARTITION: i32 = 3;

#[repr(C)]
struct BlkpgPart {
    start: i64,
    length: i64,
    pno: i32,
    devname: [u8; 64],
    volname: [u8; 64],
}

#[repr(C)]
struct BlkpgArg {
    op: i32,
    flags: i32,
    datalen: i32,
    data: *mut BlkpgPart,
}

/// The kernel's partitions n, first..=last (LBA), as the table now says. The
/// PS5 kernel re-reads the SSD's table when the writer closes it; others
/// (a test's loop disk) cannot read it, so BLKPG tells them.
fn kernel_parts(parts: &[(u32, u64, u64)]) -> Res {
    let disk = disk_path()?;
    ok("udevadm", &["settle", "--timeout=10"]);
    let name = dev_name(&disk).ok_or_else(|| format!("{disk}: no such device"))?;
    let now = |n: u32| -> Option<(u64, u64)> {
        let p = part_path(&format!("/sys/class/block/{name}"), n);
        let v = |f: &str| fs::read_to_string(format!("{p}/{f}")).ok()?.trim().parse::<u64>().ok();
        Some((v("start")?, v("size")?))
    };
    let f = File::open(&disk).map_err(|e| format!("{disk}: {e}"))?;
    for &(n, first, last) in parts {
        let want = (first, last - first + 1);
        let have = now(n);
        if have == Some(want) {
            continue;
        }
        let mut p = BlkpgPart {
            start: (first * 512) as i64,
            length: (want.1 * 512) as i64,
            pno: n as i32,
            devname: [0; 64],
            volname: [0; 64],
        };
        let mut call = |op: i32| {
            let a = BlkpgArg { op, flags: 0, datalen: size_of::<BlkpgPart>() as i32, data: &mut p };
            unsafe { libc::ioctl(f.as_raw_fd(), BLKPG, &a) }
        };
        let r = match have {
            Some((s, _)) if s == first => call(BLKPG_RESIZE_PARTITION),
            Some(_) => {
                call(BLKPG_DEL_PARTITION);
                call(BLKPG_ADD_PARTITION)
            }
            None => call(BLKPG_ADD_PARTITION),
        };
        let path = part(n)?;
        if r != 0 || !wait_for(10, || now(n) == Some(want) && Path::new(&path).exists()) {
            return Err(format!(
                "the kernel did not take partition {n} as LBA {first}..{last}: {}; boot again and run convert again",
                io::Error::last_os_error()
            ));
        }
    }
    Ok(())
}

/// Which drive's root to convert.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Target {
    /// The M.2 SSD: its root and ESP as `ps5-install init` makes them; run from the USB drive's Linux.
    M2,
    /// The USB drive: its root, and its FAT as the ESP; run from the M.2 SSD's Linux.
    Usb,
}

impl std::str::FromStr for Target {
    type Err = String;

    fn from_str(s: &str) -> Res<Target> {
        match s {
            "m2" => Ok(Target::M2),
            "usb" => Ok(Target::Usb),
            _ => Err(format!("target {s}: m2 or usb")),
        }
    }
}

/// What `convert` is asked for: None keeps what the root has.
pub struct Want {
    pub target: Target,
    pub fs: Option<&'static Filesystem>,
    pub backend: Option<Backend>,
    pub image: Option<String>,
}

/// The drive: its root and ESP, and for an M.2 SSD without an ESP, where the root has to end for one.
struct Drive {
    root: String,
    esp: String,
    /// M.2 SSD: (last LBA, the root's first and last LBA, the ESP's last LBA), and whether the ESP is there.
    m2: Option<((u64, u64, u64, u64), bool)>,
}

/// The partition named name on a disk other than the M.2 SSD, as the kernel lists it.
fn usb_part(name: &str) -> Res<String> {
    let mut found = vec![];
    for e in fs::read_dir("/sys/class/block").into_iter().flatten().flatten() {
        let uevent = fs::read_to_string(e.path().join("uevent")).unwrap_or_default();
        let dev = e.file_name().to_string_lossy().into_owned();
        if !dev.starts_with("nvme") && uevent.lines().any(|l| l == format!("PARTNAME={name}")) {
            found.push(format!("/dev/{dev}"));
        }
    }
    match &found[..] {
        [one] => Ok(one.clone()),
        [] => Err(format!("no USB drive with a partition named {name}")),
        _ => Err(format!("more than one partition named {name}; unplug all USB drives but one")),
    }
}

fn drive(target: Target) -> Res<Drive> {
    if target == Target::Usb {
        return Ok(Drive { root: usb_part(USB_ROOT)?, esp: usb_part(USB_FAT)?, m2: None });
    }
    let disk = disk_path()?;
    let (d, last_lba) = open_disk(false)?;
    drop(d);
    // Checked as the kernel checks it, before anything is changed: add_esp writes only such a table again. Not
    // on a disk with an ordinary GPT, which is the one the kernel reads there.
    let table = gpt::ps5_table(Path::new(&disk), 512)
        .and_then(|_| gpt::read_layout(&File::open(&disk).ok()?, gpt::PS5_HEADER_LBA, 512));
    let (_, table) = table.ok_or_else(|| format!("{disk} has no PS5 M.2 GPT that passes its checks"))?;
    let p1 = table.iter().find(|e| e.n == 1 && e.name == M2_ROOT).ok_or_else(|| format!("{disk} has no {M2_ROOT}"))?;
    let has_esp = table.iter().any(|e| e.n == 2 && e.kind == gpt::ESP && e.name == M2_ESP);
    let (start, end, esp_end) = layout(last_lba);
    if p1.first_lba != start || (!has_esp && p1.last_lba < end) || table.iter().any(|e| e.n > 2) {
        return Err(format!("{disk}'s partitions are not as ps5-install init makes them"));
    }
    Ok(Drive { root: part(1)?, esp: part(2)?, m2: Some(((last_lba, start, end, esp_end), has_esp)) })
}

/// The root's backend: ostree, composefs, or ostree half way to composefs (its old install in [`OLD`]).
fn backend_of(root: &str) -> Res<(Backend, bool)> {
    let mut r = Err(format!("{root} holds neither an ostree nor a composefs install"));
    with_mounted_as(root, &["-o", "ro"], |m| {
        r = match (m.join(OLD).is_dir(), m.join("ostree/deploy").is_dir(), m.join("composefs").is_dir()) {
            (true, _, _) => Ok((Backend::Ostree, true)),
            (_, true, _) => Ok((Backend::Ostree, false)),
            (_, _, true) => Ok((Backend::Composefs, false)),
            _ => return Ok(()),
        };
        Ok(())
    })?;
    r
}

pub fn start(w: &Want, yes: bool) -> Res {
    let d = drive(w.target)?;
    let root = d.root.as_str();
    // Not the running system's: exclusive, as nothing on it may be mounted.
    drop(ps5_install::open(root, "", false)?);
    let found = probe(Path::new(root)).ok_or_else(|| format!("{root}: no file system"))?;
    let fs_now = Filesystem::named(found.kind)?;
    let default = if w.target == Target::M2 { M2_ROOT } else { USB_ROOT };
    let label = if found.label.is_empty() { default.to_string() } else { found.label.clone() };
    let (backend_now, half_way) = backend_of(root)?;
    let fs = w.fs.unwrap_or(fs_now);
    let backend = w.backend.unwrap_or(if half_way { Backend::Composefs } else { backend_now });
    let to_btrfs = fs.name != fs_now.name;
    let to_composefs = backend != backend_now;
    if to_btrfs && (fs_now.name, fs.name) != (EXT4.name, BTRFS.name) {
        return Err(format!("{} -> {}: only ext4 -> btrfs converts in place", fs_now.name, fs.name));
    }
    if to_composefs && backend != Backend::Composefs {
        return Err(format!(
            "{} -> {}: only ostree -> composefs converts in place",
            backend_now.name(),
            backend.name()
        ));
    }
    if !to_btrfs && !to_composefs {
        return Err(format!("{root} is {} on {} already: nothing to convert", fs_now.name, backend_now.name()));
    }
    // An M.2 SSD partitioned before the ESP: the root gives its last GiB for one.
    let shrink = match d.m2 {
        Some(((_, start, end, _), false)) if to_composefs => Some(end - start + 1),
        _ => None,
    };
    if shrink.is_some() && fs_now.name != EXT4.name && fs_now.name != BTRFS.name {
        return Err(format!("{root}: {} cannot shrink for the ESP the composefs backend needs", fs_now.name));
    }
    let image = if to_composefs {
        let mut old = None;
        with_mounted_as(root, &["-o", "ro"], |m| {
            old = Some(old_install(&if half_way { m.join(OLD) } else { m.to_path_buf() })?);
            Ok(())
        })?;
        let old = old.unwrap();
        let image = w.image.clone().or(old.image.clone()).ok_or("name the image to install")?;
        log(&format!("old install: /{} of {image}", old.deploy.display()));
        log(&format!("its arguments: {}", old.options));
        if !old.packages.is_empty() {
            log(&format!("NOT carried over, the old install's package changes: {}", old.packages));
        }
        log("NOT carried over: kernel arguments added by hand (above; the image's own come anew)");
        Some(image)
    } else {
        None
    };
    let mut what = vec![];
    if let Some(s) = shrink {
        what.push(format!("shrinks {root} to {} MiB for an ESP on {}", s >> 11, d.esp));
    }
    if to_btrfs {
        what.push(format!("makes {root} btrfs (ext4's copy stays in {SAVED} until --finish)"));
    }
    if let Some(i) = &image {
        what.push(format!("installs {i} on composefs beside the old install, which stays in /{OLD} until --finish"));
    }
    ask(yes, &format!("This {}.", what.join(", ")), "CONVERT")?;

    if let (Some(sectors), Some(((last_lba, start, end, esp_end), _))) = (shrink, d.m2) {
        if fs_now.name == EXT4.name {
            // Whatever it fixes: the check after it must find nothing.
            let _ = live("e2fsck", &["-f", "-y", root]);
            live("e2fsck", &["-f", "-n", root])?;
            log(&format!("shrinking {root}'s ext4 to {} MiB", sectors >> 11));
            live("resize2fs", &[root, &format!("{}K", sectors / 2)])?;
        } else {
            log(&format!("shrinking {root}'s btrfs to {} MiB", sectors >> 11));
            with_mounted(root, |m| {
                live("btrfs", &["filesystem", "resize", &(sectors * 512).to_string(), &m.to_string_lossy()])
            })?;
        }
        let (dev, _) = open_disk(true)?;
        log(&format!("adding {}, the ESP", d.esp));
        m2::add_esp(&dev.f, last_lba, m2::guid()?).map_err(|e| format!("{}: {e}", disk_path().unwrap_or_default()))?;
        drop(dev);
        kernel_parts(&[(1, start, end), (2, end + 1, esp_end)])?;
    } else if let Some(((_, start, end, esp_end), true)) = d.m2 {
        kernel_parts(&[(1, start, end), (2, end + 1, esp_end)])?;
    }
    if to_btrfs {
        log(&format!("converting {root} to btrfs; ext4's copy stays in {SAVED} until --finish"));
        live("btrfs-convert", &["-L", root])?;
        ok("udevadm", &["settle", "--timeout=10"]);
    }
    let Some(image) = image else {
        unsafe { libc::sync() };
        log("done: the same install, now on btrfs");
        return Ok(());
    };
    if fs.name == EXT4.name {
        // composefs wants fs-verity.
        live("tune2fs", &["-O", "verity", root])?;
    }
    // A new ESP on the M.2 SSD is made empty; the USB drive's FAT keeps its files.
    let fresh_esp = d.m2.is_some();
    composefs(&image, root, &d.esp, fresh_esp, fs, &label)?;
    if w.target == Target::Usb {
        usb_boot_files(&d.esp)?;
    }
    unsafe { libc::sync() };
    log("done: start Linux from it, and when it works run: sudo ps5-install method convert --finish");
    log("if it does not: sudo ps5-install method convert --rollback, from the other drive's Linux");
    Ok(())
}

/// The install beside the old one, whose /etc changes and /var come along; each step skipped when done.
fn composefs(image: &str, root: &str, esp: &str, fresh_esp: bool, fs: &'static Filesystem, label: &str) -> Res {
    bootc::mount_target(root, fs)?;
    let t = Path::new(TARGET);
    let old_root = t.join(OLD);
    if !old_root.exists() {
        mutable(t)?;
        fs::create_dir(&old_root).map_err(err(&old_root))?;
        for e in new_entries(t)?.into_iter().filter(|e| *e != old_root) {
            let to = old_root.join(e.file_name().unwrap());
            fs::rename(&e, &to).map_err(err(&e))?;
        }
        log(&format!("the old install is in /{OLD} now"));
    }
    let old = old_install(&old_root)?;

    if deployment(t).is_none_or(|d| !d.join("etc").is_dir()) {
        // A run that stopped in bootc install: start that over.
        for e in new_entries(t)? {
            remove(&e)?;
        }
        if fresh_esp {
            bootc::mkfs_esp(esp)?;
        }
        // bootc wants an empty root: directories that are mount points pass.
        let hide: Vec<PathBuf> = [OLD, SAVED].iter().map(|n| t.join(n)).filter(|p| p.is_dir()).collect();
        for h in &hide {
            run("mount", &["-t", "tmpfs", "-o", "size=1M,mode=0700", "tmpfs", &h.to_string_lossy()], 0)?;
        }
        let i = Install { image, part: root, esp: Some(esp), fs, backend: Backend::Composefs, label, args: &[] };
        let d = bootc::deploy(&i);
        for h in &hide {
            let _ = Command::new("umount").arg(h).status();
        }
        d?;
    }
    let dep = deployment(t).ok_or("bootc made no deployment")?;

    let od = old_root.join(&old.deploy);
    carry_etc(&od.join("etc"), &od.join("usr/etc"), &dep.join("etc"))?;

    let old_var = old_root.join("ostree/deploy").join(&old.stateroot).join("var");
    let new_var = t.join("state/os/default/var");
    if old_var.is_dir() {
        if new_var.exists() {
            let image_var = t.join("state/os/default/var.image");
            fs::rename(&new_var, &image_var).map_err(err(&new_var))?;
            fs::remove_dir_all(&image_var).map_err(err(&image_var))?;
        }
        fs::rename(&old_var, &new_var).map_err(err(&old_var))?;
        log("/var: the old install's, moved");
    }
    Ok(())
}

/// The USB drive's FAT is the loader's: bootctl put systemd-boot there, psboot goes back, from the new install.
fn usb_boot_files(fat: &str) -> Res {
    let d = Path::new("/deployment");
    fs::create_dir_all(d).map_err(err(d))?;
    run("bootc", &["install", "mount", &format!("--sysroot={TARGET}"), "--latest", "--read-only", "/deployment"], 0)?;
    let r = (|| {
        let (kdir, stage1) = ps5_install::root::image_boot(d)?;
        log("FAT partition: the new install's kernel and stage-1");
        with_mounted(fat, |m| ps5_install::boot_files(m, &kdir.join("vmlinuz"), &stage1, None))
    })();
    let _ = Command::new("umount").arg(d).status();
    r
}

/// The root mounted, for f, when a conversion left something to undo or delete.
fn with_root(target: Target, f: impl FnOnce(&Path) -> Res) -> Res {
    let root = drive(target)?.root;
    drop(ps5_install::open(&root, "", false)?);
    with_mounted(&root, |m| {
        if !m.join(OLD).is_dir() && !m.join(SAVED).is_dir() {
            return Err(format!("{root} has neither /{OLD} nor {SAVED}: nothing converted"));
        }
        f(m)
    })
}

/// Back to the old install, if there is one; ext4 comes back by btrfs-convert -r, which loses what was
/// written since.
pub fn rollback(target: Target, yes: bool) -> Res {
    with_root(target, |m| {
        let old_root = m.join(OLD);
        if !old_root.is_dir() {
            return Err(format!("no /{OLD}: the install was not moved. ext4 comes back with btrfs-convert -r"));
        }
        let old = old_install(&old_root)?;
        ask(yes, "This deletes the composefs install and puts the old one back.", "ROLLBACK")?;
        let (old_var, new_var) =
            (old_root.join("ostree/deploy").join(&old.stateroot).join("var"), m.join("state/os/default/var"));
        if !old_var.exists() && new_var.is_dir() {
            fs::rename(&new_var, &old_var).map_err(err(&new_var))?;
        }
        mutable(m)?;
        for e in new_entries(m)? {
            remove(&e)?;
        }
        for e in fs::read_dir(&old_root).map_err(err(&old_root))?.flatten() {
            fs::rename(e.path(), m.join(e.file_name())).map_err(err(&e.path()))?;
        }
        fs::remove_dir(&old_root).map_err(err(&old_root))?;
        unsafe { libc::sync() };
        log("the old install is back");
        if m.join(SAVED).is_dir() {
            log("on btrfs; ext4's copy is still in ext2_saved (btrfs-convert -r would bring ext4 back)");
        }
        Ok(())
    })
}

pub fn finish(target: Target, yes: bool) -> Res {
    with_root(target, |m| {
        let old_root = m.join(OLD);
        if old_root.is_dir() {
            if deployment(m).is_none() {
                return Err("no composefs deployment: run convert first".into());
            }
            let vars: Vec<_> = fs::read_dir(old_root.join("ostree/deploy"))
                .into_iter()
                .flatten()
                .flatten()
                .map(|s| s.path().join("var"))
                .filter(|v| v.is_dir())
                .collect();
            if let Some(v) = vars.first() {
                return Err(format!("{} is still there: run convert again to move /var", v.display()));
            }
        }
        ask(yes, "This deletes the old install and ext4's copy, where there are, for good.", "DELETE")?;
        if old_root.is_dir() {
            for s in fs::read_dir(old_root.join("ostree/deploy")).into_iter().flatten().flatten() {
                for d in fs::read_dir(s.path().join("deploy")).into_iter().flatten().flatten() {
                    mutable(&d.path())?;
                }
            }
            mutable(&old_root)?;
            fs::remove_dir_all(&old_root).map_err(err(&old_root))?;
        }
        if m.join(SAVED).is_dir() {
            run("btrfs", &["subvolume", "delete", &m.join(SAVED).to_string_lossy()], 0)?;
        }
        log("the old install and ext4's copy are gone");
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn etc() {
        let d = std::env::temp_dir().join(format!("ps5-convert-etc-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        let (old, base) = (d.join("etc"), d.join("usr/etc"));
        for root in [&old, &base] {
            fs::create_dir_all(root.join("a/b")).unwrap();
            fs::write(root.join("same"), "x").unwrap();
            fs::write(root.join("a/b/same"), "x").unwrap();
            std::os::unix::fs::symlink("same", root.join("link")).unwrap();
        }
        fs::write(old.join("changed"), "new").unwrap();
        fs::write(base.join("changed"), "old").unwrap();
        fs::write(old.join("a/added"), "").unwrap();
        fs::create_dir(old.join("newdir")).unwrap();
        fs::write(old.join("newdir/f"), "").unwrap();
        fs::write(base.join("a/b/gone"), "").unwrap();
        fs::create_dir(base.join("gonedir")).unwrap();
        let (copy, delete) = etc_changes(&old, &base).unwrap();
        let s = |v: Vec<PathBuf>| {
            let mut v: Vec<String> = v.into_iter().map(|p| p.display().to_string()).collect();
            v.sort();
            v
        };
        assert_eq!(s(copy), ["a/added", "changed", "newdir"]);
        assert_eq!(s(delete), ["a/b/gone", "gonedir"]);
        fs::remove_dir_all(&d).unwrap();
    }
}
