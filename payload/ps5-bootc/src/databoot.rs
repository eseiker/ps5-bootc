//! The loader's files in /data/ps5-linux/, where our loader looks when no
//! stick has them, so Linux on the M.2 SSD starts without a stick: copied
//! from the stick, or without one, the kernel and the installer from the
//! boot files on ghcr.io. Also updates the boot files on the stick and in
//! /data/ps5-linux/ from there.
use crate::{disk, log, registry, sys};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

pub const ROOT_ARG: &str = "ps5boot.root=LABEL=ps5root-m2";
/// bzImage, initrd.img (stage-1), install.img (stage-1 and the installer),
/// cmdline.txt and vram.txt; :latest from main, :pr-<n> from a pull request.
pub const BOOT_FILES: &str = "ghcr.io/eseiker/ps5-boot";

pub fn data_dir() -> PathBuf {
    sys("/data/ps5-linux/")
}

fn write(name: &str, parts: &[&[u8]]) -> Result<(), String> {
    write_in(&data_dir(), name, parts)
}

/// Through a temporary file, so a failed run leaves the old one.
fn write_in(dir: &Path, name: &str, parts: &[&[u8]]) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let (dst, tmp) = (dir.join(name), dir.join(format!("{name}.new")));
    let r = std::fs::write(&tmp, parts.concat())
        .and_then(|_| std::fs::File::open(&tmp)?.sync_all())
        .and_then(|_| std::fs::rename(&tmp, &dst));
    if r.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    r.map_err(|e| format!("{}: {e}", dst.display()))
}

pub fn run() -> Result<(), String> {
    match disk::fat_dir() {
        Some(d) => from_stick(&d),
        None => from_network(),
    }
}

fn from_stick(dir: &Path) -> Result<(), String> {
    let cmdline = std::fs::read_to_string(dir.join("cmdline.txt")).map_err(|e| format!("{}cmdline.txt: {e}", dir.display()))?;
    if !cmdline.contains("ps5boot.root=") {
        return Err(format!(
            "{}cmdline.txt has no ps5boot.root=, so stage-1 would look for the root on the stick. \
             Install to the M.2 SSD first (sudo ps5-m2-install install on Linux).",
            dir.display()
        ));
    }
    for (i, name) in ["bzImage", "initrd.img", "cmdline.txt", "vram.txt", "path-override.txt"].iter().enumerate() {
        match std::fs::read(dir.join(name)) {
            Ok(b) => write(name, &[&b])?,
            Err(_) if i >= 3 => continue,
            Err(e) => return Err(format!("{}{name}: {e}", dir.display())),
        }
        log(&format!("copied {name}"));
    }
    crate::toast("Boot files copied to /data/ps5-linux. Without a stick, Linux now starts from there.");
    Ok(())
}

/// key=value lines of ps5-install.txt.
fn install_conf() -> Result<(Vec<String>, String), String> {
    let path = data_dir().join("ps5-install.txt");
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    let lines: Vec<String> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#') && l.contains('='))
        .map(str::to_string)
        .collect();
    let image = lines.iter().find_map(|l| l.strip_prefix("image=")).map(str::to_string);
    image.map(|i| (lines.clone(), i)).ok_or_else(|| format!("no stick, and no image= in {}", path.display()))
}

