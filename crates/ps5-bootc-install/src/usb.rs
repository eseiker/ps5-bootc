//! Reinstalling the USB drive from its own stage-1, for roots PS5 OS cannot make.
use crate::auto::cancel_point;
use crate::config::config;
use crate::root::{Root, image_boot};
use crate::target::{Target, fs_on, pending, unfinished};
use crate::{BLKRRPART, Dev, Res, log, open, set_root_arg, sysfs, wait_for, with_mounted};
use ps5_bootc_common::gpt::{self, crc32, le, put};
use ps5_bootc_common::root::{USB_FAT, USB_ROOT};
use std::fs;
use std::os::fd::AsRawFd;
use std::os::unix::fs::FileExt;
use std::path::Path;

struct Drive {
    disk: String,
    part: String,
    fat: String,
}

/// (partition, disk) of each partition named name, the M.2 SSD left out.
fn named(name: &str) -> Vec<(String, String)> {
    let Ok(dir) = fs::read_dir(&config().sys_block) else {
        return vec![];
    };
    let mut v: Vec<(String, String)> = dir
        .flatten()
        .filter(|e| {
            fs::read_to_string(e.path().join("uevent"))
                .is_ok_and(|u| u.lines().any(|l| l == format!("PARTNAME={name}")))
        })
        .filter_map(|e| {
            let disk = fs::canonicalize(e.path()).ok()?.parent()?.file_name()?.to_string_lossy().into_owned();
            Some((format!("/dev/{}", e.file_name().to_string_lossy()), format!("/dev/{disk}")))
        })
        .filter(|(_, d)| !d.starts_with("/dev/nvme"))
        .collect();
    v.sort();
    v
}

fn find() -> Res<Drive> {
    let mut roots = vec![];
    wait_for(15, || {
        roots = named(USB_ROOT);
        !roots.is_empty()
    });
    let (part, disk) = match &roots[..] {
        [one] => one.clone(),
        [] => return Err(format!("no USB drive with a partition named {USB_ROOT}")),
        _ => return Err(format!("more than one partition named {USB_ROOT}; unplug all USB drives but one")),
    };
    let fat = named(USB_FAT).into_iter().find(|(_, d)| *d == disk).map(|(p, _)| p);
    let fat = fat.ok_or_else(|| format!("{disk} has no partition named {USB_FAT}"))?;
    Ok(Drive { disk, part, fat })
}

/// Grows the partition to the end of the drive, as ps5-grow-root does on first boot.
fn grow(s: &Drive) -> Res {
    let d = open(&s.disk, "", true)?;
    let ss = sysfs(&s.disk, "queue/logical_block_size").and_then(|v| v.parse().ok()).unwrap_or(512u64);
    let read = |at: u64, n: u64| {
        let mut b = vec![0; n as usize];
        d.f.read_exact_at(&mut b, at).map(|_| b).map_err(|e| format!("{}: {e}", s.disk))
    };
    let mut h = read(ss, ss)?;
    if &h[..8] != gpt::SIGNATURE {
        return Err(format!("{} has no GPT", s.disk));
    }
    let (hsize, elba, num, esize) = (le(&h, 12, 4) as usize, le(&h, 72, 8), le(&h, 80, 4), le(&h, 84, 4));
    if !(92..=ss as usize).contains(&hsize) || esize < 128 || num * esize > 1 << 20 {
        return Err(format!("{}: unexpected GPT", s.disk));
    }
    let signed = |h: &[u8]| {
        let mut h = h[..hsize].to_vec();
        h[16..20].fill(0);
        crc32(&h)
    };
    let mut e = read(elba * ss, num * esize)?;
    // A table that is broken stays so: signing it again would make it pass for good.
    if signed(&h) as u64 != le(&h, 16, 4) || crc32(&e) as u64 != le(&h, 88, 4) {
        return Err(format!("{}: the GPT's checksums are wrong; not changing it", s.disk));
    }
    let name: Vec<u8> = USB_ROOT.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let entry = |i: u64| (i * esize) as usize;
    let i = (0..num).find(|&i| {
        e[entry(i) + 56..entry(i) + 128].starts_with(&name) && e[entry(i) + 56 + name.len()..][..2] == [0, 0]
    });
    let i = i.ok_or_else(|| format!("{}: no {USB_ROOT} entry", s.disk))?;
    let (first, last) = (le(&e, entry(i) + 32, 8), le(&e, entry(i) + 40, 8));
    let alt = d.size / ss - 1;
    let esec = (num * esize).div_ceil(ss);
    let last_usable = alt - esec - 1;
    let align = (1 << 20) / ss;
    let end = (last_usable + 1) / align * align - 1;
    let behind = (0..num)
        .any(|j| j != i && e[entry(j)..entry(j) + 16].iter().any(|&b| b != 0) && le(&e, entry(j) + 32, 8) > first);
    if behind || end <= last {
        return Ok(());
    }
    log(&format!("{}: {USB_ROOT} grows to the end of the drive ({} MiB)", s.disk, ((end - first + 1) * ss) >> 20));
    put(&mut e, entry(i) + 40, end, 8);
    let sign = |h: &mut Vec<u8>| {
        let crc = signed(h);
        put(h, 16, crc as u64, 4);
    };
    put(&mut h, 32, alt, 8);
    put(&mut h, 48, last_usable, 8);
    put(&mut h, 88, crc32(&e) as u64, 4);
    sign(&mut h);
    let mut b = h.clone();
    put(&mut b, 24, alt, 8);
    put(&mut b, 32, 1, 8);
    put(&mut b, 72, alt - esec, 8);
    sign(&mut b);
    let mut mbr = read(0, 512)?;
    put(&mut mbr, gpt::MBR_SECTORS, alt.min(u32::MAX as u64), 4);
    let w = |buf: &[u8], at: u64| d.f.write_all_at(buf, at).map_err(|e| format!("{}: write: {e}", s.disk));
    w(&e, (alt - esec) * ss)?;
    w(&b, alt * ss)?;
    w(&e, elba * ss)?;
    w(&h, ss)?;
    if mbr[gpt::MBR_TYPE] == gpt::MBR_PROTECTIVE {
        w(&mbr, 0)?;
    }
    d.f.sync_all().map_err(|e| format!("{}: fsync: {e}", s.disk))?;
    if !d.block {
        return Ok(());
    }
    // udev may still be probing a partition the writes changed: EBUSY a moment.
    let mut failed = None;
    wait_for(5, || {
        failed = (unsafe { libc::ioctl(d.f.as_raw_fd(), BLKRRPART) } != 0).then(std::io::Error::last_os_error);
        failed.as_ref().is_none_or(|e| e.raw_os_error() != Some(libc::EBUSY))
    });
    if let Some(e) = failed {
        return Err(format!("{}: the kernel did not re-read the partition table: {e}", s.disk));
    }
    drop(d);
    wait_for(10, || Path::new(&s.part).exists());
    Ok(())
}

