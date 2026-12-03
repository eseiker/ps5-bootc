//! The boot files in data_dir= (/data/ps5-linux/), where our loader looks when no USB drive has them.
use crate::settings::{self, conf, data_dir, data_dir_str, install_conf, with_label, with_root};
use crate::{disk, log, registry};
use ps5_bootc_common::conf::{INSTALL, get};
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
    let mut out = Vec::new();
    for (ino, mode, name, data) in [(1, 0o100600, name, data), (0, 0, "TRAILER!!!", &[][..])] {
        // ino, mode, uid, gid, nlink, mtime, filesize, 4 x dev, namesize, check
        out.extend(b"070701");
        for v in [ino, mode, 0, 0, 1, 0, data.len(), 0, 0, 0, 0, name.len() + 1, 0] {
            out.extend(format!("{v:08X}").bytes());
        }
        out.extend(name.bytes().chain([0]));
        out.resize(out.len().next_multiple_of(4), 0);
        out.extend(data);
        out.resize(out.len().next_multiple_of(4), 0);
    }
    out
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

/// What the loader starts, the installer aside: U-Boot and an ESP image with the
/// kernel and stage-1 when ps5-boot has them, so the OS gets UEFI; else those two.
fn booting(files: &HashMap<String, Vec<u8>>) -> (&[u8], &[u8]) {
    match (files.get("uboot-shim"), files.get("esp.img")) {
        (Some(shim), Some(esp)) => (shim, esp),
        _ => (&files["bzImage"], &files["initrd.img"]),
    }
}

fn after_settings(b: &[u8]) -> Option<&[u8]> {
    fn hex(h: &[u8], i: usize) -> Option<usize> {
        usize::from_str_radix(std::str::from_utf8(h.get(6 + i * 8..14 + i * 8)?).ok()?, 16).ok()
    }
    let mut p = 0;
    loop {
        let h = b.get(p..p + 110).filter(|h| h.starts_with(b"070701"))?;
        let (size, namesize) = (hex(h, 6)?, hex(h, 11)?);
        let name = b.get(p + 110..p + 109 + namesize)?;
        if p == 0 && name != INSTALL.as_bytes() {
            return None;
        }
        p = (p + 110 + namesize).next_multiple_of(4) + size;
        p = p.next_multiple_of(4);
        if name == b"TRAILER!!!" {
            return b.get(p..);
        }
    }
}

pub fn refresh_settings() -> Result<(), String> {
    let path = data_dir().join("initrd.img");
    let Ok(initrd) = std::fs::read(&path) else { return Ok(()) };
    let Some(rest) = after_settings(&initrd) else { return Ok(()) };
    let (conf, _) = install_conf()?;
    let (text, _) = settings::installer(&conf);
    write("initrd.img", &[&cpio(INSTALL, text.as_bytes()), rest])?;
    let cmdline = std::fs::read_to_string(data_dir().join("cmdline.txt")).unwrap_or_default();
    write("cmdline.txt", &[with_label(&cmdline).as_bytes()])?;
    log("installer settings from /data/ps5-bootc.conf");
    Ok(())
}

pub fn update(r: &str) -> Result<(), String> {
    let files = boot_files(r)?;
    let mut places = 0;
    let (kernel, initrd) = booting(&files);
    if let Some(dir) = disk::fat_dir() {
        write_in(&dir, "bzImage", &[kernel])?;
        write_in(&dir, "initrd.img", &[initrd])?;
        write_in(&dir, "install.img", &[&files["install.img"]])?;
        log(&format!("updated bzImage, initrd.img and install.img in {}", dir.display()));
        places += 1;
    }
    if data_dir().join("bzImage").exists() {
        let old = std::fs::read(data_dir().join("initrd.img")).unwrap_or_default();
        match after_settings(&old) {
            Some(_) => {
                let (text, _) = settings::installer(&install_conf()?.0);
                write("bzImage", &[&files["bzImage"]])?;
                write("initrd.img", &[&cpio(INSTALL, text.as_bytes()), &files["install.img"]])?;
            }
            None => {
                write("bzImage", &[kernel])?;
                write("initrd.img", &[initrd])?;
            }
        }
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
    std::fs::read(data_dir().join("initrd.img")).is_ok_and(|b| after_settings(&b).is_some())
}

/// The boot files from ps5-boot; `install`: with the installer for image= in the settings.
pub fn run(install: bool) -> Result<(), String> {
    let conf = conf();
    let files = boot_files(get(&conf, "boot").unwrap_or(""))?;
    let mut ssid = None;
    let image = if install {
        let (conf, image) = install_conf()?;
        let text;
        (text, ssid) = settings::installer(&conf);
        write("initrd.img", &[&cpio(INSTALL, text.as_bytes()), &files["install.img"]])?;
        write("bzImage", &[&files["bzImage"]])?;
        Some(image)
    } else {
        let (kernel, initrd) = booting(&files);
        write("initrd.img", &[initrd])?;
        write("bzImage", &[kernel])?;
        None
    };
    let old = std::fs::read_to_string(data_dir().join("cmdline.txt")).ok().filter(|s| !s.trim().is_empty());
    let new = files.get("cmdline.txt").map(|b| String::from_utf8_lossy(b).into_owned());
    let fit = if install { with_label } else { with_root };
    write("cmdline.txt", &[fit(&old.or(new).unwrap_or_default()).as_bytes()])?;
    if let Some(v) = files.get("vram.txt").filter(|_| !data_dir().join("vram.txt").exists()) {
        write("vram.txt", &[v])?;
    }
    let Some(image) = image else {
        crate::toast("Boot files ready. Start Linux to boot the Linux on the M.2 SSD.");
        return Ok(());
    };
    let net = ssid.map_or(String::new(), |s| format!(" or in reach of the Wi-Fi {s}"));
    log(&format!(
        "The boot files and the installer for {image} are in {}. Start Linux with the ethernet cable in{net}: \
         if the M.2 SSD has no Linux yet, it ERASES the SSD, installs the image and boots it.",
        data_dir_str()
    ));
    crate::toast("Boot files ready. Start Linux to install to the M.2 SSD.");
    Ok(())
}
