//! The stick: its root is the one /dev/daNpM with the ext4 label
//! "ps5root". Only daNpM nodes are opened, never whole disks, the SSD or
//! the flash. Its FAT is where the loader finds bzImage.
use crate::registry::{Blob, Image, partition};
use crate::{log, sys};
use std::fs::{File, OpenOptions};
use std::io::Read;
use std::os::unix::fs::FileExt;
use std::path::PathBuf;
use std::sync::mpsc::sync_channel;
use std::time::Instant;

pub struct Root {
    pub dev: PathBuf,
    pub size: u64,
}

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

fn is_ps5root(sb: &[u8]) -> bool {
    let s = &sb[1024..];
    s[0x38] == 0x53 && s[0x39] == 0xef && s[0x78..0x88].split(|&b| b == 0).next() == Some(b"ps5root")
}

pub fn find_root() -> Result<Root, String> {
    let mut found = Vec::new();
    for d in 0..16 {
        for p in 1..=8 {
            let dev = sys(&format!("/dev/da{d}p{p}"));
            let Ok(f) = File::open(&dev) else { continue };
            let mut sb = [0u8; 4096];
            if f.read_exact_at(&mut sb, 0).is_err() || !is_ps5root(&sb) {
                continue;
            }
            let size = media_size(&f).ok_or_else(|| format!("{}: no media size", dev.display()))?;
            found.push(Root { dev, size });
        }
    }
    match found.len() {
        0 => Err("no USB stick with a ps5root partition".into()),
        1 => Ok(found.pop().unwrap()),
        _ => Err("more than one ps5root partition; unplug all sticks but one".into()),
    }
}

/// Where ps5-linux-loader finds bzImage on a stick.
pub fn fat_dir() -> Option<PathBuf> {
    (0..4)
        .flat_map(|n| [format!("/mnt/usb{n}/"), format!("/mnt/usb{n}/PS5/Linux/")])
        .map(|d| sys(&d))
        .find(|d| d.join("bzImage").exists())
}

/// The image a run installs, kept on the FAT: after a failed run the root
/// no longer says which image it had.
const LAST: &str = "ps5-reinstall.last";

/// The image the install on the stick follows, else the last one a run
/// was installing.
pub fn stick_image(root: &Root) -> Result<String, String> {
    let ext4 = File::open(&root.dev).map_err(|e| e.to_string()).and_then(crate::ext4::image_ref);
    ext4.or_else(|e| {
        fat_dir()
            .and_then(|d| std::fs::read_to_string(d.join(LAST)).ok())
            .and_then(|s| s.lines().map(str::trim).find(|l| !l.is_empty() && !l.starts_with('#')).map(str::to_string))
            .ok_or(e)
    })
}

/// Writes the image's ps5root partition over the stick's, its first MiB
/// (the superblock) last, once the whole download is in and checked:
/// until then the stick doesn't boot, but this finds it again.
pub fn reinstall(image: &str) -> Result<(), String> {
    let root = find_root()?;
    let dev = root.dev.display().to_string();
    let image = match image {
        "" => stick_image(&root).map_err(|e| format!("cannot tell which image {dev} has ({e}); name one"))?,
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
    let io = |e: std::io::Error| format!("download: {e}");
    let mut img = Image::new(&blob);
    let mut gpt = vec![0; 1 << 20];
    img.read_exact(&mut gpt).map_err(io)?;
    let (start, size) = partition(&gpt, "ps5root")?;
    if size > root.size {
        return Err(format!("the image's root ({} MiB) does not fit {dev} ({} MiB)", size >> 20, root.size >> 20));
    }
    let f = OpenOptions::new().read(true).write(true).open(&root.dev).map_err(|e| format!("{dev}: {e}"))?;
    crate::toast(&format!("Installing {image} to {dev}. Keep the PS5 on."));
    log(&format!("{}: {} MiB download, root {} MiB", blob.title, blob.size >> 20, size >> 20));
    img.skip(start - gpt.len() as u64).map_err(io)?;
    let mut head = gpt;
    img.read_exact(&mut head).map_err(io)?;
    // The stick writes in its own thread, so the download doesn't wait.
    // Progress is what is written: the image's free space at the end is
    // GiBs of zeros in the last MiB of the download.
    img.src.show = None;
    let t = Instant::now();
    std::thread::scope(|sc| {
        let (tx, rx) = sync_channel::<(u64, Vec<u8>)>(8);
        let writer = sc.spawn(|| {
            let mut shown = Instant::now();
            for (off, buf) in rx {
                f.write_all_at(&buf, off).map_err(|e| format!("{dev}: write at {off}: {e}"))?;
                if shown.elapsed().as_millis() >= 500 {
                    shown = Instant::now();
                    let done = off + buf.len() as u64;
                    crate::progress(done, size, done as f64 / 1048576.0 / t.elapsed().as_secs_f64().max(0.001));
                }
            }
            Ok::<_, String>(())
        });
        let mut off = head.len() as u64;
        let read = loop {
            if off >= size {
                break std::io::copy(&mut img, &mut std::io::sink()).map(|_| ()).map_err(io);
            }
            let mut buf = vec![0; (size - off).min(4 << 20) as usize];
            if let Err(e) = img.read_exact(&mut buf) {
                break Err(io(e));
            }
            let n = buf.len() as u64;
            if tx.send((off, buf)).is_err() {
                break Ok(());
            }
            off += n;
        };
        drop(tx);
        writer.join().unwrap().and(read)
    })?;
    log(&format!("{}; {} MiB written in {:.0} s", img.src.summary(), size >> 20, t.elapsed().as_secs_f64()));
    img.src.verify()?;
    if let Err(e) = f.sync_all() {
        log(&format!("{dev}: fsync: {e}"));
    }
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
