//! ps5-bootc: a web UI on port 8085 to install and start ps5-bootc Linux.
#[cfg(target_vendor = "sie")]
use ps5_std_rt as _;

mod databoot;
mod disk;
mod ext4;
mod handoff;
mod images;
mod loader;
#[cfg_attr(not(target_vendor = "sie"), path = "host.rs")]
mod ps5os;
mod settings;

use ps5_bootc_common::{cmdline, conf, entries};
use ps5_bootc_registry::{self as registry, CANCEL};
use serde_json::{Value, json};
use std::collections::VecDeque;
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

pub use registry::{ghcr, repo};

/// A file on the GitHub Pages site, or under PS5_BOOTC_SITE.
pub fn site(file: &str) -> String {
    let base = std::env::var("PS5_BOOTC_SITE").unwrap_or_else(|_| {
        let (owner, name) = repo();
        format!("https://{owner}.github.io/{name}")
    });
    format!("{}/{file}", base.trim_end_matches('/'))
}

/// The log the page shows: its last LOG_BYTES, lines numbered from the first.
struct Log {
    lines: VecDeque<String>,
    dropped: usize,
    bytes: usize,
}

const LOG_BYTES: usize = 64 << 10;

impl Log {
    fn push(&mut self, line: String) {
        self.bytes += line.len();
        self.lines.push_back(line);
        while self.bytes > LOG_BYTES && self.lines.len() > 1 {
            self.bytes -= self.lines.pop_front().map_or(0, |l| l.len());
            self.dropped += 1;
        }
    }

    fn next(&self) -> usize {
        self.dropped + self.lines.len()
    }

    fn from(&self, n: usize) -> Vec<&String> {
        self.lines.iter().skip(n.saturating_sub(self.dropped)).collect()
    }
}

struct State {
    log: Log,
    job: Option<&'static str>,
    progress: Option<Value>,
}
static STATE: Mutex<State> =
    Mutex::new(State { log: Log { lines: VecDeque::new(), dropped: 0, bytes: 0 }, job: None, progress: None });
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
        let ssid = wifi();
        log(&format!("Wi-Fi in the PS5 settings: {}", ssid.as_deref().unwrap_or("none")));
        let _ = SSID.set(ssid);
    });
    std::thread::spawn(ps5os::m2_report);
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
    Response::from_data(body).with_status_code(code).with_header(Header::from_bytes("Content-Type", kind).unwrap())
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

const MAX_BODY: usize = 64 << 10;

/// A POST's JSON arguments, `{}` when it has none.
fn body(req: &mut Request) -> Result<Value, Resp> {
    if *req.method() != Method::Post {
        return Ok(json!({}));
    }
    let mut body = Vec::new();
    let read = req.as_reader().take(MAX_BODY as u64 + 1).read_to_end(&mut body);
    if read.is_err() {
        return Err(json_reply(400, json!({ "error": "could not read the request" })));
    }
    if body.len() > MAX_BODY {
        return Err(json_reply(413, json!({ "error": format!("more than {MAX_BODY} bytes") })));
    }
    if body.iter().all(u8::is_ascii_whitespace) {
        return Ok(json!({}));
    }
    serde_json::from_slice(&body).map_err(|e| json_reply(400, json!({ "error": format!("not JSON: {e}") })))
}

/// The page, which no other site may frame.
fn page() -> Resp {
    reply(200, "text/html; charset=utf-8", include_bytes!("index.html").to_vec())
        .with_header(Header::from_bytes("X-Frame-Options", "DENY").unwrap())
        .with_header(Header::from_bytes("Content-Security-Policy", "frame-ancestors 'none'").unwrap())
}

