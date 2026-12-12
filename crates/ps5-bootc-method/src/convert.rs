//! A root converted in place, on the M.2 SSD or the USB drive: ext4 to btrfs (btrfs-convert), ostree to composefs
//! (an ESP after the M.2 SSD's root if it has none, the image installed beside the old install, whose /var and
//! changes to /etc come along), or both. The old install stays in /ps5-ostree, ext4's copy in ext2_saved, until
//! `--finish`. Runs in the runtime, which has the tools.
use crate::bootc::{self, Install, live};
use ps5_install::m2::{self, disk_path, layout, open_disk, part};
use ps5_install::runtime::TARGET;
use ps5_install::{Res, ask, log, ok, out, run, wait_for, with_mounted, with_mounted_as};
use ps5_platform::backend::Backend;
use ps5_platform::filesystem::{EXT4, Filesystem};
use ps5_platform::origin::image_ref;
use ps5_platform::probe::probe;
use ps5_platform::root::{EFI_MOUNT, M2_ESP, M2_ROOT, USB_FAT, USB_ROOT};
use ps5_platform::{dev_name, gpt, part_path};
use std::fs::{self, File};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};
use std::process::Command;

const SAVED: &str = "ext2_saved";
/// Top-level entries that are not the new install's.
const KEEP: [&str; 4] = ["ps5-ostree", "ps5-composefs", SAVED, "lost+found"];

/// Where the old install waits while the new one is tried.
fn old_dir(b: Backend) -> &'static str {
    match b {
        Backend::Ostree => "ps5-ostree",
        Backend::Composefs => "ps5-composefs",
    }
}

fn other(b: Backend) -> Backend {
    match b {
        Backend::Ostree => Backend::Composefs,
        Backend::Composefs => Backend::Ostree,
    }
}

/// The old install's default deployment.
struct Old {
    /// Relative to its root: ostree/deploy/<stateroot>/deploy/<checksum>.<serial>, or state/deploy/<id>.
    deploy: PathBuf,
    /// Its /var, relative to its root.
    var: PathBuf,
    image: Option<String>,
    options: String,
    packages: String,
}

fn err(p: &Path) -> impl Fn(io::Error) -> String + '_ {
    move |e| format!("{}: {e}", p.display())
}

fn old_install(root: &Path, b: Backend) -> Res<Old> {
    match b {
        Backend::Ostree => ostree_install(root),
        Backend::Composefs => composefs_install(root),
    }
}

/// The highest version BLS entry's deployment, as ostree boots by default.
fn ostree_install(root: &Path) -> Res<Old> {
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
    let var = Path::new("ostree/deploy").join(stateroot).join("var");
    Ok(Old { deploy, var, image: image_ref(&origin), options, packages })
}

/// The newest deployment in state/deploy (its entries are on the ESP).
fn composefs_install(root: &Path) -> Res<Old> {
    let dir = root.join("state/deploy");
    let mut best: Option<(std::time::SystemTime, String)> = None;
    for e in fs::read_dir(&dir).map_err(err(&dir))?.flatten().filter(|e| e.path().is_dir()) {
        let id = e.file_name().to_string_lossy().into_owned();
        let t = e.metadata().and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH);
        if best.as_ref().is_none_or(|b| t > b.0) {
            best = Some((t, id));
        }
    }
    let id = best.ok_or_else(|| format!("no deployment in {}", dir.display()))?.1;
    let deploy = Path::new("state/deploy").join(&id);
    let origin = fs::read_to_string(root.join(&deploy).join(format!("{id}.origin"))).unwrap_or_default();
    // composefs writes `key = value`.
    let origin: String = origin
        .lines()
        .map(|l| match l.split_once('=') {
            Some((k, v)) => format!("{}={}\n", k.trim(), v.trim()),
            None => format!("{l}\n"),
        })
        .collect();
    let var = PathBuf::from("state/os/default/var");
    Ok(Old { deploy, var, image: image_ref(&origin), options: String::new(), packages: String::new() })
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

/// chattr -i.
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

fn subdirs(d: PathBuf) -> impl Iterator<Item = PathBuf> {
    fs::read_dir(d).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.is_dir())
}

/// root's ostree/deploy/<stateroot>/deploy/<deployment>.
fn ostree_deployments(root: &Path) -> impl Iterator<Item = PathBuf> {
    subdirs(root.join("ostree/deploy")).flat_map(|s| subdirs(s.join("deploy")))
}

