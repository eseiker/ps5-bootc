//! The installer stage-1 runs (README): the M.2 SSD, or with target=usb
//! the USB drive. Exit 2: no network, stage-1 reboots.
use crate::m2::{disk_path, esp, init, install, part_name};
use crate::net::{ADDR, WPA_LOG, network};
use crate::root::Root;
use crate::{Res, env, log, me, usb, wait_for};
use ps5_bootc_common::conf::{self, get, on};
use ps5_bootc_common::root::{M2_ROOT, USB_ROOT};
use ps5_bootc_registry::{find, find_layer};
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::process::{Command, Stdio, exit};
use std::thread::sleep;
use std::time::Duration;

pub const LOG: &str = "/tmp/ps5-bootc-install.log";
const PORT: u16 = 8085;
/// psboot's: what the loader hands over in memory.
const HANDOFF: &str = "/psboot/connection.json";

pub fn offline(msg: &str) -> ! {
    log(msg);
    exit(2)
}

pub fn run(root: &str) -> Res {
    if let Ok(f) = File::create(LOG) {
        let _ = crate::LOG_FILE.set(f);
    }
    let path = env("PS5_BOOTC_INSTALL_CONF").unwrap_or_else(|| format!("/{}", conf::INSTALL));
    let conf = fs::read_to_string(&path).map_err(|e| format!("{path}: {e}"))?;
    let conf = conf.as_str();
    let dry = on(conf, "dryrun");
    let usb = get(conf, "target") == Some("usb");
    let label = get(conf, "label").unwrap_or(if usb { USB_ROOT } else { M2_ROOT });
    let (fs, backend) = (get(conf, "filesystem").unwrap_or("ext4"), get(conf, "backend").unwrap_or(""));
    let r = Root::new(fs, label, backend, get(conf, "runtime").map(String::from))?;
    let runtime = &r.runtime;
    if dry {
        log("dryrun: the network and ghcr.io only; nothing is written");
    } else if root != format!("LABEL={label}") && root != format!("PARTLABEL={}", if usb { USB_ROOT } else { M2_ROOT })
    {
        return Err(format!("psboot.root is {root}, not LABEL={label}; not installing"));
    }
    if !usb {
        // Booted from /data: no FAT to put a kernel on.
        unsafe { std::env::set_var("PS5_BOOTC_INSTALL_EFI", "none") };
    }
    let image = get(conf, "image").ok_or("no image= in the installer settings")?;
    load_modules();
    let target = match (dry, usb) {
        (true, _) => None,
        (false, true) => Some(prepare_usb()?),
        (false, false) => {
            prepare_disk(image, r.composefs)?;
            None
        }
    };
    if let Some(t) = get(conf, "time").filter(|t| t.parse().is_ok_and(|t: u64| now() < t)) {
        if let Ok(o) = Command::new("date").args(["-u", "-s", &format!("@{t}")]).output() {
            log(&format!("clock set to {}", String::from_utf8_lossy(&o.stdout).trim()));
        }
    }
    let handed = handed_wifi();
    let (ssid, psk) = match get(conf, "wifi_ssid") {
        Some(s) => (Some(s), get(conf, "wifi_psk")),
        None => handed.as_ref().map_or((None, None), |(s, p)| (Some(s.as_str()), p.as_deref())),
    };
    let (up, wifi) = network(ssid, psk);
    let addr = fs::read_to_string(ADDR).ok();
    log(&format!("network on {up}: {}", addr.as_deref().unwrap_or("?")));
    // Its own process: the log stays there when the install fails.
    if Command::new(me())
        .arg("serve-log")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .is_ok()
    {
        log(&format!("progress: http://{}:{PORT}/", addr.as_deref().unwrap_or("?")));
    }
    if dry {
        let found = find(image).and_then(|_| if r.via_bootc() { find_layer(runtime).map(|_| ()) } else { Ok(()) });
        if let Err(e) = found {
            offline(&format!("dryrun: could not look {image} up on ghcr.io: {e}"));
        }
        let via = wifi.filter(|w| *w == up).and(ssid).map_or(String::new(), |s| format!("the Wi-Fi {s} and "));
        log(&format!("dryrun: {via}ghcr.io work. Remove dryrun= and get the boot files again to install"));
        return Ok(());
    }
    let r = match &target {
        Some(s) => usb::install(s, image, &r),
        None => install(Some(image), true, false, &r),
    };
    r.map_err(|e| format!("{e}; install failed, start the loader again to retry"))
}

/// The first Wi-Fi network the loader handed over in memory: the one PS5 OS uses.
fn handed_wifi() -> Option<(String, Option<String>)> {
    let j: serde_json::Value = serde_json::from_str(&fs::read_to_string(HANDOFF).ok()?).ok()?;
    let n = j["networks"].as_array()?.first()?;
    Some((n["ssid"].as_str()?.to_string(), n["psk"].as_str().map(String::from)))
}

