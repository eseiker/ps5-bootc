//! ps5-bootc: a web UI on port 8085 to install and start ps5-bootc Linux.
#[cfg(target_vendor = "sie")]
use ps5_std_rt as _;

mod databoot;
mod disk;
mod ext4;
mod images;

use ps5_registry::{self as registry, CANCEL};
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::net::{IpAddr, TcpStream, UdpSocket};
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use tiny_http::{Header, Method, Request, Response, Server};

const PORT: u16 = 8085;
const VERSION: &str = match option_env!("PS5_BOOTC_VERSION") {
    Some(v) => v,
    None => env!("CARGO_PKG_VERSION"),
};
const LOADER: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/ps5-linux-loader.elf"));

pub use registry::{ghcr, repo};

/// A file on the GitHub Pages site, or under PS5_BOOTC_SITE.
pub fn site(file: &str) -> String {
    let base = std::env::var("PS5_BOOTC_SITE").unwrap_or_else(|_| {
        let (owner, name) = repo();
        format!("https://{owner}.github.io/{name}")
    });
    format!("{}/{file}", base.trim_end_matches('/'))
}

struct State {
    log: Vec<String>,
    job: Option<&'static str>,
    progress: Option<Value>,
}
static STATE: Mutex<State> = Mutex::new(State { log: Vec::new(), job: None, progress: None });
static START: OnceLock<Instant> = OnceLock::new();
static SSID: OnceLock<Option<String>> = OnceLock::new();

fn uptime() -> u64 {
    START.get_or_init(Instant::now).elapsed().as_secs()
}

pub fn progress(done: u64, total: u64, mib_s: f64) {
    STATE.lock().unwrap().progress = Some(json!({ "done": done, "total": total, "mib_s": mib_s }));
}

pub fn log(msg: &str) {
    // stdout is the ELF loader's connection, which may be closed.
    let _ = writeln!(std::io::stdout(), "{msg}");
    STATE.lock().unwrap().log.push(format!("[{:>5}] {msg}", uptime()));
}

pub fn sys(path: &str) -> PathBuf {
    match std::env::var_os("PS5_BOOTC_FS") {
        Some(root) => PathBuf::from(root).join(path.trim_start_matches('/')),
        None => PathBuf::from(path),
    }
}

#[cfg(target_vendor = "sie")]
mod ps5os {
    use super::{PORT, log};
    use ps5::sys::{sceSystemServiceLaunchWebBrowser, sceUserServiceInitialize};

    #[link(name = "SceSystemService")]
    unsafe extern "C" {
        fn sceSystemServicePowerTick() -> i32;
    }
    #[link(name = "SceRegMgr")]
    unsafe extern "C" {
        fn sceRegMgrGetInt(key: i64, v: *mut i32) -> i32;
        fn sceRegMgrGetStr(key: i64, v: *mut u8, n: i32) -> i32;
    }

    pub fn toast(msg: &str) {
        let _ = ps5::Toast::new(msg).sub("ps5-bootc").send();
    }

    pub fn power_tick() {
        unsafe { sceSystemServicePowerTick() };
    }

    pub fn open_browser() {
        static INIT: std::sync::Once = std::sync::Once::new();
        // As Payload Manager does.
        INIT.call_once(|| {
            let mut prio: i32 = 256;
            unsafe { sceUserServiceInitialize(&mut prio as *mut i32 as *mut _) };
        });
        let url = std::ffi::CString::new(format!("http://127.0.0.1:{PORT}/")).unwrap();
        let r = unsafe { sceSystemServiceLaunchWebBrowser(url.as_ptr(), std::ptr::null_mut()) };
        if r != 0 {
            log(&format!("could not open the browser: {:#x}", r as u32));
        }
    }

    fn reg_str(key: i64, n: usize) -> Option<String> {
        let mut b = vec![0u8; n];
        (unsafe { sceRegMgrGetStr(key, b.as_mut_ptr(), n as i32) } == 0).then_some(())?;
        let s = String::from_utf8_lossy(b.split(|&c| c == 0).next()?).into_owned();
        (!s.is_empty() && !s.contains(['\r', '\n'])).then_some(s)
    }

    /// Key IDs from ps5-payload-dev/regdump.
    pub fn wifi() -> Option<(String, String)> {
        let profile = |n: i64, key: i64| (n - 1) * 0x10000 + key;
        let mut cur = 0;
        unsafe { sceRegMgrGetInt(0x1419_0B00, &mut cur) };
        let cur = cur as i64;
        std::iter::once(cur).chain((1..=10).filter(|&p| p != cur)).filter(|p| (1..=10).contains(p)).find_map(|p| {
            let mut dev = 0;
            let wifi = unsafe { sceRegMgrGetInt(profile(p, 0x143C_0200), &mut dev) } == 0 && dev == 1;
            wifi.then_some(())?;
            Some((reg_str(profile(p, 0x143C_4001), 33)?, reg_str(profile(p, 0x143C_4006), 260)?))
        })
    }
}

