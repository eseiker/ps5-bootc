//! The M.2 SSD: its partition table (init) and an install onto it.
use crate::root::{Root, write_root};
use crate::{BLKRRPART, Dev, Res, boot_files, confirm, env, log, mounted, open, set_root_arg, sysfs};
use ps5_bootc_common::cmdline;
use ps5_bootc_common::gpt::{self, crc32, put};
use ps5_bootc_common::root::{M2_ESP, M2_ROOT};
use ps5_bootc_registry::{find, find_layer, ghcr};
use serde_json::Value;
use std::fs::{self, File};
use std::io::Read;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{FileExt, FileTypeExt};
use std::path::{Path, PathBuf};
use std::process::Command;

/// ps5-linux-tools' m2_init layout: PS5 OS keeps the first 32 MiB and the last 34224 sectors.
const MBR_LBA: u64 = 65536;
const TAIL: u64 = 34224;
const ENTRIES: u64 = 32;
const ENTRY_SECTORS: u64 = ENTRIES * 128 / 512;
/// The ESP after the root, for the composefs backend's kernels and entries.
const ESP_SECTORS: u64 = 2048 * 1024;

pub fn disk_path() -> String {
    env("PS5_BOOTC_INSTALL_DISK").unwrap_or_else(|| "/dev/nvme0n1".into())
}

pub fn open_disk(write: bool) -> Res<(Dev, u64)> {
    let path = disk_path();
    let d = open(&path, "is the M.2 SSD in?", write)?;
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

pub fn guid() -> Res<[u8; 16]> {
    let mut g = [0; 16];
    File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut g)).map_err(|e| format!("/dev/urandom: {e}"))?;
    g[7] = g[7] & 0x0f | 0x40;
    g[8] = g[8] & 0x3f | 0x80;
    Ok(g)
}

/// Where init puts the root and the ESP after it: first, last LBA of the root, last of the ESP.
pub fn layout(last_lba: u64) -> (u64, u64, u64) {
    let first = MBR_LBA + 1 + ENTRY_SECTORS + 1;
    let last = last_lba - ENTRY_SECTORS - 1;
    let start = first.div_ceil(2048) * 2048;
    let esp_end = (last + 1) / 2048 * 2048 - 1;
    (start, esp_end - ESP_SECTORS, esp_end)
}

pub struct Part {
    pub kind: [u8; 16],
    pub guid: [u8; 16],
    pub first: u64,
    pub last: u64,
    pub name: &'static str,
}

