//! The loader's files in /data/ps5-linux/, where our loader looks when no
//! stick has them, so Linux on the M.2 SSD starts without a stick: copied
//! from the stick, or without one, the kernel and the installer out of the
//! image named in ps5-install.txt.
use crate::registry::{Image, find};
use crate::{disk, log, sys};
use std::path::{Path, PathBuf};

pub const ROOT_ARG: &str = "ps5boot.root=LABEL=ps5root-m2";

pub fn data_dir() -> PathBuf {
    sys("/data/ps5-linux/")
}

/// Through a temporary file, so a failed run leaves the old one.
fn write(name: &str, parts: &[&[u8]]) -> Result<(), String> {
    let dir = data_dir();
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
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

fn from_network() -> Result<(), String> {
    let (mut conf, image) = install_conf()?;
    let blob = find(&image)?;
    log(&format!("getting the boot files of {}", blob.title));
    let mut img = Image::new(&blob);
    img.src.show = Some(0);
    let files = crate::fat::boot_files(&mut img)?;
    log(&format!("{} of {} MiB downloaded", img.src.pos >> 20, blob.size >> 20));
    let kernel = files.get("bzImage").filter(|k| k.len() > 0x210 && &k[0x202..0x206] == b"HdrS");
    let kernel = kernel.ok_or_else(|| format!("{} has no kernel", blob.title))?;
    let inst = files.get("install.img").filter(|i| i.starts_with(&[0x28, 0xb5, 0x2f, 0xfd]));
    let inst = inst.ok_or_else(|| format!("{} has no installer (install.img) yet", blob.title))?;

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
    conf.push(format!("time={now}"));
    let settings = conf.iter().map(|l| format!("{l}\n")).collect::<String>();
    write("bzImage", &[kernel])?;
    write("initrd.img", &[&cpio("ps5-install.conf", settings.as_bytes()), inst])?;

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
        "The boot files of {} are in /data/ps5-linux. Start Linux with the ethernet cable in{net}: \
         if the M.2 SSD has no Linux yet, it ERASES the SSD, installs the image and boots it.",
        blob.title
    ));
    crate::toast("Boot files ready. Start Linux to install to the M.2 SSD.");
    Ok(())
}