#[cfg(not(target_vendor = "sie"))]
mod ps5os {
    pub fn toast(msg: &str) {
        eprintln!("toast: {msg}");
    }
    pub fn power_tick() {}
    pub fn open_browser() {}
    pub fn wifi() -> Option<(String, String)> {
        None
    }
}

pub use ps5os::{power_tick, toast, wifi};

fn local_ip() -> String {
    UdpSocket::bind("0.0.0.0:0")
        .and_then(|s| s.connect("1.1.1.1:53").and_then(|_| s.local_addr()))
        .map(|a| a.ip().to_string())
        .unwrap_or_else(|_| "?".into())
}

fn main() {
    std::panic::set_hook(Box::new(|info| toast(&format!("panic: {info}"))));
    uptime();
    registry::set_hooks(registry::Hooks { log, progress, tick: power_tick });
    let Some(server) = listen() else {
        ps5os::open_browser();
        return;
    };
    let url = format!("http://{}:{PORT}/", local_ip());
    log(&format!("ps5-bootc {VERSION} at {url}"));
    toast(&url);
    std::thread::spawn(ps5os::open_browser);
    std::thread::spawn(|| {
        let ssid = wifi().map(|(s, _)| s);
        log(&format!("Wi-Fi in the PS5 settings: {}", ssid.as_deref().unwrap_or("none")));
        let _ = SSID.set(ssid);
    });
    // A few workers: the PS5 browser can leave a response unsent for a minute.
    let server = std::sync::Arc::new(server);
    let workers: Vec<_> = (0..4)
        .map(|_| {
            let server = server.clone();
            std::thread::spawn(move || server.incoming_requests().for_each(handle))
        })
        .collect();
    workers.into_iter().for_each(|w| drop(w.join()));
}

