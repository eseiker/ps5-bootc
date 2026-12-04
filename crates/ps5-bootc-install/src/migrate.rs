//! An M.2 SSD install of ext4 on ostree to btrfs on composefs, in place:
//! btrfs-convert, an ESP after the root, the image installed beside the old
//! install, whose /var and changes to /etc come along. The old install stays
//! in /ps5-ostree, ext4's copy in ext2_saved, until `--finish`.
use crate::bootc::{self, inside, inside_code};
use crate::m2::{self, Part, disk_path, layout, open_disk, write_table};
use crate::root::Root;
use crate::{Res, ask, log, out, run, wait_for, with_mounted, with_mounted_as};
use ps5_bootc_common::gpt;
use ps5_bootc_common::probe::probe;
use ps5_bootc_common::root::{M2_ESP, M2_ROOT};
use std::fs::{self, File};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{FileExt, MetadataExt};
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

fn part(n: u32) -> String {
    format!("{}p{n}", disk_path())
}

fn is_btrfs(part: &str) -> bool {
    let mut magic = [0; 8];
    File::open(part).and_then(|f| f.read_exact_at(&mut magic, 0x10040)).is_ok() && &magic == b"_BHRfS_M"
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

/// The image an ostree origin follows, without ostree's transport.
fn image_ref(origin: &str) -> Option<String> {
    let v = origin.lines().find_map(|l| l.trim().strip_prefix("container-image-reference="))?.trim();
    if let Some((_, r)) = v.split_once("docker://") {
        return Some(r.to_string());
    }
    let v = v
        .strip_prefix("ostree-unverified-registry:")
        .or_else(|| v.strip_prefix("ostree-unverified-image:registry:"))
        .or_else(|| v.strip_prefix("ostree-remote-registry:").and_then(|r| r.split_once(':').map(|x| x.1)))
        .or_else(|| v.strip_prefix("ostree-image-signed:registry:"))
        .unwrap_or(v);
    (!v.starts_with("ostree-") && !v.is_empty()).then(|| v.to_string())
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

/// Gives new, a fresh deployment's /etc, what old changed against base.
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
    let disk = disk_path();
    crate::ok("udevadm", &["settle", "--timeout=10"]);
    let name = fs::canonicalize(&disk).map_err(|e| format!("{disk}: {e}"))?;
    let name = name.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let now = |n: u32| -> Option<(u64, u64)> {
        let p = format!("/sys/class/block/{name}p{n}");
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
            Some((s, _)) if s == first => call(3),
            Some(_) => {
                call(2);
                call(1)
            }
            None => call(1),
        };
        if r != 0 || !wait_for(10, || now(n) == Some(want) && Path::new(&part(n)).exists()) {
            return Err(format!(
                "the kernel did not take partition {n} as LBA {first}..{last}: {}; boot again and run migrate again",
                io::Error::last_os_error()
            ));
        }
    }
    Ok(())
}

/// The disk GUID of the PS5 GPT header.
fn disk_guid() -> Res<[u8; 16]> {
    let disk = disk_path();
    let mut h = [0; 512];
    File::open(&disk)
        .and_then(|f| f.read_exact_at(&mut h, gpt::PS5_HEADER_LBA * 512))
        .map_err(|e| format!("{disk}: {e}"))?;
    Ok(h[56..72].try_into().unwrap())
}