/// A newc cpio archive with one file, which the kernel unpacks in front of
/// the initramfs.
fn cpio(name: &str, data: &[u8]) -> Vec<u8> {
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

/// A tag (latest, pr-34) or a whole reference; empty: latest.
fn boot_ref(r: &str) -> String {
    match r.trim() {
        "" => format!("{BOOT_FILES}:latest"),
        r if r.contains('/') => r.to_string(),
        tag => format!("{BOOT_FILES}:{tag}"),
    }
}

fn boot_files(r: &str) -> Result<HashMap<String, Vec<u8>>, String> {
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

/// The installer's settings: ps5-install.txt, the Wi-Fi of the PS5 settings
/// unless it names one, and the time.
fn settings(mut conf: Vec<String>) -> (String, Option<String>) {
    let ssid = match conf.iter().find_map(|l| l.strip_prefix("wifi_ssid=")) {
        Some(s) => Some(s.to_string()),
        None => crate::wifi().map(|(s, psk)| {
            conf.push(format!("wifi_ssid={s}"));
            conf.push(format!("wifi_psk={psk}"));
            s
        }),
    };
    // No clock for Linux on the PS5 before the network, and TLS needs one.
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    conf.retain(|l| !l.starts_with("time="));
    conf.push(format!("time={now}"));
    (conf.iter().map(|l| format!("{l}\n")).collect(), ssid)
}

/// What follows the settings cpio at the start of an initrd.img, if it has one.
fn after_settings(b: &[u8]) -> Option<&[u8]> {
    fn hex(h: &[u8], i: usize) -> Option<usize> {
        usize::from_str_radix(std::str::from_utf8(h.get(6 + i * 8..14 + i * 8)?).ok()?, 16).ok()
    }
    let mut p = 0;
    loop {
        let h = b.get(p..p + 110).filter(|h| h.starts_with(b"070701"))?;
        let (size, namesize) = (hex(h, 6)?, hex(h, 11)?);
        let name = b.get(p + 110..p + 109 + namesize)?;
        if p == 0 && name != b"ps5-install.conf" {
            return None;
        }
        p = (p + 110 + namesize).next_multiple_of(4) + size;
        p = p.next_multiple_of(4);
        if name == b"TRAILER!!!" {
            return b.get(p..);
        }
    }
}

/// Before Linux starts: the settings in /data/ps5-linux/initrd.img from
/// ps5-install.txt as it is now, with the time.
pub fn refresh_settings() -> Result<(), String> {
    let path = data_dir().join("initrd.img");
    let Ok(initrd) = std::fs::read(&path) else { return Ok(()) };
    let Some(rest) = after_settings(&initrd) else { return Ok(()) };
    let (conf, _) = install_conf()?;
    let (settings, _) = settings(conf);
    write("initrd.img", &[&cpio("ps5-install.conf", settings.as_bytes()), rest])?;
    log("installer settings from ps5-install.txt");
    Ok(())
}

/// The boot files of a tag on the stick and in /data/ps5-linux/, where
/// there are some. cmdline.txt and vram.txt stay.
pub fn update(r: &str) -> Result<(), String> {
    let files = boot_files(r)?;
    let mut places = 0;
    if let Some(dir) = disk::fat_dir() {
        for name in ["bzImage", "initrd.img", "install.img"] {
            write_in(&dir, name, &[&files[name]])?;
        }
        log(&format!("updated bzImage, initrd.img and install.img in {}", dir.display()));
        places += 1;
    }
    if data_dir().join("bzImage").exists() {
        let old = std::fs::read(data_dir().join("initrd.img")).unwrap_or_default();
        write("bzImage", &[&files["bzImage"]])?;
        match after_settings(&old) {
            Some(_) => {
                let (settings, _) = settings(install_conf()?.0);
                write("initrd.img", &[&cpio("ps5-install.conf", settings.as_bytes()), &files["install.img"]])?;
            }
            None => write("initrd.img", &[&files["initrd.img"]])?,
        }
        log(&format!("updated bzImage and initrd.img in {}", data_dir().display()));
        places += 1;
    }
    if places == 0 {
        return Err("no stick and nothing in /data/ps5-linux to update".into());
    }
    crate::toast("Boot files updated.");
    Ok(())
}

fn from_network() -> Result<(), String> {
    let (conf, image) = install_conf()?;
    let boot = conf.iter().find_map(|l| l.strip_prefix("boot=")).unwrap_or("").to_string();
    let files = boot_files(&boot)?;
    let (settings, ssid) = settings(conf);
    write("bzImage", &[&files["bzImage"]])?;
    write("initrd.img", &[&cpio("ps5-install.conf", settings.as_bytes()), &files["install.img"]])?;

    // One already there may carry the user's own arguments.
    let old = std::fs::read_to_string(data_dir().join("cmdline.txt")).ok().filter(|s| !s.trim().is_empty());
    let new = files.get("cmdline.txt").map(|b| String::from_utf8_lossy(b).into_owned());
    let mut cmdline = old.or(new).unwrap_or_default().lines().next().unwrap_or("").trim().to_string();
    if !cmdline.contains("ps5boot.root=") {
        cmdline = format!("{cmdline} {ROOT_ARG}").trim().to_string();
    }
    write("cmdline.txt", &[cmdline.as_bytes(), b"\n"])?;
    if let Some(v) = files.get("vram.txt").filter(|_| !data_dir().join("vram.txt").exists()) {
        write("vram.txt", &[v])?;
    }
    let net = ssid.map_or(String::new(), |s| format!(" or in reach of the Wi-Fi {s}"));
    log(&format!(
        "The boot files and the installer for {} are in /data/ps5-linux. Start Linux with the ethernet cable in{net}: \
         if the M.2 SSD has no Linux yet, it ERASES the SSD, installs the image and boots it.",
        image
    ));
    crate::toast("Boot files ready. Start Linux to install to the M.2 SSD.");
    Ok(())
}
