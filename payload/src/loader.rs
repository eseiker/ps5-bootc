//! Start Linux: ps5-linux-loader, sent to the ELF loader.
use crate::config::{CMDLINE_BUF, CPIO_BUF, DATA_DIR_BUF, ELF_LOADER, RETRY_WAIT, TRIES};
use crate::settings::{data_dir, data_dir_str};
use crate::{compat, databoot, disk, handoff, log, ps5os, registry, site};
use ps5_bootc_common::cmdline;
use sha2::Digest;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;

/// The loader from PS5_BOOTC_LOADER at build time, zstd-compressed; empty: downloaded from the site.
const LOADER: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/ps5-linux-loader.elf.zst"));

/// A buffer the patched loader declares as `marker` and the room after it (payload/loader/*.patch).
struct Slot {
    marker: &'static [u8],
    size: usize,
    what: &'static str,
}

const DATA_DIR: Slot =
    Slot { marker: b"PS5BOOTC_DATA_DIR=", size: DATA_DIR_BUF, what: "another folder for the boot files" };
const CMDLINE: Slot = Slot { marker: b"PS5BOOTC_CMDLINE=", size: CMDLINE_BUF, what: "kernel arguments for one start" };
const CPIO: Slot = Slot { marker: b"PS5BOOTC_CPIO=", size: CPIO_BUF, what: "files for Linux" };

/// The longest data_dir= the loader takes.
pub const DATA_DIR_MAX: usize = DATA_DIR_BUF - DATA_DIR.marker.len() - 1;

impl Slot {
    /// The room after the marker in `elf`; None: this loader has no such marker.
    fn room<'a>(&self, elf: &'a mut [u8]) -> Option<&'a mut [u8]> {
        let at = elf.windows(self.marker.len()).position(|w| w == self.marker)? + self.marker.len();
        let end = (at + self.size - self.marker.len()).min(elf.len());
        Some(&mut elf[at..end])
    }

    /// The room for `len` bytes after the marker. Ok(None): this loader has no such marker.
    fn room_for<'a>(&self, elf: &'a mut [u8], len: usize) -> Result<Option<&'a mut [u8]>, String> {
        match self.room(elf) {
            Some(room) if len > room.len() => Err(format!("{} ({len} bytes) do not fit the loader", self.what)),
            room => Ok(room),
        }
    }

    /// A C string after the marker, in place of what was there. Ok(false): no such marker.
    fn put_str(&self, elf: &mut [u8], v: &str) -> Result<bool, String> {
        let Some(room) = self.room_for(elf, v.len() + 1)? else { return Ok(false) };
        room.fill(0);
        room[..v.len()].copy_from_slice(v.as_bytes());
        Ok(true)
    }

    /// `data` after the marker, its size first (8 bytes, little-endian). Ok(false): no such marker.
    fn put_sized(&self, elf: &mut [u8], data: &[u8]) -> Result<bool, String> {
        let Some(room) = self.room_for(elf, 8 + data.len())? else { return Ok(false) };
        room[..8].copy_from_slice(&(data.len() as u64).to_le_bytes());
        room[8..8 + data.len()].copy_from_slice(data);
        Ok(true)
    }
}

/// The page's choice for one start: a root and an entry.
#[derive(serde::Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct Once {
    root: String,
    entry: String,
}

impl Once {
    /// psboot.root= and psboot.entry= for this start.
    pub fn args(&self) -> Result<String, String> {
        let ok = |v: &str| v.len() <= 200 && v.bytes().all(|c| c.is_ascii_alphanumeric() || b"=-_.:/+~@".contains(&c));
        let mut out = vec![];
        for (k, arg, v) in [("root", cmdline::ROOT, &self.root), ("entry", "psboot.entry", &self.entry)] {
            match v.trim() {
                "" => {}
                v if ok(v) => out.extend(compat::stage1_args(arg, v)),
                v => return Err(format!("{k} {v}: letters, digits or =-_.:/+~@")),
            }
        }
        Ok(out.join(" "))
    }
}

/// The sha256 of the loader on the site, from the build that published it.
fn pinned() -> Option<String> {
    let sum = option_env!("PS5_BOOTC_LOADER_SHA256").map(str::to_string);
    #[cfg(not(target_vendor = "sie"))]
    let sum = sum.or_else(|| std::env::var("PS5_BOOTC_LOADER_SHA256").ok());
    sum
}

/// The loader from the site, if it is the one this payload was built with.
fn download() -> Result<Vec<u8>, String> {
    let want = pinned().ok_or("this payload has no ps5-linux-loader built in, nor its sha256 to check a download")?;
    let elf = registry::get_bytes(&site("ps5-linux-loader.elf"))?;
    let got = format!("{:x}", sha2::Sha256::digest(&elf));
    if got != want {
        return Err(format!(
            "the downloaded ps5-linux-loader is not the one this payload was built for (sha256 {got})"
        ));
    }
    Ok(elf)
}