pub fn start(image: Option<&str>, yes: bool, r: &Root) -> Res {
    let disk = disk_path();
    let (d, last_lba) = open_disk(false)?;
    drop(d);
    let table = gpt::ps5_table(Path::new(&disk), 512).ok_or_else(|| format!("{disk} has no PS5 M.2 GPT"))?;
    let p1 = table.iter().find(|e| e.n == 1 && e.name == M2_ROOT).ok_or_else(|| format!("{disk} has no {M2_ROOT}"))?;
    let has_esp = table.iter().any(|e| e.n == 2 && e.kind == gpt::ESP && e.name == M2_ESP);
    let (start, end, esp_end) = layout(last_lba);
    if p1.first_lba != start || (!has_esp && p1.last_lba < end) || table.iter().any(|e| e.n > 2) {
        return Err(format!("{disk}'s partitions are not as ps5-bootc-install init makes them"));
    }
    let (root, esp) = (part(1), part(2));
    let btrfs = is_btrfs(&root);
    let label = probe(Path::new(&root)).map(|f| f.label).filter(|l| !l.is_empty()).unwrap_or(r.label.clone());
    let r = Root::new("btrfs", &label, "composefs", Some(r.runtime.clone()))?;

    if !btrfs {
        if probe(Path::new(&root)).is_none_or(|f| f.kind != "ext4") {
            return Err(format!("{root} is neither ext4 nor btrfs"));
        }
        let mut old = None;
        with_mounted_as(&root, &["-o", "ro"], |m| {
            old = Some(old_install(m)?);
            Ok(())
        })?;
        let old = old.unwrap();
        let image = image.map(str::to_string).or(old.image.clone()).ok_or("name the image to install")?;
        log(&format!("old install: /{} of {image}", old.deploy.display()));
        log(&format!("its arguments: {}", old.options));
        if !old.packages.is_empty() {
            log(&format!("NOT carried over, the old install's package changes: {}", old.packages));
        }
        log("NOT carried over: kernel arguments added by hand (above; the image's own come anew)");
        log(&format!("{root}: ext4 -> btrfs, LBA {start}..{end}; {esp}: the ESP {M2_ESP}, LBA {}..{esp_end}", end + 1));
        ask(
            yes,
            &format!(
                "This shrinks {root} by 1 GiB, makes it btrfs and installs {image} on composefs beside the old install."
            ),
            "MIGRATE",
        )?;
        return bootc::with_runtime(&r.runtime, |rt| {
            if !has_esp {
                let sectors = end - start + 1;
                inside_code(rt, "e2fsck", &["-f", "-y", &root])?;
                inside(rt, "e2fsck", &["-f", "-n", &root])?;
                log(&format!("shrinking {root}'s ext4 to {} MiB", sectors >> 11));
                inside(rt, "resize2fs", &[&root, &format!("{}K", sectors / 2)])?;
                let (d, _) = open_disk(true)?;
                let kind: [u8; 16] = gpt::guid_bytes(&p1.kind);
                let parts = [
                    Part { kind, guid: gpt::guid_bytes(&p1.uuid), first: start, last: end, name: M2_ROOT },
                    Part {
                        kind: gpt::guid_bytes(gpt::ESP),
                        guid: m2::guid()?,
                        first: end + 1,
                        last: esp_end,
                        name: M2_ESP,
                    },
                ];
                log(&format!("adding {esp}, the ESP"));
                write_table(&d, last_lba, &parts, disk_guid()?)?;
                drop(d);
            }
            kernel_parts(&[(1, start, end), (2, end + 1, esp_end)])?;
            log(&format!("converting {root} to btrfs; ext4's copy stays in {SAVED} until --finish"));
            inside(rt, "btrfs-convert", &["-L", &root])?;
            crate::ok("udevadm", &["settle", "--timeout=10"]);
            migrate(rt, Some(&image), &root, &esp, &r)
        });
    }

    if !has_esp {
        return Err(format!("{root} is btrfs but {disk} has no ESP"));
    }
    kernel_parts(&[(1, start, end), (2, end + 1, esp_end)])?;
    log(&format!("{root} is btrfs already: going on from where the last run stopped"));
    ask(yes, &format!("This installs on composefs beside the old install on {root}."), "MIGRATE")?;
    bootc::with_runtime(&r.runtime, |rt| migrate(rt, image, &root, &esp, &r))
}

