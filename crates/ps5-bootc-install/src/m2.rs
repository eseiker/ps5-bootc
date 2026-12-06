//! The M.2 SSD: its partition table (init) and an install onto it.
use crate::auto::cancel_point;
use crate::config::{Fat, config};
use crate::root::{Root, image_boot};
use crate::target::{Target, fs_on, unfinished};
use crate::{BLKRRPART, Dev, Res, boot_files, confirm, log, mounted, open, set_root_arg, sysfs, wait_for};
use ps5_bootc_common::filesystem::EXT4;
use ps5_bootc_common::gpt::{self, crc32, put};
use ps5_bootc_common::root::{M2_ESP, M2_ROOT, USB_ROOT};
use ps5_bootc_common::{cmdline, dev_name, is_ps5, part_path};
use std::fs::{self, File};
use std::io::Read;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{FileExt, FileTypeExt};
use std::path::{Path, PathBuf};
use std::thread::sleep;
use std::time::Duration;

/// ps5-linux-tools' m2_init layout: PS5 OS keeps the first 32 MiB and the last 34224 sectors.
const MBR_LBA: u64 = 65536;
const TAIL: u64 = 34224;
const ENTRIES: u64 = 32;
const ENTRY_SECTORS: u64 = ENTRIES * 128 / 512;
/// The ESP after the root, for the composefs backend's kernels and entries.
const ESP_SECTORS: u64 = 2048 * 1024;
const PS5_DISK: &str = "/dev/nvme0n1";
/// How long `auto` waits before it erases the SSD for its first install, and how often it says so.
const ERASE_DELAY: Duration = Duration::from_secs(30);
const ERASE_NOTICE: Duration = Duration::from_secs(5);
/// How long a disk or partition takes to show up.
const DEVICE_WAIT: u32 = 10;

/// The M.2 SSD, unless one is named: on a PS5 only, where it is the one NVMe disk.
pub fn disk_path() -> Res<String> {
    match &config().disk {
        Some(d) => Ok(d.clone()),
        None if is_ps5() => Ok(PS5_DISK.into()),
        None => Err("this is not a PS5: name the disk with --disk".into()),
    }
}

pub fn part(n: u32) -> Res<String> {
    Ok(part_path(&disk_path()?, n))
}