/// One already running steps aside unless it has a job.
fn listen() -> Option<Server> {
    for _ in 0..20 {
        if let Ok(s) = Server::http(("0.0.0.0", PORT)) {
            return Some(s);
        }
        let quit = TcpStream::connect(("127.0.0.1", PORT)).and_then(|mut c| {
            c.write_all(b"POST /api/quit HTTP/1.0\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: 0\r\n\r\n")?;
            let mut r = String::new();
            c.read_to_string(&mut r).map(|_| r)
        });
        if quit.is_ok_and(|r| r.contains(" 409 ")) {
            return None;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    None
}

type Resp = Response<std::io::Cursor<Vec<u8>>>;

fn reply(code: u16, kind: &str, body: Vec<u8>) -> Resp {
    Response::from_data(body)
        .with_status_code(code)
        .with_header(Header::from_bytes("Content-Type", kind).unwrap())
}

fn json_reply(code: u16, v: Value) -> Resp {
    reply(code, "application/json", v.to_string().into_bytes())
}

/// A page of another site can send requests here too. It cannot send JSON or
/// our Origin, and a name it rebinds to this address is not an address.
fn refused(req: &Request) -> Option<&'static str> {
    let header = |n: &'static str| req.headers().iter().find(|h| h.field.equiv(n)).map(|h| h.value.as_str());
    let host = header("Host").unwrap_or("");
    let name = match host.strip_prefix('[') {
        Some(v6) => v6.split(']').next().unwrap_or(""),
        None => host.rsplit_once(':').map_or(host, |(h, _)| h),
    };
    if name != "localhost" && name.parse::<IpAddr>().is_err() {
        return Some("open ps5-bootc by the PS5's IP address, not by a name");
    }
    let json = header("Content-Type").is_some_and(|c| c.starts_with("application/json"));
    let own = header("Origin").is_none_or(|o| o.strip_prefix("http://") == Some(host));
    (*req.method() == Method::Post && !(json && own)).then_some("not a request of the ps5-bootc page")
}

fn handle(mut req: Request) {
    if let Some(why) = refused(&req) {
        let _ = req.respond(reply(403, "text/plain", why.as_bytes().to_vec()));
        return;
    }
    let url = req.url().to_string();
    let (path, query) = url.split_once('?').unwrap_or((&url, ""));
    let arg = |k: &str| query.split('&').find_map(|kv| kv.strip_prefix(k)?.strip_prefix('=')).unwrap_or("").to_string();
    let mut body = String::new();
    let _ = req.as_reader().take(1 << 16).read_to_string(&mut body);
    let args: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
    let res = match (req.method(), path) {
        (Method::Get, "/") => reply(200, "text/html; charset=utf-8", include_bytes!("index.html").to_vec()),
        (Method::Get, "/api/status") => json_reply(200, status()),
        (Method::Get, "/api/images") => json_reply(200, images::list()),
        (Method::Get, "/api/log") => {
            let from = arg("from").parse().unwrap_or(0);
            let s = STATE.lock().unwrap();
            let lines = s.log.get(from..).unwrap_or_default();
            json_reply(200, json!({ "next": s.log.len(), "lines": lines, "job": s.job, "progress": s.progress }))
        }
        (Method::Get, "/api/file") => match file_path(&arg("name")) {
            Some(p) => json_reply(200, json!({ "text": std::fs::read_to_string(p).ok() })),
            None => json_reply(404, json!({ "error": "no such file" })),
        },
        (Method::Post, "/api/file") => save_file(&arg("name"), args["text"].as_str().unwrap_or("")),
        (Method::Post, "/api/reinstall") => start("reinstall", move || {
            disk::reinstall(&images::normalize(args["image"].as_str().unwrap_or("")), args["filesystem"].as_str().unwrap_or(""))
        }),
        (Method::Post, "/api/settings") => match databoot::save_settings(&args) {
            Ok(()) => json_reply(200, json!({})),
            Err(e) => json_reply(400, json!({ "error": e })),
        },
        (Method::Post, "/api/data-boot") => start("data-boot", move || databoot::run(args["install"].as_bool().unwrap_or(false))),
        (Method::Post, "/api/boot-files") => start("boot-files", move || databoot::update(args["ref"].as_str().unwrap_or(""))),
        (Method::Post, "/api/linux") => match once_args(&args) {
            Ok(once) => start("linux", move || start_linux(&once)),
            Err(e) => json_reply(400, json!({ "error": e })),
        },
        (Method::Post, "/api/quit") => {
            let job = STATE.lock().unwrap().job;
            if let Some(j) = job {
                json_reply(409, json!({ "error": format!("{j} is running") }))
            } else {
                log("a new ps5-bootc takes over");
                let _ = req.respond(json_reply(200, json!({})));
                std::process::exit(0);
            }
        }
        (Method::Post, "/api/cancel") => {
            let job = STATE.lock().unwrap().job;
            if let Some(j) = job {
                CANCEL.store(true, Ordering::Relaxed);
                log(&format!("{j}: cancelling"));
            }
            json_reply(200, json!({}))
        }
        _ => reply(404, "text/plain", b"not found".to_vec()),
    };
    let _ = req.respond(res);
}

fn file_path(name: &str) -> Option<PathBuf> {
    match name {
        "data/cmdline.txt" => Some(databoot::data_dir().join("cmdline.txt")),
        "ps5-bootc.conf" => {
            databoot::conf();
            Some(databoot::conf_path())
        }
        "usb/cmdline.txt" => disk::fat_dir().map(|d| d.join("cmdline.txt")),
        _ => None,
    }
}

fn save_file(name: &str, text: &str) -> Resp {
    let Some(path) = file_path(name) else {
        return json_reply(404, json!({ "error": "no such file" }));
    };
    let text = match name {
        // Without a USB drive the root is on the M.2 SSD.
        "data/cmdline.txt" => databoot::with_root(text),
        "usb/cmdline.txt" => format!("{}\n", databoot::one_line(text)),
        _ if text.ends_with('\n') || text.is_empty() => text.to_string(),
        _ => format!("{text}\n"),
    };
    let tmp = path.with_extension("new");
    let r = path.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|_| std::fs::write(&tmp, text)).and_then(|_| std::fs::rename(&tmp, &path));
    match r {
        Ok(()) => {
            log(&format!("saved {}", path.display()));
            json_reply(200, json!({}))
        }
        Err(e) => json_reply(500, json!({ "error": format!("{}: {e}", path.display()) })),
    }
}