/// The steps after btrfs-convert, in the runtime rt; each skipped when done.
fn migrate(rt: &Path, image: Option<&str>, root: &str, esp: &str, r: &Root) -> Res {
    let t = bootc::mount_target(rt, root, "btrfs")?;
    let old_root = t.join(OLD);
    if !old_root.exists() {
        mutable(&t)?;
        fs::create_dir(&old_root).map_err(err(&old_root))?;
        for e in new_entries(&t)?.into_iter().filter(|e| *e != old_root) {
            let to = old_root.join(e.file_name().unwrap());
            fs::rename(&e, &to).map_err(err(&e))?;
        }
        log(&format!("the old install is in /{OLD} now"));
    }
    let old = old_install(&old_root)?;
    let image = image.map(str::to_string).or(old.image.clone()).ok_or("name the image to install")?;

    if deployment(&t).is_none_or(|d| !d.join("etc").is_dir()) {
        // A run that stopped in bootc install: start that over.
        for e in new_entries(&t)? {
            remove(&e)?;
        }
        bootc::mkfs_esp(rt, esp)?;
        // bootc wants an empty root: directories that are mount points pass.
        let hide: Vec<PathBuf> = [OLD, SAVED].iter().map(|n| t.join(n)).filter(|p| p.is_dir()).collect();
        for h in &hide {
            run("mount", &["-t", "tmpfs", "-o", "size=1M,mode=0700", "tmpfs", &h.to_string_lossy()], 0)?;
        }
        let d = bootc::deploy(rt, &image, root, r, |_| Ok(()));
        for h in &hide {
            let _ = Command::new("umount").arg(h).status();
        }
        d?;
    }
    let dep = deployment(&t).ok_or("bootc made no deployment")?;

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
    unsafe { libc::sync() };
    log("done. Run the ps5-bootc payload's \"Keep the Linux on the M.2 SSD\" once in PS5 OS, so");
    log("/data has the current psboot, take the USB drive out and start Linux. When it works:");
    log("  sudo ps5-bootc-install migrate --finish");
    log("If it does not, boot from the USB drive and run: sudo ps5-bootc-install migrate --rollback");
    Ok(())
}

/// The SSD's root mounted (again, if it is the running system's), for f.
fn with_root(f: impl FnOnce(&Path) -> Res) -> Res {
    let root = part(1);
    if !is_btrfs(&root) {
        return Err(format!("{root} is not btrfs: nothing migrated"));
    }
    with_mounted(&root, |m| {
        if !m.join(OLD).is_dir() {
            return Err(format!("{root} has no /{OLD}: no old install there"));
        }
        f(m)
    })
}

pub fn rollback(yes: bool) -> Res {
    with_root(|m| {
        let old_root = m.join(OLD);
        let old = old_install(&old_root)?;
        ask(yes, &format!("This deletes the composefs install on {} and puts the old one back.", part(1)), "ROLLBACK")?;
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
        log("the old install is back, on btrfs; ext4's copy is still in ext2_saved");
        log(&format!("(btrfs-convert -r {} would bring ext4 back)", part(1)));
        Ok(())
    })
}

pub fn finish(yes: bool) -> Res {
    with_root(|m| {
        let old_root = m.join(OLD);
        if deployment(m).is_none() {
            return Err("no composefs deployment: run migrate first".into());
        }
        let vars: Vec<_> = fs::read_dir(old_root.join("ostree/deploy"))
            .into_iter()
            .flatten()
            .flatten()
            .map(|s| s.path().join("var"))
            .filter(|v| v.is_dir())
            .collect();
        if let Some(v) = vars.first() {
            return Err(format!("{} is still there: run migrate again to move /var", v.display()));
        }
        ask(yes, &format!("This deletes the old install on {} and ext4's copy, for good.", part(1)), "DELETE")?;
        for s in fs::read_dir(old_root.join("ostree/deploy")).into_iter().flatten().flatten() {
            for d in fs::read_dir(s.path().join("deploy")).into_iter().flatten().flatten() {
                mutable(&d.path())?;
            }
        }
        mutable(&old_root)?;
        fs::remove_dir_all(&old_root).map_err(err(&old_root))?;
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
    fn image_refs() {
        let o = |v: &str| image_ref(&format!("[origin]\ncontainer-image-reference={v}\n"));
        assert_eq!(o("ostree-unverified-registry:ghcr.io/a/b:latest").as_deref(), Some("ghcr.io/a/b:latest"));
        assert_eq!(o("ostree-unverified-image:docker://ghcr.io/a/b").as_deref(), Some("ghcr.io/a/b"));
        assert_eq!(o("ostree-image-signed:docker://quay.io/x:1").as_deref(), Some("quay.io/x:1"));
        assert_eq!(o("ostree-remote-registry:fedora:quay.io/x").as_deref(), Some("quay.io/x"));
        assert_eq!(o("ostree-unverified-image:oci:/tmp/x"), None);
        assert_eq!(image_ref("[origin]\nrefspec=fedora:fedora/x\n"), None);
    }

    #[test]
    fn etc() {
        let d = std::env::temp_dir().join(format!("ps5-migrate-etc-{}", std::process::id()));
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