/// A USB drive the payload emptied, or one an earlier run left unlabelled; found by `prepare`.
#[derive(Default)]
pub struct Usb(Option<Drive>);

impl Usb {
    fn drive(&self) -> Res<&Drive> {
        self.0.as_ref().ok_or_else(|| "no USB drive found yet".into())
    }
}

impl Target for Usb {
    fn name(&self) -> &'static str {
        USB_ROOT
    }

    fn prepare(&mut self, _image: &str, _root: &Root) -> Res {
        let s = find()?;
        let (t, l) = fs_on(&s.part);
        if t == "?" && !pending(&s.part) {
            return Err(format!(
                "{} is not a root the payload emptied; reinstall the USB drive from the payload",
                s.part
            ));
        }
        if !unfinished(t, &l) {
            return Err(format!("{} has a {t} file system labelled '{l}'; not touching it", s.part));
        }
        log(&format!("installing to {}", s.part));
        cancel_point()?;
        grow(&s)?;
        self.0 = Some(s);
        Ok(())
    }

    fn open_root(&self, _root: &Root) -> Res<(String, Dev, Option<String>)> {
        let s = self.drive()?;
        Ok((s.part.clone(), open(&s.part, "", true)?, None))
    }

    /// The new deployment's kernel and stage-1 replace the installer on the FAT.
    /// Stage-1 finds a root labelled ps5root itself; cmdline.txt names any other.
    fn boot_files(&mut self, dir: &Path, root: &Root) -> Res {
        let fat = &self.drive()?.fat;
        let (kdir, stage1) = image_boot(dir)?;
        let kernel = kdir.join("vmlinuz");
        log("FAT partition: the image's kernel and stage-1");
        with_mounted(fat, |m| {
            crate::boot_files(m, &kernel, &stage1, None)?;
            if root.label != USB_ROOT {
                log(&format!("cmdline.txt: {}", set_root_arg(m, &root.label)?));
            }
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::process::{Command, Stdio};

    fn sfdisk(img: &Path, args: &[&str], input: &str) -> String {
        let mut c =
            Command::new("sfdisk").args(args).arg(img).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        c.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
        let o = c.wait_with_output().unwrap();
        assert!(o.status.success());
        String::from_utf8(o.stdout).unwrap()
    }

    #[test]
    #[ignore = "needs sfdisk"]
    fn grows_to_the_end() {
        let img = std::env::temp_dir().join(format!("ps5-grow-{}.img", std::process::id()));
        fs::File::create(&img).unwrap().set_len(69 << 20).unwrap();
        sfdisk(
            &img,
            &["--quiet"],
            "label: gpt\nstart=8192, size=131072, type=linux, name=ps5root\nstart=2048, size=6144, type=uefi, name=ps5boot\n",
        );
        fs::File::options().write(true).open(&img).unwrap().set_len(300 << 20).unwrap();
        let s = Drive { disk: img.to_string_lossy().into(), part: String::new(), fat: String::new() };
        let f = fs::File::options().read(true).write(true).open(&img).unwrap();
        let mut name = [0u8; 2];
        f.read_exact_at(&mut name, 2 * 512 + 56).unwrap();
        f.write_all_at(b"q\0", 2 * 512 + 56).unwrap();
        let before = fs::read(&img).unwrap();
        assert!(grow(&s).unwrap_err().contains("checksums"));
        assert!(fs::read(&img).unwrap() == before, "a broken table is not signed again");
        f.write_all_at(&name, 2 * 512 + 56).unwrap();
        grow(&s).unwrap();
        sfdisk(&img, &["--verify"], "");
        let dump = sfdisk(&img, &["--dump"], "");
        let _ = fs::remove_file(&img);
        // 300 MiB less 1 MiB for the backup GPT, from 4 MiB.
        assert!(dump.contains("start=        8192, size=      604160,"), "{dump}");
        assert!(dump.contains("last-lba: 614366"), "{dump}");
    }
}
