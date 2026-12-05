//! Start Linux: ps5-linux-loader, sent to the ELF loader on port 9021.
use crate::settings::{DATA_DIR, data_dir, data_dir_str};
use crate::{databoot, disk, handoff, log, ps5os, registry, site};
use ps5_bootc_common::cmdline;
use serde_json::Value;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::time::Duration;

// zstd: the room for the archive makes it 8 MiB bigger.
const LOADER: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/ps5-linux-loader.elf.zst"));
const CPIO: &[u8] = b"PS5BOOTC_CPIO=";
const CPIO_ROOM: usize = 8 << 20;

/// Puts `v` after `mark` in the loader, into its `size`-byte buffer. false: no such marker.
fn put_after(elf: &mut [u8], mark: &[u8], size: usize, v: &str) -> Result<bool, String> {
    let Some(at) = elf.windows(mark.len()).position(|w| w == mark).map(|p| p + mark.len()) else { return Ok(false) };
    let end = (at + size - mark.len()).min(elf.len());
    if v.len() >= end - at {
        return Err(format!("{v} does not fit the loader"));
    }
    elf[at..end].fill(0);
    elf[at..at + v.len()].copy_from_slice(v.as_bytes());
    Ok(true)
}

/// `cpio`, with its size in front, after the marker in the loader. false: no such marker.
fn put_cpio(elf: &mut [u8], cpio: &[u8]) -> Result<bool, String> {
    let Some(at) = elf.windows(CPIO.len()).position(|w| w == CPIO).map(|p| p + CPIO.len()) else { return Ok(false) };
    let end = (at + CPIO_ROOM - CPIO.len()).min(elf.len());
    if 8 + cpio.len() > end - at {
        return Err(format!("{} bytes of files for Linux do not fit the loader", cpio.len()));
    }
    elf[at..at + 8].copy_from_slice(&(cpio.len() as u64).to_le_bytes());
    elf[at + 8..at + 8 + cpio.len()].copy_from_slice(cpio);
    Ok(true)
}

/// psboot.root= and psboot.entry= for one start, from the page's choice; also as a
/// stage-1 from before reads them.
pub fn once_args(a: &Value) -> Result<String, String> {
    let ok = |v: &str| v.len() <= 200 && v.bytes().all(|c| c.is_ascii_alphanumeric() || b"=-_.:/+~@".contains(&c));
    let mut out = vec![];
    for (k, arg) in [("root", cmdline::ROOT), ("entry", "psboot.entry")] {
        match a[k].as_str().map(str::trim).filter(|v| !v.is_empty()) {
            Some(v) if ok(v) => out.extend([cmdline::old(arg, v), format!("{arg}={v}")]),
            Some(v) => return Err(format!("{k} {v}: letters, digits or =-_.:/+~@")),
            None => {}
        }
    }
    Ok(out.join(" "))
}

pub fn start(once: &str) -> Result<(), String> {
    if let Err(e) = databoot::refresh_settings() {
        log(&format!("installer settings left as they were: {e}"));
    }
    let elf = if LOADER.is_empty() {
        registry::get_bytes(&site("ps5-linux-loader.elf"))?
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
    let (mut elf, dir) = (elf, data_dir_str());
    if !put_after(&mut elf, b"PS5BOOTC_DATA_DIR=", 192, &dir)? && dir != DATA_DIR {
        log(&format!("this loader always looks in {}, not {dir}", DATA_DIR));
    }
    if !once.is_empty() {
        if !put_after(&mut elf, b"PS5BOOTC_CMDLINE=", 512, once)? {
            return Err("this ps5-linux-loader cannot take kernel arguments for one start".into());
        }
        log(&format!("for this start: {once}"));
    }
    let (boot, from_data) = disk::fat_dir().map_or_else(|| (data_dir(), true), |d| (d, false));
    ps5os::dump(&boot);
    let mut cpio = handoff::archive(&boot, from_data);
    let put = put_cpio(&mut elf, &cpio);
    cpio.fill(0);
    if !put? {
        log("this ps5-linux-loader takes no files for Linux");
    }
    let mut sock = None;
    for _ in 0..20 {
        match TcpStream::connect("127.0.0.1:9021") {
            Ok(s) => {
                sock = Some(s);
                break;
            }
            Err(_) => std::thread::sleep(Duration::from_millis(250)),
        }
    }
    let Some(mut sock) = sock else {
        elf.fill(0);
        return Err("no ELF loader on port 9021".into());
    };
    ps5os::unmount_m2();
    let sent = sock.write_all(&elf);
    elf.fill(0);
    sent.map_err(|e| format!("send: {e}"))?;
    log("ps5-linux-loader is running; Linux starts in a moment");
    // The ELF loader hands the connection to the loader as its stdout.
    std::thread::spawn(move || {
        for line in BufReader::new(sock).lines().map_while(Result::ok) {
            log(&format!("loader: {}", line.trim_end()));
            // "Going to rest mode in 5 seconds": PS5 OS may have mounted the M.2 again.
            if line.contains("rest mode") {
                ps5os::unmount_m2();
                ps5os::remount_internal_ro();
            }
        }
    });
    Ok(())
}