fn loader() -> Result<Vec<u8>, String> {
    let elf = if LOADER.is_empty() {
        download()?
    } else {
        let mut elf = vec![];
        ruzstd::decoding::StreamingDecoder::new(LOADER)
            .map_err(|e| e.to_string())
            .and_then(|mut d| std::io::Read::read_to_end(&mut d, &mut elf).map_err(|e| e.to_string()))
            .map_err(|e| format!("the built-in loader: {e}"))?;
        elf
    };
    if !elf.starts_with(b"\x7fELF") {
        return Err("ps5-linux-loader is not an ELF file".into());
    }
    Ok(elf)
}

fn elf_loader() -> Result<TcpStream, String> {
    for _ in 0..TRIES {
        match TcpStream::connect(ELF_LOADER) {
            Ok(s) => return Ok(s),
            Err(_) => std::thread::sleep(RETRY_WAIT),
        }
    }
    Err(format!("no ELF loader at {ELF_LOADER}"))
}

pub fn start(once: &str) -> Result<(), String> {
    if let Err(e) = databoot::refresh_settings() {
        log(&format!("installer settings left as they were: {e}"));
    }
    let mut elf = loader()?;
    let dir = data_dir_str();
    if !DATA_DIR.put_str(&mut elf, &dir)? && dir != crate::config::DATA_DIR {
        compat::missing_marker(DATA_DIR.what, false)?;
    }
    if !once.is_empty() {
        if !CMDLINE.put_str(&mut elf, once)? {
            compat::missing_marker(CMDLINE.what, true)?;
        }
        log(&format!("for this start: {once}"));
    }
    let (boot, from_data) = disk::fat_dir().map_or_else(|| (data_dir(), true), |d| (d, false));
    ps5os::dump(&boot);
    // The pairings go in memory: none in a file, where loaders before this one put them.
    for dir in disk::fat_dir().into_iter().chain([data_dir()]) {
        let _ = std::fs::remove_file(dir.join(handoff::BT_SYNC));
    }
    let mut cpio = handoff::archive(&boot, from_data);
    let put = CPIO.put_sized(&mut elf, &cpio);
    cpio.fill(0);
    if !put? {
        compat::missing_marker(CPIO.what, false)?;
    }
    let mut sock = match elf_loader() {
        Ok(s) => s,
        Err(e) => {
            elf.fill(0);
            return Err(e);
        }
    };
    let m2 = ps5os::unmount_m2();
    let sent = sock.write_all(&elf);
    elf.fill(0);
    sent.map_err(|e| format!("send: {e}"))?;
    log("ps5-linux-loader is running; Linux starts in a moment");
    // The ELF loader hands the connection to the loader as its stdout.
    std::thread::spawn(move || {
        for line in BufReader::new(sock).lines().map_while(Result::ok) {
            log(&format!("loader: {}", line.trim_end()));
            // "Going to rest mode in 5 seconds": once more if the M.2 was busy.
            if !m2 && line.contains("rest mode") {
                ps5os::unmount_m2();
            }
        }
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::USB_DIRS;

    const PATCHES: [&str; 2] = [include_str!("../loader/data-path.patch"), include_str!("../loader/initrd-cpio.patch")];

    /// The size of the loader's `char name[size]`, as `n` or `n << m`.
    fn declared(name: &str) -> usize {
        let line = PATCHES.iter().flat_map(|p| p.lines()).find(|l| l.starts_with(&format!("+char {name}["))).unwrap();
        let size = line.split_once('[').unwrap().1.split_once(']').unwrap().0;
        let n = |v: &str| v.trim().trim_end_matches('u').parse::<usize>().unwrap();
        size.split_once("<<").map_or_else(|| n(size), |(a, b)| n(a) << n(b))
    }

    #[test]
    fn slots_match_the_loader() {
        for (slot, name) in [(DATA_DIR, "ps5bootc_data_dir"), (CMDLINE, "ps5bootc_cmdline"), (CPIO, "ps5bootc_cpio")] {
            assert_eq!(declared(name), slot.size, "{name}");
            let marker = String::from_utf8(slot.marker.to_vec()).unwrap();
            assert!(PATCHES.iter().any(|p| p.contains(&format!("\"{marker}"))), "{marker}");
        }
    }

    #[test]
    fn usb_dirs_in_the_loader_order() {
        let list = PATCHES[0].split("file_paths[] = {").nth(1).unwrap().split("};").next().unwrap();
        let dirs: Vec<&str> = list.split('"').skip(1).step_by(2).filter(|d| d.starts_with("/mnt/")).collect();
        assert_eq!(dirs, USB_DIRS);
    }

    #[test]
    fn slot_put() {
        let mut elf = b"..PS5BOOTC_CMDLINE=old\0\0\0\0\0\0\0\0rest".to_vec();
        let slot = Slot { marker: b"PS5BOOTC_CMDLINE=", size: 17 + 8, what: "x" };
        assert_eq!(slot.put_str(&mut elf, "new"), Ok(true));
        assert_eq!(&elf[..], b"..PS5BOOTC_CMDLINE=new\0\0\0\0\0\0\0\0rest");
        assert!(slot.put_str(&mut elf, "8 bytes!").is_err(), "no room for the NUL");
        assert_eq!(Slot { marker: b"NONE=", ..slot }.put_str(&mut elf, "x"), Ok(false));
    }
}
