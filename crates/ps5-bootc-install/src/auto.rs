//! The installer stage-1 runs (README): the M.2 SSD, or with target=usb
//! the USB drive. Exit 2: no network, stage-1 reboots.
use crate::config::{Fat, config};
use crate::m2::{self, disk_path, esp, init, install, part_name};
use crate::net::{ADDR, network, write_private};
use crate::root::Root;
use crate::{Res, log, me, usb, wait_for};
use ps5_bootc_common::backend::Backend;
use ps5_bootc_common::conf::{get, on};
use ps5_bootc_common::filesystem::{EXT4, Filesystem};
use ps5_bootc_common::probe::probe;
use ps5_bootc_common::root::{CONNECTION, M2_ROOT, USB_ROOT};
use ps5_bootc_registry::{find, find_layer};
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::process::{Command, Stdio, exit};
use std::thread::sleep;
use std::time::Duration;

pub const LOG: &str = "/tmp/ps5-bootc-install.log";
/// The progress page's.
const PORT: u16 = 8085;
/// How long the M.2 SSD's first install waits before it erases the SSD, and how often it says so.
const ERASE_DELAY: Duration = Duration::from_secs(30);
const ERASE_NOTICE: Duration = Duration::from_secs(5);
/// How long a disk or partition takes to show up.
const DEVICE_WAIT: u32 = 10;
/// Lines of the installer's and the kernel's log on the progress page.
const PAGE_LOG_LINES: usize = 80;
const PAGE_KERNEL_LINES: usize = 30;
const CLIENT_TIMEOUT: Duration = Duration::from_secs(5);
/// syslog(2)'s actions.
const SYSLOG_ACTION_READ_ALL: libc::c_int = 3;
const SYSLOG_ACTION_SIZE_BUFFER: libc::c_int = 10;
/// The time in unix seconds, which the payload puts at the root of the initramfs it hands over.
const TIME: &str = "/ps5-bootc-install.time";
/// For serve-log, its own process: the token a POST needs, the page's cancel request and the step the install
/// is in when that step writes to the disk.
const TOKEN: &str = "/run/ps5-bootc-install.token";
const CANCEL: &str = "/run/ps5-bootc-install.cancel";
const STEP: &str = "/run/ps5-bootc-install.step";
const TOKEN_LEN: usize = 8;
const TOKEN_CHARS: &[u8] = b"abcdefghjkmnpqrstuvwxyz23456789";
/// After a wrong token: guessing one takes long.
const BAD_TOKEN_DELAY: Duration = Duration::from_secs(1);

pub fn offline(msg: &str) -> ! {
    log(msg);
    exit(2)
}

pub fn run(root: &str) -> Res {
    if let Ok(f) = File::create(LOG) {
        let _ = crate::LOG_FILE.set(f);
    }
    for f in [CANCEL, STEP] {
        let _ = fs::remove_file(f);
    }
    let path = &config().settings;
    let conf = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let conf = conf.as_str();
    let dry = on(conf, "dryrun");
    let usb = get(conf, "target") == Some("usb");
    let label = get(conf, "label").unwrap_or(if usb { USB_ROOT } else { M2_ROOT });
    let (fs, backend) = (get(conf, "filesystem").unwrap_or(""), get(conf, "backend").unwrap_or(""));
    let r = Root::parse(fs, label, backend, get(conf, "runtime").map(String::from))?;
    let runtime = &r.runtime;
    if dry {
        log("dryrun: the network and ghcr.io only; nothing is written");
    } else if root != format!("LABEL={label}") && root != format!("PARTLABEL={}", if usb { USB_ROOT } else { M2_ROOT })
    {
        return Err(format!("psboot.root is {root}, not LABEL={label}; not installing"));
    }
    let image = get(conf, "image").ok_or("no image= in the installer settings")?;
    load_modules();
    let target = match (dry, usb) {
        (true, _) => None,
        (false, true) => Some(prepare_usb()?),
        (false, false) => {
            prepare_disk(image, r.backend)?;
            None
        }
    };
    // Read at Start Linux: newer than time= from when the payload wrote the settings.
    let time = fs::read_to_string(TIME).ok().map(|t| t.trim().to_string());
    let later = |t: &&str| t.parse().is_ok_and(|t: u64| now() < t);
    if let Some(t) = time.as_deref().filter(later).or(get(conf, "time").filter(later))
        && let Ok(o) = Command::new("date").args(["-u", "-s", &format!("@{t}")]).output()
    {
        log(&format!("clock set to {}", String::from_utf8_lossy(&o.stdout).trim()));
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
        let url = format!("http://{}:{PORT}/", addr.as_deref().unwrap_or("?"));
        log(&format!("progress: {url}"));
        // On the TV only: the log is on the page.
        match new_token() {
            Ok(t) => println!("ps5-bootc-install: progress page, to cancel or restart: {url}?token={t}"),
            Err(e) => log(&format!("{TOKEN}: {e}; the page cannot cancel or restart")),
        }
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
        None => install(Some(image), true, false, &r, &Fat::None),
    };
    r.map_err(|e| format!("{e}; install failed, start the loader again to retry"))
}