fn status() -> Value {
    let usb = disk::find_root().map(|r| {
        let image = disk::usb_image(&r);
        json!({ "dev": r.dev, "mib": r.size >> 20, "fs": r.fs, "image": image.as_ref().ok(), "image_error": image.err() })
    });
    let data: Vec<String> = std::fs::read_dir(databoot::data_dir())
        .map(|d| d.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect())
        .unwrap_or_default();
    let conf = databoot::conf();
    json!({
        "version": VERSION,
        "ghcr": ghcr(""),
        "ip": local_ip(),
        "uptime": uptime(),
        "job": STATE.lock().unwrap().job,
        "usb": usb.as_ref().ok(),
        "usb_error": usb.err(),
        "fat": disk::fat_dir(),
        "data": data,
        "data_dir": databoot::data_dir_str(),
        "entries": boot_entries(),
        "installer": databoot::has_installer(),
        "install": {
            "image": databoot::conf_get(&conf, "image"),
            "boot": databoot::conf_get(&conf, "boot"),
            "dryrun": databoot::conf_get(&conf, "dryrun").is_some_and(|d| d != "0"),
            "wifi_ssid": databoot::conf_get(&conf, "wifi_ssid"),
            "wifi_psk": databoot::conf_get(&conf, "wifi_psk").is_some(),
            "filesystem": databoot::conf_get(&conf, "filesystem"),
            "label": databoot::conf_get(&conf, "label"),
        },
        "usb_root": disk::fat_dir()
            .and_then(|d| std::fs::read_to_string(d.join("cmdline.txt")).ok())
            .and_then(|c| c.split_whitespace().find_map(|a| a.strip_prefix("ps5boot.root=")).map(str::to_string)),
        "wifi": SSID.get().cloned().flatten(),
    })
}

fn start(name: &'static str, f: impl FnOnce() -> Result<(), String> + Send + 'static) -> Resp {
    {
        let mut s = STATE.lock().unwrap();
        if let Some(j) = s.job {
            return json_reply(409, json!({ "error": format!("{j} is running") }));
        }
        s.job = Some(name);
        CANCEL.store(false, Ordering::Relaxed);
    }
    let spawned = std::thread::Builder::new().stack_size(8 << 20).spawn(move || {
        log(&format!("{name}: start"));
        match f() {
            Ok(()) => log(&format!("{name}: done")),
            Err(e) => {
                log(&format!("{name}: FAILED: {e}"));
                toast(&format!("{name} failed: {e}"));
            }
        }
        let mut s = STATE.lock().unwrap();
        (s.job, s.progress) = (None, None);
    });
    if spawned.is_err() {
        STATE.lock().unwrap().job = None;
        return json_reply(500, json!({ "error": "cannot start a thread" }));
    }
    json_reply(200, json!({ "started": name }))
}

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

/// ps5boot.root= and ps5boot.entry= for one start, from the page's choice.
fn once_args(a: &Value) -> Result<String, String> {
    let ok = |v: &str| v.len() <= 200 && v.bytes().all(|c| c.is_ascii_alphanumeric() || b"=-_.:/+~@".contains(&c));
    let mut out = vec![];
    for (k, arg) in [("root", "ps5boot.root"), ("entry", "ps5boot.entry")] {
        match a[k].as_str().map(str::trim).filter(|v| !v.is_empty()) {
            Some(v) if ok(v) => out.push(format!("{arg}={v}")),
            Some(v) => return Err(format!("{k} {v}: letters, digits or =-_.:/+~@")),
            None => {}
        }
    }
    Ok(out.join(" "))
}

/// Stage-1's list of every root's boot entries, as of the last start of Linux.
fn boot_entries() -> Vec<Value> {
    let text = disk::fat_dir().and_then(|d| std::fs::read_to_string(d.join("ps5boot-entries.txt")).ok()).unwrap_or_default();
    text.lines()
        .filter_map(|l| match l.splitn(4, '\t').collect::<Vec<_>>()[..] {
            [root, name, id, title] => Some(json!({ "root": root, "name": name, "id": id, "title": title })),
            _ => None,
        })
        .collect()
}

fn start_linux(once: &str) -> Result<(), String> {
    if let Err(e) = databoot::refresh_settings() {
        log(&format!("installer settings left as they were: {e}"));
    }
    let elf = if LOADER.is_empty() { registry::get_bytes(&site("ps5-linux-loader.elf"))? } else { LOADER.to_vec() };
    if !elf.starts_with(b"\x7fELF") {
        return Err("ps5-linux-loader is not an ELF file".into());
    }
    let (mut elf, dir) = (elf, databoot::data_dir_str());
    if !put_after(&mut elf, b"PS5BOOTC_DATA_DIR=", 192, &dir)? && dir != databoot::DATA_DIR {
        log(&format!("this loader always looks in {}, not {dir}", databoot::DATA_DIR));
    }
    if !once.is_empty() {
        if !put_after(&mut elf, b"PS5BOOTC_CMDLINE=", 512, once)? {
            return Err("this ps5-linux-loader cannot take kernel arguments for one start".into());
        }
        log(&format!("for this start: {once}"));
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
    let mut sock = sock.ok_or("no ELF loader on port 9021")?;
    sock.write_all(&elf).map_err(|e| format!("send: {e}"))?;
    log("ps5-linux-loader is running; Linux starts in a moment");
    Ok(())
}
