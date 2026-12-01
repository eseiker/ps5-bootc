//! Whether PS5 OS reads the M.2 SSD raw, so the payload could read what
//! Linux leaves there. Opens disk nodes read only, never the internal SSD.
use crate::{log, sys};
use ps5_image::root::{PROBE, fs_in, table};
use std::fs::File;
use std::os::unix::fs::FileExt;
use std::path::Path;

#[cfg(target_vendor = "sie")]
fn sector_size(f: &File) -> Option<u64> {
    use std::os::fd::AsRawFd;
    unsafe extern "C" {
        fn ioctl(fd: i32, req: u64, ...) -> i32;
    }
    const DIOCGSECTORSIZE: u64 = 0x4004_6480;
    let mut size: u32 = 0;
    (unsafe { ioctl(f.as_raw_fd(), DIOCGSECTORSIZE, &mut size as *mut u32) } == 0).then_some(size as u64)
}

#[cfg(not(target_vendor = "sie"))]
fn sector_size(_: &File) -> Option<u64> {
    None
}

/// Names that may be the M.2 SSD, PS5 OS's own disk first; not the internal
/// SSD, the flash or control nodes.
fn rank(name: &str) -> Option<u8> {
    if name.starts_with("ssd0") || name.starts_with("sflash") || name.contains("ctl") {
        return None;
    }
    ["ssd", "nvd", "nda", "m2", "nvme"].iter().position(|p| name.starts_with(p)).map(|i| i as u8)
}

pub fn probe() -> Result<(), String> {
    let dev = sys("/dev");
    let mut names: Vec<String> = std::fs::read_dir(&dev)
        .map_err(|e| format!("{}: {e}", dev.display()))?
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    log(&format!("/dev: {}", names.join(" ")));
    let mut picked: Vec<(u8, &String)> = names.iter().filter_map(|n| Some((rank(n)?, n))).collect();
    picked.sort();
    if picked.is_empty() {
        log("no node that may be the M.2 SSD");
    }
    // A node may never answer (nvme1ns1 did): its thread is left behind.
    for (_, name) in picked {
        let (tx, rx) = std::sync::mpsc::channel();
        let path = dev.join(name);
        std::thread::spawn(move || tx.send(look(&path)));
        match rx.recv_timeout(std::time::Duration::from_secs(10)) {
            Ok(r) => log(&format!("{name}: {r}")),
            Err(_) => log(&format!("{name}: no answer in 10 s, skipped")),
        }
    }
    Ok(())
}

fn look(path: &Path) -> String {
    let f = match File::open(path) {
        Ok(f) => f,
        Err(e) => return format!("cannot open: {e}"),
    };
    let size = crate::disk::media_size(&f).map_or("no size".into(), |s| format!("{} MiB", s >> 20));
    let sector = sector_size(&f).unwrap_or(512);
    let mut first = vec![0u8; sector as usize];
    let head = match f.read_exact_at(&mut first, 0) {
        Ok(()) => first[..16].iter().map(|b| format!("{b:02x}")).collect::<String>(),
        Err(e) => return format!("{size}, sector {sector}, cannot read: {e}"),
    };
    let mut out = format!("{size}, sector {sector}, starts {head}");
    let parts = table(path, sector);
    if parts.is_empty() {
        // Plain or ciphered: what is where Linux's GPT header would be.
        let mut h = vec![0u8; sector as usize];
        let at = match f.read_exact_at(&mut h, 65537 * sector) {
            Ok(()) => h[..16].iter().map(|b| format!("{b:02x}")).collect::<String>(),
            Err(e) => format!("unreadable ({e})"),
        };
        out.push_str(&format!(", no GPT at LBA 1 or 65537 (LBA 65537 starts {at})"));
    }
    for p in parts {
        let mut b = vec![0u8; PROBE];
        let fs = match f.read_exact_at(&mut b, p.first_lba * sector) {
            Ok(()) => fs_in(&b).map_or("no file system".into(), |fs| format!("{} \"{}\"", fs.kind, fs.label)),
            Err(e) => format!("cannot read: {e}"),
        };
        out.push_str(&format!("; partition {} \"{}\" at LBA {}: {fs}", p.n, p.name, p.first_lba));
    }
    out
}