/// A new token for the page's buttons, readable by root only.
fn new_token() -> Res<String> {
    let mut b = [0u8; TOKEN_LEN];
    File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut b)).map_err(|e| e.to_string())?;
    let t: String = b.iter().map(|&c| TOKEN_CHARS[c as usize % TOKEN_CHARS.len()] as char).collect();
    let _ = fs::create_dir_all("/run");
    write_private(TOKEN, &t).map_err(|e| e.to_string())?;
    Ok(t)
}

/// A safe point between steps: stops the install when the page asked to.
pub fn cancel_point() -> Res {
    match Path::new(CANCEL).exists() {
        true => Err("cancelled from the progress page".into()),
        false => Ok(()),
    }
}

/// A step that writes to the disk, which the page's cancel waits for. Ends when dropped.
pub struct Step;

impl Step {
    pub fn start(what: &str) -> Res<Step> {
        cancel_point()?;
        let _ = fs::write(STEP, what);
        Ok(Step)
    }
}

impl Drop for Step {
    fn drop(&mut self) {
        let _ = fs::remove_file(STEP);
    }
}

/// The first Wi-Fi network the loader handed over in memory: the one PS5 OS uses.
fn handed_wifi() -> Option<(String, Option<String>)> {
    let j: serde_json::Value = serde_json::from_str(&fs::read_to_string(Path::new("/").join(CONNECTION)).ok()?).ok()?;
    let n = j["networks"].as_array()?.first()?;
    Some((n["ssid"].as_str()?.to_string(), n["psk"].as_str().map(String::from)))
}

/// Only a USB drive the payload emptied, or one an earlier run left unlabelled.
fn prepare_usb() -> Res<usb::Drive> {
    let s = usb::find()?;
    let (t, l) = fs_on(&s.part);
    if !unfinished(t, &l) {
        return Err(format!("{} has a {t} file system labelled '{l}'; not touching it", s.part));
    }
    log(&format!("installing to {}", s.part));
    cancel_point()?;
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

fn prepare_disk(image: &str, backend: Backend) -> Res {
    let (disk, part) = (disk_path()?, m2::part(1)?);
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
    if backend.uses_esp() && esp().is_err() {
        log(&format!("the M.2 SSD has no ESP for the {} backend; partitioning it again", backend.name()));
        cancel_point()?;
        init(true).map_err(|e| format!("could not partition the SSD: {e}"))?;
        wait_for(DEVICE_WAIT, || Path::new(&part).exists() && esp().is_ok_and(|e| Path::new(&e).exists()));
    }
    Ok(())
}

/// Nothing there, or a root without its label yet.
fn unfinished(t: &str, l: &str) -> bool {
    l.is_empty() && (t == "?" || Filesystem::named(t).is_ok())
}

/// The file system's type and label, "?" for none it knows.
fn fs_on(part: &str) -> (&'static str, String) {
    match probe(Path::new(part)) {
        Some(f) => (f.kind, f.label),
        None => (other_signature(part).unwrap_or("?"), String::new()),
    }
}

/// Data the probe does not know as a file system but that is someone's: (offset, magic, blkid's name).
const OTHER_SIGNATURES: [(usize, &[u8], &str); 6] = [
    (0, b"LUKS\xba\xbe", "crypto_LUKS"),
    (0, b"SKUL\xba\xbe", "crypto_LUKS"),
    (0, b"LABELONE", "LVM2_member"),
    (512, b"LABELONE", "LVM2_member"),
    (4086, b"SWAPSPACE2", "swap"),
    (4086, b"SWAP-SPACE", "swap"),
];

fn other_signature(part: &str) -> Option<&'static str> {
    let mut b = vec![0; 4096];
    File::open(part).ok()?.read_exact(&mut b).ok()?;
    OTHER_SIGNATURES.iter().find(|(at, magic, _)| b[*at..].starts_with(magic)).map(|s| s.2)
}