pub fn open_disk(write: bool) -> Res<(Dev, u64)> {
    let path = disk_path()?;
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
    let path = disk_path()?;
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
    mbr[gpt::MBR_TYPE] = gpt::MBR_PROTECTIVE;
    put(&mut mbr, gpt::MBR_FIRST_LBA, MBR_LBA + 1, 4);
    put(&mut mbr, gpt::MBR_SECTORS, (last_lba - MBR_LBA).min(u32::MAX as u64), 4);
    mbr[510..].copy_from_slice(&gpt::MBR_SIGNATURE);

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
    let path = disk_path()?;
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
    if !config().init_esp {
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
    log("done: start PS5 OS once; if it asks to format the M.2 SSD, do not, the SSD cannot be used this way");
    log("then start Linux from the USB drive again and run: sudo ps5-bootc-install install");
    Ok(())
}

/// The ESP init makes, for the composefs backend's kernels and entries.
pub fn esp() -> Res<String> {
    let disk = disk_path()?;
    gpt::table(Path::new(&disk), 512)
        .iter()
        .find(|e| e.kind == gpt::ESP && e.name == M2_ESP)
        .map(|e| part_path(&disk, e.n))
        .ok_or_else(|| {
            format!("{disk} has no ESP for the composefs backend; init makes one (and erases the SSD): sudo ps5-bootc-install init")
        })
}

/// The partition's GPT name: the PS5 kernel's, else ours (a test's disk).
pub fn part_name(part: &str) -> Option<String> {
    let name = dev_name(part)?;
    sysfs(part, "uevent").and_then(|u| u.lines().find_map(|l| l.strip_prefix("PARTNAME=").map(str::to_string))).or_else(
        || ps5_bootc_common::udev::props(&name).into_iter().find(|(k, _)| k == "ID_PART_ENTRY_NAME").map(|p| p.1),
    )
}

/// The new deployment's kernel and stage-1 onto the FAT partition, which stage-1 runs, and the root in its
/// cmdline.txt; returns that line.
fn fat_files(efi: &Path, dir: &Path, root: &Root) -> Res<String> {
    let (kdir, stage1) = image_boot(dir)?;
    let kver = kdir.file_name().map(|v| v.to_string_lossy().into_owned()).unwrap_or_default();
    // That kernel has to see the SSD. An image without its kernel's config: the running kernel's.
    let running = || {
        let v = fs::read_to_string("/proc/sys/kernel/osrelease").unwrap_or_default();
        config().modules.clone().unwrap_or_else(|| PathBuf::from(format!("/usr/lib/modules/{}", v.trim())))
    };
    let kconfig = fs::read_to_string(kdir.join("config")).or_else(|_| fs::read_to_string(running().join("config")));
    let kconfig = kconfig.unwrap_or_default();
    let builtin = |o: &str| kconfig.lines().any(|l| l == format!("CONFIG_{o}=y"));
    if !builtin("BLK_DEV_NVME") || root.fs.kconfig.is_some_and(|o| !builtin(o)) {
        return Err(format!(
            "the image's kernel {kver} has NVMe or {} as a module: stage-1 could not boot the SSD with it, so the FAT partition is left as it was",
            root.fs.name
        ));
    }
    log(&format!("FAT partition: kernel and stage-1 of {kver}, {}=LABEL={}", cmdline::ROOT, root.label));
    boot_files(efi, &kdir.join("vmlinuz"), &stage1, None)?;
    set_root_arg(efi, &root.label)
}

/// The M.2 SSD's partition 1, or the one config names. Its boot files go to fat.
pub struct M2 {
    fat: Fat,
    line: String,
}

impl M2 {
    pub fn new(fat: Fat) -> M2 {
        M2 { fat, line: String::new() }
    }
}

impl Target for M2 {
    fn name(&self) -> &'static str {
        M2_ROOT
    }

    fn prepare(&mut self, image: &str, root: &Root) -> Res {
        let (disk, part) = (disk_path()?, part(1)?);
        if !wait_for(DEVICE_WAIT, || Path::new(&disk).exists()) {
            return Err(format!("no M.2 SSD ({disk})"));
        }
        if part_name(&part).is_none_or(|n| n != M2_ROOT) {
            log("the M.2 SSD has no Linux partition yet.");
            log(&format!("It will be ERASED for {image}: games and apps PS5 OS keeps on it too."));
            let mut left = ERASE_DELAY;
            while !left.is_zero() {
                log(&format!("erasing in {} s; turn the PS5 off to keep the SSD as it is", left.as_secs()));
                sleep(ERASE_NOTICE);
                left = left.saturating_sub(ERASE_NOTICE);
            }
            cancel_point()?;
            init(true).map_err(|e| format!("could not partition the SSD: {e}"))?;
            wait_for(DEVICE_WAIT, || Path::new(&part).exists());
            return Ok(());
        }
        match fs_on(&part) {
            (t, l) if unfinished(t, &l) || (t == EXT4.name && l == USB_ROOT) => {
                log(&format!("{part} holds an install that did not finish; installing again"))
            }
            (t, l) => return Err(format!("{part} has a {t} file system labelled '{l}'; not touching it")),
        }
        // Partitioned before init made an ESP: nothing on it to keep.
        if root.backend.uses_esp() && esp().is_err() {
            log(&format!("the M.2 SSD has no ESP for the {} backend; partitioning it again", root.backend.name()));
            cancel_point()?;
            init(true).map_err(|e| format!("could not partition the SSD: {e}"))?;
            wait_for(DEVICE_WAIT, || Path::new(&part).exists() && esp().is_ok_and(|e| Path::new(&e).exists()));
        }
        Ok(())
    }

    fn open_root(&self, root: &Root) -> Res<(String, Dev, Option<String>)> {
        let (part, esp) = match config().part.clone() {
            Some(p) => (p, None),
            None => {
                open_disk(false)?;
                (part(1)?, if root.backend.uses_esp() { Some(esp()?) } else { None })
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
        if let Fat::Mounted(d) = &self.fat
            && !mounted(d)
        {
            return Err(format!("the FAT partition is not mounted at {}", d.display()));
        }
        Ok((part, p, esp))
    }

    fn boot_files(&mut self, dir: &Path, root: &Root) -> Res {
        if let Fat::Mounted(efi) | Fat::Dir(efi) = &self.fat {
            self.line = fat_files(efi, dir, root)?;
        }
        Ok(())
    }

    fn done(&self, root: &Root) {
        if let Fat::None = self.fat {
            log("done");
            return;
        }
        unsafe { libc::sync() };
        println!("{}", self.line);
        log("done: reboot to start from the M.2 SSD");
        let arg = format!("{}=LABEL={}", cmdline::ROOT, root.label);
        log(&format!("to start from the USB drive again, remove {arg} from cmdline.txt on the FAT partition"));
        log("to start without it, start from the SSD once, then run the payload's \"Keep the Linux on the M.2 SSD\"");
    }
}
