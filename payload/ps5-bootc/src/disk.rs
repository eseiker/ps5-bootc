//! Only daNpM nodes are opened, never whole disks, the SSD or the flash.
use crate::registry::{Blob, Image, partition, write_partition};
use crate::{log, sys};
use std::fs::{File, OpenOptions};
use std::io::Read;
use std::os::unix::fs::FileExt;
use std::path::PathBuf;

pub struct Root {
    pub dev: PathBuf,
    pub size: u64,
    /// ext4, btrfs, xfs, or "pending": Linux installs it at the next start.
    pub fs: &'static str,
}

/// What reinstall() leaves on the root for the installer in stage-1: no file system.
const PENDING: &[u8] = b"ps5-bootc: Linux installs the root here at its next start\n";

#[cfg(target_vendor = "sie")]
fn media_size(f: &File) -> Option<u64> {
    use std::os::fd::AsRawFd;
    unsafe extern "C" {
        fn ioctl(fd: i32, req: u64, ...) -> i32;
    }
    const DIOCGMEDIASIZE: u64 = 0x4008_6481;
    let mut size: i64 = 0;
    (unsafe { ioctl(f.as_raw_fd(), DIOCGMEDIASIZE, &mut size as *mut i64) } == 0).then_some(size as u64)
}

#[cfg(not(target_vendor = "sie"))]
fn media_size(f: &File) -> Option<u64> {
    f.metadata().ok().map(|m| m.len())
}

/// The file system and its label, from the first 68 KiB.
fn fs_label(b: &[u8]) -> Option<(&'static str, &[u8])> {
    fn cut(l: &[u8]) -> &[u8] {
        l.split(|&c| c == 0).next().unwrap_or_default()
    }
    if b[1024 + 0x38..1024 + 0x3a] == [0x53, 0xef] {
        Some(("ext4", cut(&b[1024 + 0x78..1024 + 0x88])))
    } else if &b[0x10040..0x10048] == b"_BHRfS_M" {
        Some(("btrfs", cut(&b[0x1012b..0x1022b])))
    } else if &b[..4] == b"XFSB" {
        Some(("xfs", cut(&b[0x6c..0x78])))
    } else {
        None
    }
}

fn ps5root(sb: &[u8]) -> Option<&'static str> {
    if sb.starts_with(PENDING) {
        return Some("pending");
    }
    fs_label(sb).filter(|(_, l)| *l == b"ps5root").map(|(fs, _)| fs)
}

pub fn find_root() -> Result<Root, String> {
    let mut found = Vec::new();
    for d in 0..16 {
        for p in 1..=8 {
            let dev = sys(&format!("/dev/da{d}p{p}"));
            let Ok(f) = File::open(&dev) else { continue };
            let mut sb = vec![0u8; 0x11000];
            let Some(fs) = f.read_exact_at(&mut sb, 0).ok().and_then(|_| ps5root(&sb)) else { continue };
            let size = media_size(&f).ok_or_else(|| format!("{}: no media size", dev.display()))?;
            found.push(Root { dev, size, fs });
        }
    }
    match found.len() {
        0 => Err("no USB drive with a ps5root partition".into()),
        1 => Ok(found.pop().unwrap()),
        _ => Err("more than one ps5root partition; unplug all USB drives but one".into()),
    }
}

pub fn fat_dir() -> Option<PathBuf> {
    (0..4)
        .flat_map(|n| [format!("/mnt/usb{n}/"), format!("/mnt/usb{n}/PS5/Linux/")])
        .map(|d| sys(&d))
        .find(|d| d.join("bzImage").exists())
}

/// After a failed run the root no longer says which image it had.
const LAST: &str = "ps5-reinstall.last";

pub fn usb_image(root: &Root) -> Result<String, String> {
    let ext4 = File::open(&root.dev).map_err(|e| e.to_string()).and_then(crate::ext4::image_ref);
    ext4.or_else(|e| {
        fat_dir()
            .and_then(|d| std::fs::read_to_string(d.join(LAST)).ok())
            .and_then(|s| s.lines().map(str::trim).find(|l| !l.is_empty() && !l.starts_with('#')).map(str::to_string))
            .ok_or(e)
    })
}