/// The kernel's log, as dmesg shows it.
fn kernel_log() -> String {
    let size = unsafe { libc::klogctl(SYSLOG_ACTION_SIZE_BUFFER, std::ptr::null_mut(), 0) }.max(0) as usize;
    let mut b = vec![0u8; size];
    let n = unsafe { libc::klogctl(SYSLOG_ACTION_READ_ALL, b.as_mut_ptr().cast(), size as _) }.max(0) as usize;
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

/// The token, when the request's query has the right one.
fn token(query: &str) -> Option<String> {
    let t = fs::read_to_string(TOKEN).ok()?.trim().to_string();
    if t.is_empty() {
        return None;
    }
    query.split('&').any(|kv| kv.strip_prefix("token=") == Some(t.as_str())).then_some(t)
}

fn page(path: &str, token: Option<&str>) -> (&'static str, Vec<u8>) {
    let text = |f: &str| String::from_utf8_lossy(&fs::read(f).unwrap_or_default()).replace('\r', "\n");
    match path {
        "/log.txt" => ("text/plain", text(LOG).into_bytes()),
        "/kernel.txt" => ("text/plain", kernel_log().into_bytes()),
        _ => {
            let (last, kernel) = (tail(&text(LOG), PAGE_LOG_LINES), tail(&kernel_log(), PAGE_KERNEL_LINES));
            let running = !installers().is_empty();
            let buttons = match token {
                None => "<p>To cancel or restart, open the address the TV shows, with its token.</p>".to_string(),
                Some(t) => {
                    let cancel = match (running, Path::new(CANCEL).exists()) {
                        (true, false) => {
                            format!("<button formaction=\"cancel?token={t}\">Cancel the install</button> ")
                        }
                        _ => String::new(),
                    };
                    format!(
                        "<form method=\"post\">{cancel}\
                         <button formaction=\"reboot?token={t}\">Restart into the PS5 OS</button></form>"
                    )
                }
            };
            let cancelling = match (running && Path::new(CANCEL).exists(), fs::read_to_string(STEP)) {
                (false, _) => String::new(),
                (true, Ok(step)) => format!("<p>Cancelling: the install stops after {}.</p>", tail(&step, 1)),
                (true, Err(_)) => "<p>Cancelling: the install stops before its next step.</p>".to_string(),
            };
            let html = format!(
                "<!doctype html><meta charset=\"utf-8\"><meta http-equiv=\"refresh\" content=\"10\">\
                 <title>ps5-bootc install</title><pre>{last}</pre>{cancelling}{buttons}\
                 <h3>Kernel</h3><pre>{kernel}</pre>\
                 <p><a href=\"log.txt\">whole log</a> · <a href=\"kernel.txt\">kernel log</a></p>"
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
    let pids = fs::read_dir("/proc").into_iter().flatten().flatten();
    pids.filter_map(|e| e.file_name().to_str()?.parse().ok()).filter(|&p| ours(p)).collect()
}

/// The install stops at its next safe point (see [`cancel_point`]): a step that writes to the disk finishes.
fn cancel() {
    if installers().is_empty() || File::create(CANCEL).is_err() {
        return;
    }
    match fs::read_to_string(STEP) {
        Ok(step) => note(&format!("cancelled from the progress page; stopping after {step}")),
        Err(_) => note("cancelled from the progress page; stopping before the next step"),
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
        let _ = s.set_read_timeout(Some(CLIENT_TIMEOUT));
        let _ = s.set_write_timeout(Some(CLIENT_TIMEOUT));
        let mut line = String::new();
        if BufReader::new(&s).read_line(&mut line).is_err() {
            continue;
        }
        let mut w = line.split(' ');
        let (method, target) = (w.next().unwrap_or(""), w.next().unwrap_or("/"));
        let (path, query) = target.split_once('?').unwrap_or((target, ""));
        let token = token(query);
        if token.is_none() && (method == "POST" || query.contains("token=")) {
            sleep(BAD_TOKEN_DELAY);
        }
        if method == "POST" {
            let Some(t) = token else {
                let _ = s.write_all(b"HTTP/1.0 403 Forbidden\r\nContent-Length: 0\r\n\r\n");
                continue;
            };
            let head = format!("HTTP/1.0 303 See Other\r\nLocation: /?token={t}\r\nContent-Length: 0\r\n\r\n");
            let _ = s.write_all(head.as_bytes());
            let _ = s.flush();
            match path {
                "/cancel" => cancel(),
                "/reboot" => reboot(),
                _ => {}
            }
            continue;
        }
        let (kind, body) = page(path, token.as_deref());
        let head =
            format!("HTTP/1.0 200 OK\r\nContent-Type: {kind}; charset=utf-8\r\nContent-Length: {}\r\n\r\n", body.len());
        let _ = s.write_all(head.as_bytes()).and_then(|_| s.write_all(&body));
    }
    Ok(())
}
