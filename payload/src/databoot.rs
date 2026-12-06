//! The boot files in data_dir= (/data/ps5-linux/), where our loader looks when no USB drive has them.
use crate::settings::{self, conf, data_dir, data_dir_str, install_conf, with_label, with_root};
use crate::{disk, log, registry};
use ps5_bootc_common::conf::{INSTALL, get};
use ps5_bootc_common::{UKI, write_boot_files};
use std::collections::HashMap;
use std::path::Path;

fn write(name: &str, parts: &[&[u8]]) -> Result<(), String> {
    write_in(&data_dir(), name, parts)
}

pub fn write_in(dir: &Path, name: &str, parts: &[&[u8]]) -> Result<(), String> {
    let dst = dir.join(name);
    ps5_bootc_common::replace(&dst, &parts.concat()).map_err(|e| format!("{}: {e}", dst.display()))
}

pub fn cpio(name: &str, data: &[u8]) -> Vec<u8> {
    crate::handoff::cpio(&[(name, 0o100600, data)])
}

fn boot_ref(r: &str) -> String {
    match r.trim() {
        "" => format!("{}:latest", crate::ghcr("boot")),
        r if r.contains('/') => crate::images::normalize(r),
        tag => format!("{}:{tag}", crate::ghcr("boot")),
    }
}

pub fn boot_files(r: &str) -> Result<HashMap<String, Vec<u8>>, String> {
    let r = boot_ref(r);
    log(&format!("getting the boot files of {r}"));
    let files: HashMap<_, _> = registry::files(&r)?.into_iter().collect();
    let kernel = files.get("bzImage").is_some_and(|k| k.len() > 0x210 && &k[0x202..0x206] == b"HdrS");
    let inst = files.get("install.img").is_some_and(|i| i.starts_with(&[0x28, 0xb5, 0x2f, 0xfd]));
    if !kernel || !inst || !files.contains_key("initrd.img") {
        return Err(format!("{r} lacks bzImage, initrd.img or install.img"));
    }
    Ok(files)
}

/// The kernel and initrd the loader starts without the installer: U-Boot and the psboot UKI when
/// ps5-boot has them, so the OS boots through UEFI, else bzImage and stage-1's initrd.img; and whether it is the UKI.
fn booting(files: &HashMap<String, Vec<u8>>) -> (&[u8], &[u8], bool) {
    match (files.get("uboot-shim"), files.get("psboot.efi")) {
        (Some(shim), Some(uki)) => (shim, uki, true),
        _ => (&files["bzImage"], &files["initrd.img"], false),
    }
}

/// The installer's settings in front of initrd.img, and what follows them.
fn split_settings(b: &[u8]) -> Option<(&[u8], &[u8])> {
    fn hex(h: &[u8], i: usize) -> Option<usize> {
        usize::from_str_radix(std::str::from_utf8(h.get(6 + i * 8..14 + i * 8)?).ok()?, 16).ok()
    }
    let (mut p, mut settings) = (0, &[][..]);
    loop {
        let h = b.get(p..p + 110).filter(|h| h.starts_with(b"070701"))?;
        let (size, namesize) = (hex(h, 6)?, hex(h, 11)?);
        let name = b.get(p + 110..p + 109 + namesize)?;
        if p == 0 && name != INSTALL.as_bytes() {
            return None;
        }
        let data = (p + 110 + namesize).next_multiple_of(4);
        if p == 0 {
            settings = b.get(data..data + size)?;
        }
        p = (data + size).next_multiple_of(4);
        if name == b"TRAILER!!!" {
            return Some((settings, b.get(p..)?));
        }
    }
}

/// The installer's settings from /data/ps5-bootc.conf, initrd.img rewritten only when they changed.
pub fn refresh_settings() -> Result<(), String> {
    let path = data_dir().join("initrd.img");
    let Ok(initrd) = std::fs::read(&path) else { return Ok(()) };
    let Some((old, rest)) = split_settings(&initrd) else { return Ok(()) };
    let (conf, _) = install_conf()?;
    let text = settings::installer(&conf);
    let cmdline = std::fs::read_to_string(data_dir().join("cmdline.txt")).unwrap_or_default();
    let fit = with_label(&cmdline);
    if old == text.as_bytes() && fit == cmdline {
        return Ok(());
    }
    if old != text.as_bytes() {
        write("initrd.img", &[&cpio(INSTALL, text.as_bytes()), rest])?;
    }
    if fit != cmdline {
        write("cmdline.txt", &[fit.as_bytes()])?;
    }
    log("installer settings from /data/ps5-bootc.conf");
    Ok(())
}