pub fn reinstall(image: &str, fs: &str) -> Result<(), String> {
    let root = find_root()?;
    let dev = root.dev.display().to_string();
    let image = match image {
        "" => usb_image(&root).map_err(|e| format!("cannot tell which image {dev} has ({e}); name one"))?,
        i => i.to_string(),
    };
    log(&format!("looking up {image}"));
    let blob: Blob = crate::registry::find(&image)?;
    if let Some(d) = fat_dir() {
        let saved = std::fs::write(d.join(LAST), format!("# ps5-bootc: the image it installs here\n{image}\n"));
        if let Err(e) = saved {
            log(&format!("cannot save {LAST}: {e}"));
        }
    }
    match fs {
        "" | "ext4" => {}
        "btrfs" | "xfs" => return in_linux(&root, &image, fs),
        _ => return Err(format!("filesystem {fs}: ext4, btrfs or xfs")),
    }
    let mut img = Image::new(&blob);
    let mut gpt = vec![0; 1 << 20];
    img.read_exact(&mut gpt).map_err(|e| format!("download: {e}"))?;
    let (start, size) = partition(&gpt, "ps5root")?;
    if size > root.size {
        return Err(format!("the image's root ({} MiB) does not fit {dev} ({} MiB)", size >> 20, root.size >> 20));
    }
    let f = OpenOptions::new().read(true).write(true).open(&root.dev).map_err(|e| format!("{dev}: {e}"))?;
    crate::toast(&format!("Installing {image} to {dev}. Keep the PS5 on."));
    log(&format!("{}: {} MiB download, root {} MiB", blob.title, blob.size >> 20, size >> 20));
    let head = write_partition(&mut img, start, size, &f, &dev)?;
    f.write_all_at(&head, 0).map_err(|e| format!("{dev}: writing the first MiB: {e}"))?;
    let _ = f.sync_all();
    let mut check = vec![0; head.len()];
    f.read_exact_at(&mut check, 0).map_err(|e| format!("{dev}: {e}"))?;
    if check != head {
        return Err(format!("{dev}: the first MiB reads back differently"));
    }
    crate::toast(&format!("{image} is installed. Start Linux to boot it."));
    Ok(())
}

/// PS5 OS cannot make these: the installer in stage-1 does, at the next start.
fn in_linux(root: &Root, image: &str, fs: &str) -> Result<(), String> {
    let dir = fat_dir().ok_or("the USB drive's FAT partition is not mounted")?;
    crate::registry::find_layer(&crate::registry::runtime())?;
    let files = crate::databoot::boot_files("")?;
    let cmdline = std::fs::read_to_string(dir.join("cmdline.txt")).unwrap_or_default();
    if let Some(r) = cmdline.split_whitespace().find(|a| a.starts_with("ps5boot.root=") && *a != "ps5boot.root=LABEL=ps5root") {
        log(&format!("cmdline.txt has {r}: after the install, Linux starts from there, not from the USB drive"));
    }
    let conf = vec![format!("image={image}"), format!("filesystem={fs}"), "target=usb".into()];
    let (settings, ssid) = crate::databoot::settings(conf);
    let conf = crate::databoot::cpio("ps5-install.conf", settings.as_bytes());
    crate::databoot::write_in(&dir, "bzImage", &[&files["bzImage"]])?;
    crate::databoot::write_in(&dir, "initrd.img", &[&conf, &files["install.img"]])?;
    let f = OpenOptions::new().read(true).write(true).open(&root.dev).map_err(|e| format!("{}: {e}", root.dev.display()))?;
    let mut head = PENDING.to_vec();
    head.resize(1 << 20, 0);
    f.write_all_at(&head, 0).and_then(|_| f.sync_all()).map_err(|e| format!("{}: {e}", root.dev.display()))?;
    let net = ssid.map_or(String::new(), |s| format!(" or in reach of the Wi-Fi {s}"));
    log(&format!("Start Linux with the ethernet cable in{net}: it installs {image} on the USB drive as {fs}, then boots it."));
    crate::toast(&format!("Start Linux to install {image} on the USB drive as {fs}."));
    Ok(())
}