/// Only a USB drive the payload emptied, or one an earlier run left unlabelled.
fn prepare_usb() -> Res<usb::Drive> {
    let s = usb::find()?;
    let (t, l) = blkid(&s.part)?;
    if !unfinished(&t, &l) {
        return Err(format!("{} has a {t} file system labelled '{l}'; not touching it", s.part));
    }
    log(&format!("installing to {}", s.part));
    usb::grow(&s)?;
    Ok(s)
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

fn load_modules() {
    for m in ps5_bootc_common::kmod::load("installer.list") {
        log(&format!("could not load {m}"));
    }
}

fn tag(blkid: &str, name: &str) -> String {
    blkid.split_once(&format!(" {name}=\"")).and_then(|(_, v)| v.split('"').next()).unwrap_or("").to_string()
}

fn prepare_disk(image: &str, composefs: bool) -> Res {
    let disk = disk_path();
    let part = format!("{disk}p1");
    if !wait_for(10, || Path::new(&disk).exists()) {
        return Err(format!("no M.2 SSD ({disk})"));
    }
    if part_name(&part).is_none_or(|n| n != M2_ROOT) {
        log("the M.2 SSD has no Linux partition yet.");
        log(&format!("It will be ERASED for {image}: games and apps PS5 OS keeps on it too."));
        for s in (5..=30).rev().step_by(5) {
            log(&format!("erasing in {s} s; turn the PS5 off to keep the SSD as it is"));
            sleep(Duration::from_secs(5));
        }
        init(true).map_err(|e| format!("could not partition the SSD: {e}"))?;
        wait_for(10, || Path::new(&part).exists());
        return Ok(());
    }
    match blkid(&part)? {
        (t, l) if unfinished(&t, &l) || (t == "ext4" && l == USB_ROOT) => {
            log(&format!("{part} holds an install that did not finish; installing again"))
        }
        (t, l) => return Err(format!("{part} has a {t} file system labelled '{l}'; not touching it")),
    }
    // Partitioned before init made an ESP: nothing on it to keep.
    if composefs && esp().is_err() {
        log("the M.2 SSD has no ESP for the composefs backend; partitioning it again");
        init(true).map_err(|e| format!("could not partition the SSD: {e}"))?;
        wait_for(10, || Path::new(&part).exists() && esp().is_ok_and(|e| Path::new(&e).exists()));
    }
    Ok(())
}

/// Nothing there, or a root without its label yet.
fn unfinished(t: &str, l: &str) -> bool {
    l.is_empty() && ["?", "ext4", "btrfs", "xfs"].contains(&t)
}

/// (TYPE, LABEL), "?" for no TYPE.
fn blkid(part: &str) -> Res<(String, String)> {
    let out = Command::new("blkid").arg(part).output().map_err(|e| format!("blkid: {e}"))?;
    let out = String::from_utf8_lossy(&out.stdout);
    let t = tag(&out, "TYPE");
    Ok((if t.is_empty() { "?".into() } else { t }, tag(&out, "LABEL")))
}

/// The kernel's log, as dmesg shows it.
fn kernel_log() -> String {
    let size = unsafe { libc::klogctl(10, std::ptr::null_mut(), 0) }.max(0) as usize;
    let mut b = vec![0u8; size];
    let n = unsafe { libc::klogctl(3, b.as_mut_ptr().cast(), size as _) }.max(0) as usize;
    let log = String::from_utf8_lossy(&b[..n]);
    // Each line starts with its level, as <6>.
    let lines = log.lines().map(|l| l.strip_prefix('<').and_then(|l| l.split_once('>')).map_or(l, |(_, l)| l));
    lines.collect::<Vec<_>>().join("\n")
}

/// The last n lines, for HTML.
fn tail(text: &str, n: usize) -> String {
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(n)..].join("\n").replace('&', "&amp;").replace('<', "&lt;")
}