/// chattr -i on root and its ostree deployments, which ostree makes immutable.
fn unlock_ostree(root: &Path) -> Res {
    mutable(root)?;
    ostree_deployments(root).try_for_each(|d| mutable(&d))
}

/// The new install's deployment, if bootc got that far: in state/deploy, or ostree/deploy/<stateroot>/deploy.
fn deployment(root: &Path, b: Backend) -> Option<PathBuf> {
    match b {
        Backend::Composefs => subdirs(root.join("state/deploy")).next(),
        Backend::Ostree => ostree_deployments(root).next(),
    }
}

/// The new install's /var, beside its deployment dep.
fn var_of(root: &Path, dep: &Path, b: Backend) -> PathBuf {
    match b {
        Backend::Composefs => root.join("state/os/default/var"),
        // ostree/deploy/<stateroot>/deploy/<deployment>
        Backend::Ostree => dep.parent().and_then(Path::parent).unwrap_or(root).join("var"),
    }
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

/// The root's backend, and the old install's when a conversion is half way (it waits in [`old_dir`]).
fn backend_of(root: &str) -> Res<(Backend, Option<Backend>)> {
    let mut r = Err(format!("{root} holds neither an ostree nor a composefs install"));
    with_mounted_as(root, &["-o", "ro"], |m| {
        let half = Backend::ALL.into_iter().find(|&b| m.join(old_dir(b)).is_dir());
        r = match (half, m.join("ostree/deploy").is_dir(), m.join("state/deploy").is_dir()) {
            (Some(b), _, _) => Ok((b, Some(b))),
            (_, true, _) => Ok((Backend::Ostree, None)),
            (_, _, true) => Ok((Backend::Composefs, None)),
            _ => return Ok(()),
        };
        Ok(())
    })?;
    r
}

/// What the root has now.
struct Now {
    fs: &'static str,
    /// Its install's backend; half way, the old install's.
    backend: Backend,
    /// Half way to the other backend: the old install waits in [`old_dir`].
    half_way: bool,
    /// btrfs-convert's copy of the ext4 it was.
    saved: bool,
    /// An ESP for composefs: the M.2 SSD's, the USB drive's FAT.
    esp: bool,
}

#[derive(Debug, PartialEq)]
enum FsStep {
    /// btrfs-convert.
    ToBtrfs,
    /// btrfs-convert -r: the ext4 in ext2_saved, without what was written since.
    BackToExt4,
}

#[derive(Debug, PartialEq)]
struct Plan {
    fs: Option<FsStep>,
    /// The backend to install beside the old install.
    backend: Option<Backend>,
    /// The root gives its last GiB for an ESP.
    shrink: bool,
}

/// Whether fs on backend is in reach of now in place, and how.
fn plan(now: &Now, fs: &str, backend: Backend) -> Res<Plan> {
    let (from, to) = (now.fs, fs);
    if now.half_way && backend == now.backend {
        return Err(format!(
            "the root is half way from {} to {}: --rollback goes back, or convert to {1} again",
            now.backend.name(),
            other(now.backend).name()
        ));
    }
    let fs = match (from, to) {
        _ if from == to => None,
        ("ext4", "btrfs") => Some(FsStep::ToBtrfs),
        ("btrfs", "ext4") if !now.saved => {
            return Err(format!(
                "btrfs -> ext4: only back to the ext4 btrfs-convert kept in {SAVED}, and there is none"
            ));
        }
        ("btrfs", "ext4") if now.half_way || backend != now.backend => {
            return Err("btrfs -> ext4: only on its own, the install as it was (--rollback first)".into());
        }
        ("btrfs", "ext4") => Some(FsStep::BackToExt4),
        _ => return Err(format!("{from} -> {to}: not in place (ext4 -> btrfs, and btrfs back to the ext4 it was)")),
    };
    let to_backend = (backend != now.backend || now.half_way).then_some(backend);
    if fs.is_none() && to_backend.is_none() {
        return Err(format!("the root is {from} on {} already: nothing to convert", now.backend.name()));
    }
    let shrink = to_backend == Some(Backend::Composefs) && !now.esp;
    if shrink && from != "ext4" && from != "btrfs" {
        return Err(format!("{from} cannot shrink for the ESP the composefs backend needs"));
    }
    if shrink && from == "btrfs" && now.saved {
        // Shrinking moves btrfs's data, ext4's copy in it included.
        return Err(format!("btrfs cannot shrink for the ESP while {SAVED} is kept: --finish the earlier conversion"));
    }
    Ok(Plan { fs, backend: to_backend, shrink })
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
    let (backend_now, half) = backend_of(root)?;
    let mut saved = false;
    with_mounted_as(root, &["-o", "ro"], |m| {
        saved = m.join(SAVED).is_dir();
        Ok(())
    })?;
    let esp = !matches!(d.m2, Some((_, false)));
    let now = Now { fs: fs_now.name, backend: backend_now, half_way: half.is_some(), saved, esp };
    let fs = w.fs.unwrap_or(fs_now);
    let backend = w.backend.unwrap_or(if half.is_some() { other(backend_now) } else { backend_now });
    let p = plan(&now, fs.name, backend).map_err(|e| format!("{root}: {e}"))?;
    let shrink = match d.m2 {
        Some(((_, start, end, _), false)) if p.shrink => Some(end - start + 1),
        _ => None,
    };
    let image = match p.backend {
        Some(_) => {
            let mut old = None;
            with_mounted_as(root, &["-o", "ro"], |m| {
                let at = if half.is_some() { m.join(old_dir(backend_now)) } else { m.to_path_buf() };
                old = Some(old_install(&at, backend_now)?);
                Ok(())
            })?;
            let old = old.unwrap();
            let image = w.image.clone().or(old.image.clone()).ok_or("name the image to install")?;
            log(&format!("old install: /{} of {image}", old.deploy.display()));
            if !old.options.is_empty() {
                log(&format!("its arguments: {}", old.options));
            }
            if !old.packages.is_empty() {
                log(&format!("NOT carried over, the old install's package changes: {}", old.packages));
            }
            log("NOT carried over: kernel arguments added by hand (the image's own come anew)");
            Some(image)
        }
        None => None,
    };
    let mut what = vec![];
    if let Some(s) = shrink {
        what.push(format!("shrinks {root} to {} MiB for an ESP on {}", s >> 11, d.esp));
    }
    match p.fs {
        Some(FsStep::ToBtrfs) => what.push(format!("makes {root} btrfs (ext4's copy stays in {SAVED} until --finish)")),
        Some(FsStep::BackToExt4) => {
            what.push(format!("puts back the ext4 in {SAVED} on {root}, LOSING what was written since btrfs-convert"))
        }
        None => {}
    }
    if let (Some(i), Some(b)) = (&image, p.backend) {
        let old = old_dir(backend_now);
        what.push(format!("installs {i} on {} beside the old install, which stays in /{old} until --finish", b.name()));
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
    match p.fs {
        Some(FsStep::ToBtrfs) => {
            log(&format!("converting {root} to btrfs; ext4's copy stays in {SAVED} until --finish"));
            live("btrfs-convert", &["-L", root])?;
        }
        Some(FsStep::BackToExt4) => {
            log(&format!("putting back {root}'s ext4 from {SAVED}"));
            live("btrfs-convert", &["-r", root])?;
        }
        None => {}
    }
    ok("udevadm", &["settle", "--timeout=10"]);
    let (Some(image), Some(to)) = (image, p.backend) else {
        unsafe { libc::sync() };
        log(&format!("done: the same install, now on {}", fs.name));
        return Ok(());
    };
    if to == Backend::Composefs && fs.name == EXT4.name {
        // composefs wants fs-verity.
        live("tune2fs", &["-O", "verity", root])?;
    }
    let b = Beside { image: &image, root, esp: &d.esp, fs, label: &label, from: backend_now, to };
    // A new ESP on the M.2 SSD is made empty; the USB drive's FAT keeps its files.
    beside(&b, d.m2.is_some())?;
    if w.target == Target::Usb && to == Backend::Composefs {
        usb_boot_files(&d.esp)?;
    }
    unsafe { libc::sync() };
    let t = if w.target == Target::M2 { "m2" } else { "usb" };
    log(&format!("done: start Linux from it; when it works: sudo ps5-install method convert --target {t} --finish"));
    log(&format!("if it does not: sudo ps5-install method convert --target {t} --rollback, from the other drive"));
    Ok(())
}

struct Beside<'a> {
    image: &'a str,
    root: &'a str,
    esp: &'a str,
    fs: &'static Filesystem,
    label: &'a str,
    from: Backend,
    to: Backend,
}

/// The install beside the old one, whose /etc changes and /var come along; each step skipped when done.
fn beside(b: &Beside, fresh_esp: bool) -> Res {
    bootc::mount_target(b.root, b.fs)?;
    let t = Path::new(TARGET);
    let old_name = old_dir(b.from);
    let old_root = t.join(old_name);
    if !old_root.exists() {
        mutable(t)?;
        fs::create_dir(&old_root).map_err(err(&old_root))?;
        for e in new_entries(t)? {
            let to = old_root.join(e.file_name().unwrap());
            fs::rename(&e, &to).map_err(err(&e))?;
        }
        log(&format!("the old install is in /{old_name} now"));
    }
    let old = old_install(&old_root, b.from)?;

    if deployment(t, b.to).is_none_or(|d| !d.join("etc").is_dir()) {
        // A run that stopped in bootc install: start that over.
        unlock_ostree(t)?;
        for e in new_entries(t)? {
            remove(&e)?;
        }
        if fresh_esp && b.to == Backend::Composefs {
            bootc::mkfs_esp(b.esp)?;
        }
        // bootc wants an empty root: directories that are mount points pass.
        let hide: Vec<PathBuf> = KEEP.iter().map(|n| t.join(n)).filter(|p| p.is_dir()).collect();
        for h in &hide {
            run("mount", &["-t", "tmpfs", "-o", "size=1M,mode=0700", "tmpfs", &h.to_string_lossy()], 0)?;
        }
        let i = Install {
            image: b.image,
            part: b.root,
            esp: Some(b.esp),
            fs: b.fs,
            backend: b.to,
            label: b.label,
            args: &[],
        };
        let d = bootc::deploy(&i);
        for h in &hide {
            let _ = Command::new("umount").arg(h).status();
        }
        d?;
        // bootc leaves it read-only.
        run("mount", &["-o", "remount,rw", TARGET], 0)?;
        if b.to == Backend::Ostree {
            // boot-efi.mount's mount point, as in the disk images.
            fs::create_dir_all(t.join(EFI_MOUNT)).map_err(|e| format!("{EFI_MOUNT}: {e}"))?;
        }
    }
    let dep = deployment(t, b.to).ok_or("bootc made no deployment")?;

    let od = old_root.join(&old.deploy);
    // What /etc changed against: ostree keeps it in /usr/etc; composefs's is in its image, which is the new
    // deployment's when both are the same image.
    let base = match b.from {
        Backend::Ostree => od.join("usr/etc"),
        Backend::Composefs => {
            log(
                "/etc: changes against the new install's image; a newer image than the old install's counts its own changes too",
            );
            dep.join("usr/etc")
        }
    };
    carry_etc(&od.join("etc"), &base, &dep.join("etc"))?;

    let old_var = old_root.join(&old.var);
    let new_var = var_of(t, &dep, b.to);
    if old_var.is_dir() {
        if new_var.exists() {
            let image_var = new_var.with_file_name("var.image");
            fs::rename(&new_var, &image_var).map_err(err(&new_var))?;
            mutable(&image_var)?;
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
        let efi = ps5_install::root::image_psboot(d)?;
        log("FAT partition: the new install's psboot");
        with_mounted(fat, |m| ps5_install::shipped_boot_files(m, &efi))
    })();
    let _ = Command::new("umount").arg(d).status();
    r
}

/// The root mounted, for f, with the backend whose old install waits there, if any.
fn with_root(target: Target, f: impl FnOnce(&Path, Option<Backend>) -> Res) -> Res {
    let root = drive(target)?.root;
    drop(ps5_install::open(&root, "", false)?);
    with_mounted(&root, |m| {
        let half = Backend::ALL.into_iter().find(|&b| m.join(old_dir(b)).is_dir());
        if half.is_none() && !m.join(SAVED).is_dir() {
            return Err(format!("{root} has no old install and no {SAVED}: nothing converted"));
        }
        f(m, half)
    })
}

/// Back to the old install; the file system stays (btrfs -> ext4 is a convert of its own).
pub fn rollback(target: Target, yes: bool) -> Res {
    let esp = drive(target)?.esp;
    let mut dropped = None;
    with_root(target, |m, half| {
        let Some(from) = half else {
            return Err("no old install waits there: --filesystem ext4 brings back ext4".into());
        };
        let old_root = m.join(old_dir(from));
        let old = old_install(&old_root, from)?;
        let to = other(from);
        dropped = Some(to);
        ask(
            yes,
            &format!("This deletes the {} install and puts the old {} one back.", to.name(), from.name()),
            "ROLLBACK",
        )?;
        put_back(m, from, &old)?;
        unsafe { libc::sync() };
        log(&format!("the old {} install is back", from.name()));
        Ok(())
    })?;
    if dropped == Some(Backend::Composefs) {
        drop_composefs_boot(&esp)?;
    }
    Ok(())
}

/// The new install deleted, and old, from's install waiting in [`old_dir`], moved back with its /var.
fn put_back(m: &Path, from: Backend, old: &Old) -> Res {
    let (old_root, to) = (m.join(old_dir(from)), other(from));
    let old_var = old_root.join(&old.var);
    if let Some(dep) = deployment(m, to) {
        let new_var = var_of(m, &dep, to);
        if !old_var.exists() && new_var.is_dir() {
            fs::rename(&new_var, &old_var).map_err(err(&new_var))?;
        }
    }
    unlock_ostree(m)?;
    for e in new_entries(m)? {
        remove(&e)?;
    }
    for e in fs::read_dir(&old_root).map_err(err(&old_root))?.flatten() {
        fs::rename(e.path(), m.join(e.file_name())).map_err(err(&e.path()))?;
    }
    fs::remove_dir(&old_root).map_err(err(&old_root))
}

pub fn finish(target: Target, yes: bool) -> Res {
    let esp = drive(target)?.esp;
    let mut from = None;
    with_root(target, |m, half| {
        from = half;
        if let Some(from) = half {
            let old_root = m.join(old_dir(from));
            if deployment(m, other(from)).is_none() {
                return Err(format!("no {} deployment: run convert first", other(from).name()));
            }
            let old = old_install(&old_root, from)?;
            if old_root.join(&old.var).is_dir() {
                return Err(format!("{} is still there: run convert again to move /var", old.var.display()));
            }
        }
        ask(yes, "This deletes the old install and ext4's copy, where there are, for good.", "DELETE")?;
        if let Some(from) = half {
            let old_root = m.join(old_dir(from));
            unlock_ostree(&old_root)?;
            fs::remove_dir_all(&old_root).map_err(err(&old_root))?;
        }
        if m.join(SAVED).is_dir() {
            run("btrfs", &["subvolume", "delete", &m.join(SAVED).to_string_lossy()], 0)?;
        }
        log("the old install and ext4's copy are gone");
        Ok(())
    })?;
    if from == Some(Backend::Composefs) {
        drop_composefs_boot(&esp)?;
    }
    Ok(())
}

/// An entry's linux or initrd file, if it stays inside the ESP at m.
fn esp_file(m: &Path, f: &str) -> Option<PathBuf> {
    let rel = Path::new(f.trim().trim_start_matches('/'));
    rel.components().all(|c| matches!(c, Component::Normal(_) | Component::CurDir)).then(|| m.join(rel))
}

/// The composefs install's entries on the ESP and the kernels they name; the root's own entries are the
/// ones booted now.
fn drop_composefs_boot(esp: &str) -> Res {
    with_mounted(esp, |m| {
        for e in fs::read_dir(m.join("loader/entries")).into_iter().flatten().flatten() {
            let text = fs::read_to_string(e.path()).unwrap_or_default();
            let composefs = |w: &str| w.starts_with("composefs=") || w.starts_with("composefs.digest=");
            if !text.lines().any(|l| l.strip_prefix("options ").is_some_and(|o| o.split_whitespace().any(composefs))) {
                continue;
            }
            for l in text.lines() {
                let Some(("linux" | "initrd", f)) = l.split_once(char::is_whitespace) else { continue };
                if let Some(f) = esp_file(m, f).filter(|f| f.is_file()) {
                    remove(&f)?;
                    // Its directory, when that held only its kernel.
                    if let Some(d) = f.parent().filter(|d| *d != m) {
                        let _ = fs::remove_dir(d);
                    }
                }
            }
            remove(&e.path())?;
        }
        for e in fs::read_dir(m.join("EFI/Linux")).into_iter().flatten().flatten() {
            if e.file_name().to_string_lossy().starts_with("bootc_composefs-") {
                remove(&e.path())?;
            }
        }
        log(&format!("{esp}: the composefs install's kernels and entries are gone"));
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plans() {
        use Backend::{Composefs, Ostree};
        let now = |fs, backend, half_way, saved, esp| Now { fs, backend, half_way, saved, esp };
        let ok = |fs, backend, shrink| Ok(Plan { fs, backend, shrink });
        let ext4_ostree = now("ext4", Ostree, false, false, false);
        assert_eq!(plan(&ext4_ostree, "btrfs", Composefs), ok(Some(FsStep::ToBtrfs), Some(Composefs), true));
        assert_eq!(plan(&ext4_ostree, "btrfs", Ostree), ok(Some(FsStep::ToBtrfs), None, false));
        assert_eq!(plan(&ext4_ostree, "ext4", Composefs), ok(None, Some(Composefs), true));
        assert!(plan(&ext4_ostree, "ext4", Ostree).unwrap_err().contains("nothing to convert"));
        assert!(plan(&ext4_ostree, "xfs", Ostree).unwrap_err().contains("not in place"));
        let xfs = now("xfs", Ostree, false, false, false);
        assert!(plan(&xfs, "xfs", Composefs).unwrap_err().contains("cannot shrink"));
        let converted = now("btrfs", Ostree, false, true, false);
        assert!(plan(&converted, "btrfs", Composefs).unwrap_err().contains("--finish"));
        assert_eq!(plan(&Now { saved: false, ..converted }, "btrfs", Composefs), ok(None, Some(Composefs), true));
        assert_eq!(plan(&Now { esp: true, ..xfs }, "xfs", Composefs), ok(None, Some(Composefs), false));
        let btrfs = now("btrfs", Ostree, false, true, true);
        assert_eq!(plan(&btrfs, "ext4", Ostree), ok(Some(FsStep::BackToExt4), None, false));
        assert!(plan(&btrfs, "ext4", Composefs).unwrap_err().contains("only on its own"));
        assert!(plan(&Now { saved: false, ..btrfs }, "ext4", Ostree).unwrap_err().contains("there is none"));
        let half = now("btrfs", Ostree, true, true, true);
        assert_eq!(plan(&half, "btrfs", Composefs), ok(None, Some(Composefs), false));
        assert!(plan(&half, "btrfs", Ostree).unwrap_err().contains("half way"));
        let cfs = now("btrfs", Composefs, false, false, true);
        assert_eq!(plan(&cfs, "btrfs", Ostree), ok(None, Some(Ostree), false));
        assert!(plan(&cfs, "ext4", Ostree).unwrap_err().contains("there is none"));
        let cfs_saved = now("btrfs", Composefs, false, true, true);
        assert!(plan(&cfs_saved, "ext4", Ostree).unwrap_err().contains("only on its own"));
        assert_eq!(plan(&cfs_saved, "ext4", Composefs), ok(Some(FsStep::BackToExt4), None, false));
    }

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

    #[test]
    fn esp_files() {
        let m = Path::new("/mnt");
        assert_eq!(esp_file(m, " /EFI/Linux/a/vmlinuz "), Some(m.join("EFI/Linux/a/vmlinuz")));
        assert_eq!(esp_file(m, "./initrd"), Some(m.join("initrd")));
        assert_eq!(esp_file(m, "/../etc/shadow"), None);
        assert_eq!(esp_file(m, "EFI/../../etc/shadow"), None);
    }

    #[test]
    fn rollback_from_ostree() {
        let m = std::env::temp_dir().join(format!("ps5-convert-rollback-{}", std::process::id()));
        let _ = fs::remove_dir_all(&m);
        let old = m.join("ps5-composefs");
        fs::create_dir_all(old.join("state/deploy/abc")).unwrap();
        fs::create_dir_all(old.join("state/os/default")).unwrap();
        fs::create_dir_all(old.join("composefs")).unwrap();
        let dep = m.join("ostree/deploy/default/deploy/123.0");
        fs::create_dir_all(dep.join("etc")).unwrap();
        fs::write(dep.with_extension("0.origin"), "").unwrap();
        fs::create_dir_all(m.join("ostree/deploy/default/var/home")).unwrap();
        fs::create_dir_all(m.join("boot/loader/entries")).unwrap();
        fs::create_dir(m.join("lost+found")).unwrap();
        assert_eq!(ostree_deployments(&m).collect::<Vec<_>>(), [dep]);

        let o = old_install(&old, Backend::Composefs).unwrap();
        put_back(&m, Backend::Composefs, &o).unwrap();
        let mut top: Vec<_> = fs::read_dir(&m).unwrap().map(|e| e.unwrap().file_name()).collect();
        top.sort();
        assert_eq!(top, ["composefs", "lost+found", "state"]);
        assert!(m.join("state/deploy/abc").is_dir() && m.join("state/os/default/var/home").is_dir());
        fs::remove_dir_all(&m).unwrap();
    }
}