fn handle(mut req: Request) {
    if let Some(why) = refused(&req) {
        let _ = req.respond(reply(403, "text/plain", why.as_bytes().to_vec()));
        return;
    }
    let url = req.url().to_string();
    let (path, query) = url.split_once('?').unwrap_or((&url, ""));
    let arg = |k: &str| query.split('&').find_map(|kv| kv.strip_prefix(k)?.strip_prefix('=')).unwrap_or("").to_string();
    let args = match body(&mut req) {
        Ok(args) => args,
        Err(res) => {
            let _ = req.respond(res);
            return;
        }
    };
    let res = match (req.method(), path) {
        (Method::Get, "/") => page(),
        (Method::Get, "/api/status") => json_reply(200, status()),
        (Method::Get, "/api/images") => json_reply(200, images::list()),
        (Method::Get, "/api/log") => {
            let from = arg("from").parse().unwrap_or(0);
            let s = STATE.lock().unwrap();
            json_reply(
                200,
                json!({ "next": s.log.next(), "lines": s.log.from(from), "job": s.job, "progress": s.progress }),
            )
        }
        (Method::Get, "/api/file") => match file_path(&arg("name")) {
            Some(p) => json_reply(200, json!({ "text": std::fs::read_to_string(p).ok() })),
            None => json_reply(404, json!({ "error": "no such file" })),
        },
        (Method::Post, "/api/file") => save_file(&arg("name"), args["text"].as_str().unwrap_or("")),
        (Method::Post, "/api/reinstall") => start("reinstall", move || {
            disk::reinstall(
                &images::normalize(args["image"].as_str().unwrap_or("")),
                args["filesystem"].as_str().unwrap_or(""),
                args["backend"].as_str().unwrap_or(""),
            )
        }),
        (Method::Post, "/api/settings") => match settings::save(&args) {
            Ok(()) => json_reply(200, json!({})),
            Err(e) => json_reply(400, json!({ "error": e })),
        },
        (Method::Post, "/api/data-boot") => {
            start("data-boot", move || databoot::run(args["install"].as_bool().unwrap_or(false)))
        }
        (Method::Post, "/api/boot-files") => {
            start("boot-files", move || databoot::update(args["ref"].as_str().unwrap_or("")))
        }
        (Method::Post, "/api/linux") => match loader::once_args(&args) {
            Ok(once) => start("linux", move || loader::start(&once)),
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
        "data/cmdline.txt" => Some(settings::data_dir().join("cmdline.txt")),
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
        "data/cmdline.txt" => settings::with_root(text),
        _ => format!("{}\n", cmdline::one_line(text)),
    };
    match ps5_bootc_common::replace(&path, text.as_bytes()) {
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
    let data: Vec<String> = std::fs::read_dir(settings::data_dir())
        .map(|d| d.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect())
        .unwrap_or_default();
    let conf = settings::conf();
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
        "data_dir": settings::data_dir_str(),
        "entries": boot_entries(),
        "installer": databoot::has_installer(),
        "install": {
            "image": conf::get(&conf, "image"),
            "boot": conf::get(&conf, "boot"),
            "dryrun": conf::on(&conf, "dryrun"),
            "wifi_ssid": conf::get(&conf, "wifi_ssid"),
            "wifi_psk": conf::get(&conf, "wifi_psk").is_some(),
            "filesystem": conf::get(&conf, "filesystem"),
            "backend": conf::get(&conf, "backend"),
            "label": conf::get(&conf, "label"),
        },
        "usb_root": disk::fat_dir()
            .and_then(|d| std::fs::read_to_string(d.join("cmdline.txt")).ok())
            .and_then(|c| cmdline::get(&c, cmdline::ROOT).map(str::to_string)),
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

/// Stage-1's list of every root's boot entries, as of the last start of Linux.
fn boot_entries() -> Vec<Value> {
    let text = disk::fat_dir().and_then(|d| std::fs::read_to_string(d.join(entries::FILE)).ok()).unwrap_or_default();
    entries::parse(&text)
        .iter()
        .map(|e| json!({ "root": e.root, "name": e.name, "id": e.id, "title": e.title }))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_keeps_its_end() {
        let mut log = Log { lines: VecDeque::new(), dropped: 0, bytes: 0 };
        let line = "x".repeat(1000);
        for _ in 0..100 {
            log.push(line.clone());
        }
        assert_eq!(log.next(), 100);
        assert!(log.bytes <= LOG_BYTES && log.lines.len() == LOG_BYTES / 1000);
        assert_eq!(log.from(0).len(), log.lines.len(), "lines gone are skipped");
        assert_eq!(log.from(99).len(), 1);
        assert!(log.from(100).is_empty());
    }
}
