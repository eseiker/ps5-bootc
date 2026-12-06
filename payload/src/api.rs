//! The page and its JSON API.
use crate::config::{MAX_BODY, STACK};
use crate::{Job, SSID, STATE, VERSION, databoot, disk, ghcr, images, loader, local_ip, log, settings, toast, uptime};
use ps5_bootc_common::{cmdline, conf, entries};
use ps5_bootc_registry::CANCEL;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::io::Read;
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::sync::atomic::Ordering;
use tiny_http::{Header, Method, Request, Response};

type Resp = Response<std::io::Cursor<Vec<u8>>>;

fn reply(code: u16, kind: &str, body: Vec<u8>) -> Resp {
    Response::from_data(body).with_status_code(code).with_header(Header::from_bytes("Content-Type", kind).unwrap())
}

fn json_reply(code: u16, v: Value) -> Resp {
    reply(code, "application/json", v.to_string().into_bytes())
}

/// Why a request another site's page could make is refused: a POST without JSON or from another
/// Origin (cross-site request forgery), or a Host that is a name, not an address (DNS rebinding).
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

/// What a POST from another address needs as `Authorization: Bearer`: made at start, shown in the
/// notification with the page's address.
pub fn token() -> &'static str {
    static TOKEN: OnceLock<String> = OnceLock::new();
    TOKEN.get_or_init(|| {
        const CHARS: &[u8; 32] = b"23456789abcdefghijkmnpqrstuvwxyz";
        let mut b = [0u8; 8];
        crate::ps5os::random(&mut b);
        b.iter().map(|&c| CHARS[c as usize % 32] as char).collect()
    })
}

/// A POST from the PS5 itself, or with the token. PS5_BOOTC_TOKEN_ALL: the token from the PS5 too (tests).
fn authorized(req: &Request) -> bool {
    let local = req.remote_addr().is_some_and(|a| a.ip().is_loopback());
    if local && std::env::var_os("PS5_BOOTC_TOKEN_ALL").is_none() {
        return true;
    }
    let auth = req.headers().iter().find(|h| h.field.equiv("Authorization")).map(|h| h.value.as_str());
    auth.and_then(|a| a.strip_prefix("Bearer ")).is_some_and(|t| t.trim().eq_ignore_ascii_case(token()))
}

/// `f` with the POST's JSON arguments; T's defaults when it has none.
fn with<T: DeserializeOwned + Default>(req: &mut Request, f: impl FnOnce(T) -> Resp) -> Resp {
    match body(req) {
        Ok(args) => f(args),
        Err(res) => res,
    }
}

fn body<T: DeserializeOwned + Default>(req: &mut Request) -> Result<T, Resp> {
    let mut body = Vec::new();
    let read = req.as_reader().take(MAX_BODY as u64 + 1).read_to_end(&mut body);
    if read.is_err() {
        return Err(json_reply(400, json!({ "error": "could not read the request" })));
    }
    if body.len() > MAX_BODY {
        return Err(json_reply(413, json!({ "error": format!("more than {MAX_BODY} bytes") })));
    }
    if body.iter().all(u8::is_ascii_whitespace) {
        return Ok(T::default());
    }
    serde_json::from_slice(&body).map_err(|e| json_reply(400, json!({ "error": e.to_string() })))
}

/// The page, which no other site may frame.
fn page() -> Resp {
    reply(200, "text/html; charset=utf-8", include_bytes!("index.html").to_vec())
        .with_header(Header::from_bytes("X-Frame-Options", "DENY").unwrap())
        .with_header(Header::from_bytes("Content-Security-Policy", "frame-ancestors 'none'").unwrap())
}

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct Reinstall {
    image: String,
    filesystem: String,
    backend: String,
}

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct DataBoot {
    install: bool,
    /// The user was told that the installer erases the M.2 SSD, games and apps too.
    erase_ok: bool,
}

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct BootFiles {
    #[serde(rename = "ref")]
    reference: String,
}

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct Text {
    text: String,
}

/// `key=` in a query string.
fn query_arg<'a>(query: &'a str, key: &str) -> &'a str {
    query.split('&').find_map(|kv| kv.strip_prefix(key)?.strip_prefix('=')).unwrap_or("")
}