/// The GPT the PS5 kernel reads, at LBA 65537 and its backup at the end, as m2_init writes it.
pub fn write_table(d: &Dev, last_lba: u64, parts: &[Part], disk_guid: [u8; 16]) -> Res {
    let path = disk_path();
    let (first, last) = (MBR_LBA + 1 + ENTRY_SECTORS + 1, last_lba - ENTRY_SECTORS - 1);
    let mut entries = vec![0; (ENTRIES * 128) as usize];
    for (i, p) in parts.iter().enumerate() {
        let e = i * 128;
        entries[e..e + 16].copy_from_slice(&p.kind);
        entries[e + 16..e + 32].copy_from_slice(&p.guid);
        put(&mut entries, e + 32, p.first, 8);
        put(&mut entries, e + 40, p.last, 8);
        for (i, c) in p.name.encode_utf16().enumerate() {
            put(&mut entries, e + 56 + 2 * i, c as u64, 2);
        }
    }
    let header = |my: u64, alt: u64, at: u64| {
        let mut h = vec![0; 512];
        h[..8].copy_from_slice(gpt::SIGNATURE);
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
    d.f.sync_all().map_err(|e| format!("{path}: fsync: {e}"))
}

pub fn init(yes: bool) -> Res {
    let path = disk_path();
    let (d, last_lba) = open_disk(true)?;
    // Never formatted by PS5 OS: it would ask to, erasing this.
    if zeros(&d.f, 0, MBR_LBA * 512)? && zeros(&d.f, (last_lba + 1) * 512, TAIL * 512)? {
        return Err(format!("{path} looks blank. Format it in PS5 OS first: Settings > Storage > M.2 SSD Storage."));
    }
    let (start, end, esp_end) = layout(last_lba);
    let model = sysfs(&path, "device/model").map(|m| format!(" ({m})")).unwrap_or_default();
    log(&format!("{path}{model} {} GiB", d.size >> 30));
    log(&format!("partition 1: LBA {start}..{end} ({} GiB), named {M2_ROOT}", (end - start + 1) >> 21));
    log(&format!("partition 2: LBA {}..{esp_end} (1 GiB), the ESP, named {M2_ESP}", end + 1));
    confirm(yes, &format!("This erases what PS5 OS stored on {path} (games, apps) and Linux on it, if any."))?;
    let mut parts = vec![
        Part { kind: gpt::guid_bytes(gpt::ROOT_X86_64), guid: guid()?, first: start, last: end, name: M2_ROOT },
        Part { kind: gpt::guid_bytes(gpt::ESP), guid: guid()?, first: end + 1, last: esp_end, name: M2_ESP },
    ];
    // As init made it before the ESP: for the migration's test.
    if env("PS5_BOOTC_INSTALL_ESP").as_deref() == Some("0") {
        parts.truncate(1);
        parts[0].last = esp_end;
    }
    write_table(&d, last_lba, &parts, guid()?)?;
    if d.block {
        drop(d);
        let rr = File::open(&path).map(|f| unsafe { libc::ioctl(f.as_raw_fd(), BLKRRPART) });
        if !matches!(rr, Ok(0)) {
            log("the kernel did not re-read the partition table; reboot before installing");
        }
    }
    log("done. Now boot PS5 OS once and check that it does not ask to format the M.2 SSD");
    log("(if it does, do not format: the SSD is not usable this way). Then boot Linux");
    log("from the USB drive again and run: sudo ps5-bootc-install install");
    Ok(())
}

fn followed_image() -> Res<String> {
    Command::new("bootc")
        .args(["status", "--format=json"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| serde_json::from_slice::<Value>(&o.stdout).ok())
        .and_then(|v| v["spec"]["image"]["image"].as_str().map(str::to_string))
        .ok_or_else(|| {
            format!("cannot tell which image this install follows; name one, e.g. {}:latest", ghcr("bazzite"))
        })
}

/// The ESP init makes, for the composefs backend's kernels and entries.
pub fn esp() -> Res<String> {
    let disk = disk_path();
    gpt::table(Path::new(&disk), 512)
        .iter()
        .find(|e| e.kind == gpt::ESP && e.name == M2_ESP)
        .map(|e| format!("{disk}p{}", e.n))
        .ok_or_else(|| {
            format!("{disk} has no ESP for the composefs backend; init makes one (and erases the SSD): sudo ps5-bootc-install init")
        })
}

/// The partition's GPT name: the PS5 kernel's, else ours (a test's disk).
pub fn part_name(part: &str) -> Option<String> {
    let name = fs::canonicalize(part).ok()?.file_name()?.to_string_lossy().into_owned();
    sysfs(part, "uevent").and_then(|u| u.lines().find_map(|l| l.strip_prefix("PARTNAME=").map(str::to_string))).or_else(
        || ps5_bootc_common::udev::props(&name).into_iter().find(|(k, _)| k == "ID_PART_ENTRY_NAME").map(|p| p.1),
    )
}

pub fn install(image: Option<&str>, yes: bool, dry: bool, root: &Root) -> Res {
    let (fs, runtime) = (root.fs, &root.runtime);
    let image = match image {
        Some(i) => i.to_string(),
        None => followed_image()?,
    };
    if dry {
        let blob = find(&image)?;
        log(&format!("{image}: {} MiB disk image; dry run, nothing written", blob.size >> 20));
        if root.via_bootc() {
            find_layer(runtime)?;
            log(&format!("{runtime}: there"));
        }
        return Ok(());
    }
    let (part, esp) = match env("PS5_BOOTC_INSTALL_PART") {
        Some(p) => (p, None),
        None => {
            open_disk(false)?;
            (format!("{}p1", disk_path()), if root.composefs { Some(esp()?) } else { None })
        }
    };
    if fs::metadata(&part).is_ok_and(|m| m.file_type().is_block_device())
        && part_name(&part).is_none_or(|n| n != M2_ROOT)
    {
        return Err(format!(
            "{part} is not the partition ps5-bootc-install init makes. Run: sudo ps5-bootc-install init"
        ));
    }
    let p = open(&part, "run: sudo ps5-bootc-install init", true)?;
    let efi = env("PS5_BOOTC_INSTALL_EFI").unwrap_or_else(|| "/boot/efi".into());
    let efi = (efi != "none").then_some(efi);
    let kver = fs::read_to_string("/proc/sys/kernel/osrelease").unwrap_or_default().trim().to_string();
    let kdir = PathBuf::from(env("PS5_BOOTC_INSTALL_MODULES").unwrap_or_else(|| format!("/usr/lib/modules/{kver}")));
    if let Some(efi) = &efi {
        if env("PS5_BOOTC_INSTALL_EFI").is_none() && !mounted(efi) {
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
    write_root(&image, &part, p, root, esp.as_deref(), yes, |_| Ok(()))?;
    let Some(efi) = efi else {
        log("done");
        return Ok(());
    };

    log(&format!("FAT partition: kernel and stage-1 of {kver}, {}=LABEL={}", cmdline::ROOT, root.label));
    let efi = Path::new(&efi);
    let stage1 = env("PS5_BOOTC_INSTALL_STAGE1").unwrap_or_else(|| "/usr/lib/ps5-boot/stage1.img".into());
    boot_files(efi, &kdir.join("vmlinuz"), Path::new(&stage1))?;
    let line = set_root_arg(efi, &root.label)?;
    unsafe { libc::sync() };
    println!("{line}");
    log("done. Reboot to start from the M.2 SSD. To start from the USB drive again, remove");
    log(&format!("{}=LABEL={} from cmdline.txt on the FAT partition.", cmdline::ROOT, root.label));
    log("To start without the USB drive: boot from the SSD once with the USB drive in, then run");
    log("the ps5-bootc payload's \"Keep the Linux on the M.2 SSD\" in PS5 OS and take the USB drive out.");
    Ok(())
}
