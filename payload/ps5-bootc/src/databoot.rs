//! data_dir= (/data/ps5-linux/): where our loader looks when no USB drive has the boot files.
use crate::{disk, log, registry, sys};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

pub const DATA_DIR: &str = "/data/ps5-linux/";
/// The installer's settings inside initrd.img; stage-1 also reads the old name.
pub const INITRD_CONF: &str = "ps5-bootc-install.conf";
const OLD_INITRD_CONF: &[u8] = b"ps5-install.conf";

/// The M.2 SSD's root: label= in the settings, else ps5root-m2.
fn root_arg() -> String {
    format!("ps5boot.root=LABEL={}", conf_get(&conf(), "label").unwrap_or("ps5root-m2"))
}

/// The settings: /data/ps5-bootc.conf.
pub fn conf_path() -> PathBuf {
    sys("/data/ps5-bootc.conf")
}

/// What the loader can take: under /data/, at most 173 bytes (its buffer), plain characters.
pub fn valid_data_dir(d: &str) -> bool {
    d.starts_with("/data/")
        && d.len() < 173
        && !d.split('/').any(|c| c == ".." || c == ".")
        && d.bytes().all(|c| c.is_ascii_alphanumeric() || b"-_./".contains(&c))
}

/// data_dir= in the settings, with a slash at the end.
pub fn data_dir_str() -> String {
    let conf = conf();
    let d = conf_get(&conf, "data_dir").filter(|d| valid_data_dir(d)).unwrap_or(DATA_DIR);
    format!("{}/", d.trim_end_matches('/'))
}

pub fn data_dir() -> PathBuf {
    sys(&data_dir_str())
}

fn write(name: &str, parts: &[&[u8]]) -> Result<(), String> {
    write_in(&data_dir(), name, parts)
}

pub fn write_in(dir: &Path, name: &str, parts: &[&[u8]]) -> Result<(), String> {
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

/// The loader reads one line: every word on it.
pub fn one_line(cmdline: &str) -> String {
    cmdline.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// One line, with the M.2 SSD's root unless it names one.
pub fn with_root(cmdline: &str) -> String {
    let line = one_line(cmdline);
    if line.contains("ps5boot.root=") { format!("{line}\n") } else { format!("{line} {}\n", root_arg()).trim_start().to_string() }
}

/// One line, booting the root label= has the installer make.
fn with_label(cmdline: &str) -> String {
    let line = one_line(cmdline);
    if conf_get(&conf(), "label").is_none() {
        return with_root(&line);
    }
    let root = root_arg();
    let words: Vec<&str> = line.split_whitespace().filter(|a| !a.starts_with("ps5boot.root=")).chain([root.as_str()]).collect();
    format!("{}\n", words.join(" "))
}

pub fn conf() -> Vec<String> {
    let path = conf_path();
    let old = sys(DATA_DIR).join("ps5-install.txt");
    if !path.exists() && old.exists() {
        match std::fs::rename(&old, &path) {
            Ok(()) => log(&format!("moved {} to {}", old.display(), path.display())),
            Err(e) => log(&format!("{}: {e}", old.display())),
        }
    }
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#') && l.contains('=')).map(str::to_string).collect()
}

pub fn conf_get<'a>(conf: &'a [String], key: &str) -> Option<&'a str> {
    conf.iter().find_map(|l| l.strip_prefix(key)?.strip_prefix('=')).filter(|v| !v.is_empty())
}

fn install_conf() -> Result<(Vec<String>, String), String> {
    let conf = conf();
    let image = conf_get(&conf, "image").map(str::to_string);
    image.map(|i| (conf, i)).ok_or_else(|| "no image picked for the M.2 SSD (image= in /data/ps5-bootc.conf)".into())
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

pub fn settings(mut conf: Vec<String>) -> (String, Option<String>) {
    let ssid = match conf.iter().find_map(|l| l.strip_prefix("wifi_ssid=")) {
        Some(s) => Some(s.to_string()),
        None => crate::wifi().map(|(s, psk)| {
            conf.push(format!("wifi_ssid={s}"));
            conf.push(format!("wifi_psk={psk}"));
            s
        }),
    };
    // Linux on the PS5 has no clock before the network, and TLS needs one.
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    conf.retain(|l| !l.starts_with("time="));
    conf.push(format!("time={now}"));
    (conf.iter().map(|l| format!("{l}\n")).collect(), ssid)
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
        if p == 0 && name != INITRD_CONF.as_bytes() && name != OLD_INITRD_CONF {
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
    let (settings, _) = settings(conf);
    write("initrd.img", &[&cpio(INITRD_CONF, settings.as_bytes()), rest])?;
    let cmdline = std::fs::read_to_string(data_dir().join("cmdline.txt")).unwrap_or_default();
    write("cmdline.txt", &[with_label(&cmdline).as_bytes()])?;
    log("installer settings from /data/ps5-bootc.conf");
    Ok(())
}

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
                write("initrd.img", &[&cpio(INITRD_CONF, settings.as_bytes()), &files["install.img"]])?;
            }
            None => write("initrd.img", &[&files["initrd.img"]])?,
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
    let files = boot_files(conf_get(&conf, "boot").unwrap_or(""))?;
    let mut ssid = None;
    let image = if install {
        let (conf, image) = install_conf()?;
        let text;
        (text, ssid) = settings(conf);
        write("initrd.img", &[&cpio(INITRD_CONF, text.as_bytes()), &files["install.img"]])?;
        Some(image)
    } else {
        write("initrd.img", &[&files["initrd.img"]])?;
        None
    };
    write("bzImage", &[&files["bzImage"]])?;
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

/// The installer's settings from the page; a key it leaves out stays as it is.
pub fn save_settings(args: &serde_json::Value) -> Result<(), String> {
    conf();
    let path = conf_path();
    let mut lines: Vec<String> = std::fs::read_to_string(&path).unwrap_or_default().lines().map(str::to_string).collect();
    for key in ["image", "boot", "dryrun", "wifi_ssid", "wifi_psk", "filesystem", "label", "data_dir"] {
        let v = match &args[key] {
            serde_json::Value::String(s) if key.starts_with("wifi") => s.clone(),
            serde_json::Value::String(s) if key == "image" => crate::images::normalize(s),
            serde_json::Value::String(s) => s.trim().to_string(),
            serde_json::Value::Bool(b) => if *b { "1" } else { "" }.to_string(),
            _ => continue,
        };
        if v.contains(['\n', '\r']) {
            return Err(format!("{key} has a line break"));
        }
        if key == "filesystem" && !["", "ext4", "btrfs", "xfs"].contains(&v.as_str()) {
            return Err(format!("filesystem {v}: ext4, btrfs or xfs"));
        }
        if key == "label" && (v.len() > 12 || !v.bytes().all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))) {
            return Err(format!("label {v}: up to 12 letters, digits, -, _ or ."));
        }
        if key == "data_dir" && !v.is_empty() && !valid_data_dir(&v) {
            return Err(format!("folder {v}: under /data/, letters, digits, -, _, . or /"));
        }
        lines.retain(|l| l.split_once('=').is_none_or(|(k, _)| k.trim() != key));
        if !v.is_empty() {
            lines.push(format!("{key}={v}"));
        }
    }
    let dir = path.parent().unwrap_or(Path::new("/"));
    write_in(dir, "ps5-bootc.conf", &[lines.iter().map(|l| format!("{l}\n")).collect::<String>().as_bytes()])?;
    log(&format!("saved {}", path.display()));
    Ok(())
}