pub fn handle(mut req: Request) {
    if let Some(why) = refused(&req) {
        let _ = req.respond(reply(403, "text/plain", why.as_bytes().to_vec()));
        return;
    }
    if *req.method() == Method::Post && !authorized(&req) {
        let _ = req.respond(json_reply(401, json!({ "error": "the code from the PS5 notification is needed" })));
        return;
    }
    let url = req.url().to_string();
    let (path, query) = url.split_once('?').unwrap_or((&url, ""));
    let res = match (req.method().clone(), path) {
        (Method::Get, "/") => page(),
        (Method::Get, "/api/status") => json_reply(200, status()),
        (Method::Get, "/api/images") => json_reply(200, images::list()),
        (Method::Get, "/api/log") => log_since(query_arg(query, "from").parse().unwrap_or(0)),
        (Method::Get, "/api/file") => match file_path(query_arg(query, "name")) {
            Some(p) => json_reply(200, json!({ "text": std::fs::read_to_string(p).ok() })),
            None => json_reply(404, json!({ "error": "no such file" })),
        },
        (Method::Post, "/api/file") => with(&mut req, |t: Text| save_file(query_arg(query, "name"), &t.text)),
        (Method::Post, "/api/settings") => with(&mut req, |s| match settings::save(&s) {
            Ok(()) => json_reply(200, json!({})),
            Err(e) => json_reply(400, json!({ "error": e })),
        }),
        (Method::Post, "/api/reinstall") => with(&mut req, |r: Reinstall| {
            start(Job::Reinstall, move || disk::reinstall(&images::normalize(&r.image), &r.filesystem, &r.backend))
        }),
        (Method::Post, "/api/data-boot") => with(&mut req, |d: DataBoot| {
            if d.install && !d.erase_ok {
                return json_reply(400, json!({ "error": "the installer erases the M.2 SSD: erase_ok is needed" }));
            }
            start(Job::DataBoot, move || databoot::run(d.install))
        }),
        (Method::Post, "/api/boot-files") => {
            with(&mut req, |b: BootFiles| start(Job::BootFiles, move || databoot::update(&b.reference)))
        }
        (Method::Post, "/api/linux") => with(&mut req, |o: loader::Once| match o.args() {
            Ok(once) => start(Job::Linux, move || loader::start(&once)),
            Err(e) => json_reply(400, json!({ "error": e })),
        }),
        (Method::Post, "/api/cancel") => cancel(),
        (Method::Post, "/api/quit") => match running() {
            Some(j) => json_reply(409, json!({ "error": format!("{j} is running") })),
            None => {
                log("a new ps5-bootc takes over");
                let _ = req.respond(json_reply(200, json!({})));
                std::process::exit(0);
            }
        },
        _ => reply(404, "text/plain", b"not found".to_vec()),
    };
    let _ = req.respond(res);
}

fn running() -> Option<Job> {
    STATE.lock().unwrap().job
}

fn log_since(from: usize) -> Resp {
    let s = STATE.lock().unwrap();
    json_reply(200, json!({ "next": s.log.next(), "lines": s.log.from(from), "job": s.job, "progress": s.progress }))
}

fn cancel() -> Resp {
    if let Some(j) = running() {
        CANCEL.store(true, Ordering::Relaxed);
        log(&format!("{j}: cancelling"));
    }
    json_reply(200, json!({}))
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

fn start(job: Job, f: impl FnOnce() -> Result<(), String> + Send + 'static) -> Resp {
    {
        let mut s = STATE.lock().unwrap();
        if let Some(j) = s.job {
            return json_reply(409, json!({ "error": format!("{j} is running") }));
        }
        s.job = Some(job);
        CANCEL.store(false, Ordering::Relaxed);
    }
    let name = job.to_string();
    let spawned = std::thread::Builder::new().stack_size(STACK).spawn(move || {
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
    json_reply(200, json!({ "started": job }))
}

/// Stage-1's list of every root's boot entries, as of the last start of Linux.
fn boot_entries() -> Vec<Value> {
    let text = disk::fat_dir().and_then(|d| std::fs::read_to_string(d.join(entries::FILE)).ok()).unwrap_or_default();
    entries::parse(&text)
        .iter()
        .map(|e| json!({ "root": e.root, "name": e.name, "id": e.id, "title": e.title }))
        .collect()
}
