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

/// Names that may be the M.2 SSD; not the internal SSD, the flash or control nodes.
fn candidate(name: &str) -> bool {
    !name.starts_with("ssd0") && !name.starts_with("sflash") && !name.contains("ctl")
        && ["nvme", "nvd", "nda", "m2", "ssd"].iter().any(|p| name.starts_with(p))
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
    let picked: Vec<&String> = names.iter().filter(|n| candidate(n)).collect();
    if picked.is_empty() {
        log("no node that may be the M.2 SSD");
    }
    for name in picked {
        log(&format!("{name}: {}", look(&dev.join(name))));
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
        out.push_str(", no GPT at LBA 1 or 65537");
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