/// New boot files in `dir`, at the UKI's place when `uki_place` (a USB drive: the loader takes it beside bzImage).
/// An installer waiting there stays one: its settings (`settings`, or as they are) in front of the new installer.
fn update_in(
    dir: &Path,
    files: &HashMap<String, Vec<u8>>,
    uki_place: bool,
    settings: Option<String>,
) -> Result<(), String> {
    let old = std::fs::read(dir.join("initrd.img")).unwrap_or_default();
    let written = match split_settings(&old) {
        Some((as_they_are, _)) => {
            let text = settings.map_or(as_they_are.to_vec(), String::into_bytes);
            let initrd = [&cpio(INSTALL, &text)[..], &files["install.img"]].concat();
            write_boot_files(dir, &files["bzImage"], "initrd.img", &initrd)
        }
        None => {
            let (kernel, initrd, uki) = booting(files);
            write_boot_files(dir, kernel, if uki && uki_place { UKI } else { "initrd.img" }, initrd)
        }
    };
    written.map(drop).map_err(|e| format!("{}: {e}", dir.display()))
}

pub fn update(r: &str) -> Result<(), String> {
    let files = boot_files(r)?;
    let mut places = 0;
    if let Some(dir) = disk::fat_dir() {
        update_in(&dir, &files, true, None)?;
        write_in(&dir, "install.img", &[&files["install.img"]])?;
        log(&format!("updated the boot files in {}", dir.display()));
        places += 1;
    }
    if data_dir().join("bzImage").exists() {
        let installer = has_installer().then(|| install_conf().map(|c| settings::installer(&c.0))).transpose()?;
        update_in(&data_dir(), &files, false, installer)?;
        log(&format!("updated bzImage and initrd.img in {}", data_dir().display()));
        places += 1;
    }
    if places == 0 {
        return Err(format!("no USB drive and nothing in {} to update", data_dir_str()));
    }
    crate::toast("Boot files updated.");
    Ok(())
}

pub fn has_installer() -> bool {
    std::fs::read(data_dir().join("initrd.img")).is_ok_and(|b| split_settings(&b).is_some())
}

/// What the boot files in /data start on the M.2 SSD.
#[derive(Clone, Copy)]
pub enum M2 {
    /// The installer for image= in the settings, which erases an SSD without Linux.
    Install,
    /// The Linux on it.
    Keep,
}

/// The boot files from ps5-boot for `m2`.
pub fn run(m2: M2) -> Result<(), String> {
    let files = boot_files(get(&conf(), "boot").unwrap_or(""))?;
    let (image, fit): (_, fn(&str) -> String) = match m2 {
        M2::Install => {
            let (conf, image) = install_conf()?;
            write("initrd.img", &[&cpio(INSTALL, settings::installer(&conf).as_bytes()), &files["install.img"]])?;
            write("bzImage", &[&files["bzImage"]])?;
            (Some(image), with_label)
        }
        M2::Keep => {
            let (kernel, initrd, _) = booting(&files);
            write("initrd.img", &[initrd])?;
            write("bzImage", &[kernel])?;
            (None, with_root)
        }
    };
    let old = std::fs::read_to_string(data_dir().join("cmdline.txt")).ok().filter(|s| !s.trim().is_empty());
    let new = files.get("cmdline.txt").map(|b| String::from_utf8_lossy(b).into_owned());
    write("cmdline.txt", &[fit(&old.or(new).unwrap_or_default()).as_bytes()])?;
    if let Some(v) = files.get("vram.txt").filter(|_| !data_dir().join("vram.txt").exists()) {
        write("vram.txt", &[v])?;
    }
    let Some(image) = image else {
        crate::toast("Boot files ready. Start Linux to boot the Linux on the M.2 SSD.");
        return Ok(());
    };
    let net = settings::first_wifi().map_or(String::new(), |s| format!(" or in reach of the Wi-Fi {s}"));
    log(&format!(
        "The boot files and the installer for {image} are in {}. Start Linux with the ethernet cable in{net}: \
         if the M.2 SSD has no Linux yet, it ERASES the SSD, installs the image and boots it.",
        data_dir_str()
    ));
    crate::toast("Boot files ready. Start Linux to install to the M.2 SSD.");
    Ok(())
}