fn page(path: &str) -> (&'static str, Vec<u8>) {
    let text = |f: &str| String::from_utf8_lossy(&fs::read(f).unwrap_or_default()).replace('\r', "\n");
    match path {
        "/log.txt" => ("text/plain", text(LOG).into_bytes()),
        "/wpa.txt" => ("text/plain", text(WPA_LOG).into_bytes()),
        "/kernel.txt" => ("text/plain", kernel_log().into_bytes()),
        _ => {
            let (last, kernel) = (tail(&text(LOG), 80), tail(&kernel_log(), 30));
            let cancel = match installers().is_empty() {
                true => "",
                false => "<button formaction=\"cancel\">Cancel the install</button> ",
            };
            let html = format!(
                "<!doctype html><meta charset=\"utf-8\"><meta http-equiv=\"refresh\" content=\"10\">\
                 <title>ps5-bootc install</title><pre>{last}</pre>\
                 <form method=\"post\">{cancel}<button formaction=\"reboot\">Restart into the PS5 OS</button></form>\
                 <h3>Kernel</h3><pre>{kernel}</pre>\
                 <p><a href=\"log.txt\">whole log</a> · <a href=\"kernel.txt\">kernel log</a> · \
                 <a href=\"wpa.txt\">Wi-Fi log</a></p>"
            );
            ("text/html", html.into_bytes())
        }
    }
}

/// What the page did: in the log, and on the screen.
fn note(msg: &str) {
    let line = format!("ps5-bootc-install: {msg}\n");
    for f in [LOG, "/dev/console"] {
        if let Ok(mut f) = fs::OpenOptions::new().append(true).open(f) {
            let _ = f.write_all(line.as_bytes());
        }
    }
}

/// (pid, parent) of every process.
fn processes() -> Vec<(i32, i32)> {
    let dirs = fs::read_dir("/proc").into_iter().flatten().flatten();
    dirs.filter_map(|e| {
        let s = fs::read_to_string(e.path().join("stat")).ok()?;
        // pid (comm) state ppid: comm may hold spaces and parentheses.
        let ppid = s.rsplit_once(") ")?.1.split(' ').nth(1)?.parse().ok()?;
        Some((e.file_name().to_str()?.parse().ok()?, ppid))
    })
    .collect()
}

/// The running installs: this program's `auto`.
fn installers() -> Vec<i32> {
    let me = me();
    let name = me.file_name();
    let ours = |p: i32| {
        let c = fs::read(format!("/proc/{p}/cmdline")).unwrap_or_default();
        let mut a = c.split(|&b| b == 0);
        let exe = a.next().map(|e| Path::new(OsStr::from_bytes(e)).file_name());
        exe.flatten() == name && a.next() == Some(b"auto")
    };
    processes().into_iter().map(|(p, _)| p).filter(|&p| ours(p)).collect()
}

/// The installs, then all they started (bootc, mkfs, wpa_supplicant) but this page.
fn cancel() {
    let (all, me) = (processes(), std::process::id() as i32);
    let mut kill = installers();
    let mut i = 0;
    while i < kill.len() {
        let p = kill[i];
        let new: Vec<i32> =
            all.iter().filter(|&&(c, pp)| pp == p && c != me && !kill.contains(&c)).map(|c| c.0).collect();
        kill.extend(new);
        i += 1;
    }
    if kill.is_empty() {
        return;
    }
    note("cancelled from the progress page");
    for p in kill {
        unsafe { libc::kill(p, libc::SIGKILL) };
    }
}

/// A firmware reboot: the PS5 OS starts.
fn reboot() {
    note("restarting into the PS5 OS from the progress page");
    unsafe {
        libc::sync();
        libc::reboot(libc::LINUX_REBOOT_CMD_RESTART);
    }
}

pub fn serve_log() -> Res {
    let l = TcpListener::bind(("0.0.0.0", PORT)).map_err(|e| format!("port {PORT}: {e}"))?;
    for mut s in l.incoming().flatten() {
        let _ = s.set_read_timeout(Some(Duration::from_secs(5)));
        let _ = s.set_write_timeout(Some(Duration::from_secs(5)));
        let mut line = String::new();
        if BufReader::new(&s).read_line(&mut line).is_err() {
            continue;
        }
        let mut w = line.split(' ');
        let (method, path) = (w.next().unwrap_or(""), w.next().unwrap_or("/"));
        if method == "POST" {
            let _ = s.write_all(b"HTTP/1.0 303 See Other\r\nLocation: /\r\nContent-Length: 0\r\n\r\n");
            let _ = s.flush();
            match path {
                "/cancel" => cancel(),
                "/reboot" => reboot(),
                _ => {}
            }
            continue;
        }
        let (kind, body) = page(path);
        let head =
            format!("HTTP/1.0 200 OK\r\nContent-Type: {kind}; charset=utf-8\r\nContent-Length: {}\r\n\r\n", body.len());
        let _ = s.write_all(head.as_bytes()).and_then(|_| s.write_all(&body));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blkid() {
        let out = "/dev/nvme0n1p1: LABEL=\"ps5root\" UUID=\"1-2\" TYPE=\"ext4\"\n";
        assert_eq!((tag(out, "TYPE"), tag(out, "LABEL")), ("ext4".into(), "ps5root".into()));
        assert_eq!(tag("", "TYPE"), "");
    }
}
