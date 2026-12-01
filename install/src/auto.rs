//! The installer stage-1 runs (README): the M.2 SSD, or with target=usb
//! the USB drive. Exit 2: no network, stage-1 reboots.
use crate::{LABEL, Res, Root, disk_path, env, init, install, log, sysfs, usb};
use ps5_image::registry::{find, find_layer};
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::Path;
use std::process::{Command, Stdio, exit};
use std::thread::sleep;
use std::time::Duration;

/// The payload's settings; the second from payloads before 0.2.8.
const CONF: [&str; 2] = ["/ps5-bootc-install.conf", "/ps5-install.conf"];
const MODULES: &str = "/installer";
pub const LOG: &str = "/tmp/ps5-install.log";
const WPA_LOG: &str = "/tmp/wpa.log";
const PORT: u16 = 8085;
const ADDR: &str = "/tmp/ps5-install.addr";

fn offline(msg: &str) -> ! {
    log(msg);
    exit(2)
}

fn get(conf: &str, key: &str) -> Option<String> {
    let v = conf.lines().find_map(|l| l.strip_prefix(key)?.strip_prefix('='))?;
    Some(v.trim_end_matches('\r').to_string()).filter(|v| !v.is_empty())
}

fn ok(cmd: &str, args: &[&str]) -> bool {
    Command::new(cmd).args(args).stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|s| s.success())
}

fn wait_for(secs: u32, there: impl Fn() -> bool) -> bool {
    (0..secs).any(|_| there() || { sleep(Duration::from_secs(1)); false }) || there()
}

pub fn run(root: &str) -> Res {
    if let Ok(f) = File::create(LOG) {
        let _ = crate::LOG_FILE.set(f);
    }
    let path = env("PS5_M2_CONF").unwrap_or_else(|| CONF.into_iter().find(|c| Path::new(c).exists()).unwrap_or(CONF[0]).into());
    let conf = fs::read_to_string(&path).map_err(|e| format!("{path}: {e}"))?;
    let dry = get(&conf, "dryrun").is_some_and(|d| d != "0");
    let usb = get(&conf, "target").as_deref() == Some("usb");
    let label = get(&conf, "label").unwrap_or_else(|| if usb { usb::LABEL } else { LABEL }.into());
    let r = Root::new(get(&conf, "filesystem").as_deref().unwrap_or("ext4"), &label, get(&conf, "runtime"))?;
    let (fs, runtime) = (r.fs, &r.runtime);
    if dry {
        log("dryrun: the network and ghcr.io only; nothing is written");
    } else if root != format!("LABEL={label}") && root != format!("PARTLABEL={}", if usb { usb::LABEL } else { LABEL }) {
        return Err(format!("ps5boot.root is {root}, not LABEL={label}; not installing"));
    }
    if !usb {
        // Booted from /data: no FAT to put a kernel on.
        unsafe { std::env::set_var("PS5_M2_EFI", "none") };
    }
    let image = get(&conf, "image").ok_or("no image= in the installer settings")?;
    load_modules();
    let target = match (dry, usb) {
        (true, _) => None,
        (false, true) => Some(prepare_usb()?),
        (false, false) => {
            prepare_disk(&image)?;
            None
        }
    };
    if let Some(t) = get(&conf, "time").filter(|t| t.parse().is_ok_and(|t: u64| now() < t)) {
        if let Ok(o) = Command::new("date").args(["-u", "-s", &format!("@{t}")]).output() {
            log(&format!("clock set to {}", String::from_utf8_lossy(&o.stdout).trim()));
        }
    }
    let ssid = get(&conf, "wifi_ssid");
    let (up, wifi) = network(ssid.as_deref(), get(&conf, "wifi_psk").as_deref());
    let addr = fs::read_to_string(ADDR).ok();
    log(&format!("network on {up}: {}", addr.as_deref().unwrap_or("?")));
    // Its own process: the log stays there when the install fails.
    if Command::new(me()).arg("serve-log").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().is_ok() {
        log(&format!("progress: http://{}:{PORT}/", addr.as_deref().unwrap_or("?")));
    }
    if dry {
        let found = find(&image).and_then(|_| if fs == "ext4" { Ok(()) } else { find_layer(runtime).map(|_| ()) });
        if let Err(e) = found {
            offline(&format!("dryrun: could not look {image} up on ghcr.io: {e}"));
        }
        let via = wifi.filter(|w| *w == up).and(ssid).map_or(String::new(), |s| format!("the Wi-Fi {s} and "));
        log(&format!("dryrun: {via}ghcr.io work. Remove dryrun= and get the boot files again to install"));
        return Ok(());
    }
    let r = match &target {
        Some(s) => usb::install(s, &image, &r),
        None => install(Some(&image), true, false, &r),
    };
    r.map_err(|e| format!("{e}; install failed, start the loader again to retry"))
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

fn me() -> std::path::PathBuf {
    std::env::current_exe().unwrap_or_else(|_| "/usr/bin/ps5-m2-install".into())
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// insmod reads neither modprobe.d nor the command line. amdgpu's: 10-ps5.toml.
fn module_args(module: &str, modprobe: &str, cmdline: &str) -> Vec<String> {
    let mut args: Vec<String> = Vec::new();
    if module == "amdgpu" {
        args.extend(["dpm=0".into(), "gpu_recovery=0".into()]);
    }
    for l in modprobe.lines() {
        if let Some((m, opts)) = l.split_once(char::is_whitespace)
            && m == module
        {
            args.extend(opts.split_whitespace().map(String::from));
        }
    }
    let prefix = format!("{}.", module.replace('-', "_"));
    args.extend(cmdline.split_whitespace().filter_map(|a| a.strip_prefix(&prefix)).map(String::from));
    args
}

fn load_modules() {
    let read = |f: &str| fs::read_to_string(format!("{MODULES}/{f}")).unwrap_or_default();
    let (modprobe, cmdline) = (read("modprobe.conf"), fs::read_to_string("/proc/cmdline").unwrap_or_default());
    for m in read("modules.list").split_whitespace() {
        let args = module_args(m, &modprobe, &cmdline);
        let loaded = Command::new("insmod").arg(format!("{MODULES}/modules/{m}.ko")).args(&args).stderr(Stdio::null()).status();
        if !loaded.is_ok_and(|s| s.success()) {
            log(&format!("could not load {m}"));
        }
    }
}

fn tag(blkid: &str, name: &str) -> String {
    blkid.split_once(&format!(" {name}=\"")).and_then(|(_, v)| v.split('"').next()).unwrap_or("").to_string()
}

fn prepare_disk(image: &str) -> Res {
    let disk = disk_path();
    let part = format!("{disk}p1");
    if !wait_for(10, || Path::new(&disk).exists()) {
        return Err(format!("no M.2 SSD ({disk})"));
    }
    if !sysfs(&part, "uevent").is_some_and(|u| u.lines().any(|l| l == format!("PARTNAME={LABEL}"))) {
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
        (t, l) if unfinished(&t, &l) || (t == "ext4" && l == usb::LABEL) => log(&format!("{part} holds an install that did not finish; installing again")),
        (t, l) => return Err(format!("{part} has a {t} file system labelled '{l}'; not touching it")),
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

/// SSID in hex: any bytes. 64 hex digits: the key itself.
fn wpa_conf(ssid: &str, psk: Option<&str>) -> String {
    let ssid: String = ssid.bytes().map(|b| format!("{b:02x}")).collect();
    let key = match psk {
        None => "  key_mgmt=NONE\n".to_string(),
        Some(p) => {
            let raw = p.len() == 64 && p.bytes().all(|b| b.is_ascii_hexdigit());
            let p = if raw { p.to_string() } else { format!("\"{p}\"") };
            format!("  key_mgmt=WPA-PSK WPA-PSK-SHA256 SAE\n  ieee80211w=1\n  psk={p}\n")
        }
    };
    format!("network={{\n  ssid={ssid}\n{key}}}\n")
}

fn interfaces() -> Vec<String> {
    let mut v: Vec<String> = fs::read_dir("/sys/class/net")
        .map(|d| d.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n != "lo").collect())
        .unwrap_or_default();
    v.sort();
    v
}

fn network(ssid: Option<&str>, psk: Option<&str>) -> (String, Option<String>) {
    if let Some(up) = env("PS5_M2_NET") {
        return (up, None);
    }
    // Up early: a cable has its link by the first DHCP round.
    for n in interfaces() {
        ok("ip", &["link", "set", &n, "up"]);
    }
    let is_wifi = |n: &String| Path::new(&format!("/sys/class/net/{n}/phy80211")).exists();
    let mut wifi = None;
    if let Some(ssid) = ssid {
        wait_for(15, || interfaces().iter().any(is_wifi));
        wifi = interfaces().into_iter().find(is_wifi);
        match &wifi {
            None => log("no Wi-Fi device; ethernet only"),
            Some(w) => {
                let conf = "/tmp/wpa.conf";
                let _ = fs::write(conf, wpa_conf(ssid, psk));
                ok("ip", &["link", "set", w, "up"]);
                log(&format!("joining the Wi-Fi {ssid} on {w}"));
                let out = File::create(WPA_LOG).and_then(|f| Ok((f.try_clone()?, f)));
                let child = out.and_then(|(o, e)| Command::new("wpa_supplicant").args(["-d", "-t", "-D", "nl80211", "-i", w, "-c", conf]).stdout(o).stderr(e).spawn());
                sleep(Duration::from_secs(1));
                if !child.is_ok_and(|mut c| matches!(c.try_wait(), Ok(None))) {
                    let text = fs::read_to_string(WPA_LOG).unwrap_or_default();
                    let last: Vec<&str> = text.lines().rev().take(3).collect();
                    log(&format!("wpa_supplicant failed on {w}: {}", last.into_iter().rev().collect::<Vec<_>>().join(" / ")));
                }
            }
        }
    }
    // The Wi-Fi joins in the background meanwhile.
    let me = me();
    let wired = interfaces().into_iter().filter(|n| Some(n) != wifi.as_ref());
    let all: Vec<String> = wired.chain(wifi.clone()).collect();
    for round in 1..=5 {
        for n in &all {
            let carrier = fs::read_to_string(format!("/sys/class/net/{n}/carrier")).is_ok_and(|c| c.trim() == "1");
            if Some(n) != wifi.as_ref() && !carrier {
                continue;
            }
            log(&format!("DHCP on {n}, try {round} of 5"));
            if ok("udhcpc", &["-i", n, "-n", "-q", "-t", "5", "-T", "3", "-s", &me.to_string_lossy()]) {
                return (n.clone(), wifi);
            }
        }
        if round < 5 {
            sleep(Duration::from_secs(3));
        }
    }
    let ssid = ssid.map_or(String::new(), |s| format!(" {s}"));
    offline(&format!("no network: check the Wi-Fi{ssid} or plug in the ethernet cable"))
}

/// udhcpc's script.
pub fn dhcp_event(event: &str) {
    let var = |k: &str| std::env::var(k).unwrap_or_default();
    let (iface, ip) = (var("interface"), var("ip"));
    if !matches!(event, "deconfig" | "bound" | "renew") {
        return;
    }
    ok("ip", &["addr", "flush", "dev", &iface]);
    if event == "deconfig" {
        ok("ip", &["link", "set", &iface, "up"]);
        return;
    }
    let _ = fs::write(ADDR, &ip);
    let (mask, bcast) = (var("mask"), var("broadcast"));
    let addr = format!("{ip}/{}", if mask.is_empty() { "24" } else { &mask });
    let mut args = vec!["addr", "add", &addr];
    if !bcast.is_empty() {
        args.extend(["broadcast", &bcast]);
    }
    args.extend(["dev", &iface]);
    ok("ip", &args);
    if let Some(r) = var("router").split_whitespace().next() {
        ok("ip", &["route", "replace", "default", "via", r, "dev", &iface]);
    }
    let dns: String = var("dns").split_whitespace().map(|d| format!("nameserver {d}\n")).collect();
    let _ = fs::write("/etc/resolv.conf", dns);
}

fn page(path: &str) -> (&'static str, Vec<u8>) {
    let text = |f: &str| String::from_utf8_lossy(&fs::read(f).unwrap_or_default()).replace('\r', "\n");
    match path {
        "/log.txt" => ("text/plain", text(LOG).into_bytes()),
        "/wpa.txt" => ("text/plain", text(WPA_LOG).into_bytes()),
        _ => {
            let log = text(LOG);
            let lines: Vec<&str> = log.lines().collect();
            let last = lines[lines.len().saturating_sub(80)..].join("\n").replace('&', "&amp;").replace('<', "&lt;");
            let html = format!(
                "<!doctype html><meta charset=\"utf-8\"><meta http-equiv=\"refresh\" content=\"10\">\
                 <title>ps5-bootc install</title><pre>{last}</pre>\
                 <p><a href=\"log.txt\">whole log</a> · <a href=\"wpa.txt\">Wi-Fi log</a></p>"
            );
            ("text/html", html.into_bytes())
        }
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
        let (kind, body) = page(line.split(' ').nth(1).unwrap_or("/"));
        let head = format!("HTTP/1.0 200 OK\r\nContent-Type: {kind}; charset=utf-8\r\nContent-Length: {}\r\n\r\n", body.len());
        let _ = s.write_all(head.as_bytes()).and_then(|_| s.write_all(&body));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conf() {
        let c = "# x\nimage=ghcr.io/a/b:c\r\nwifi_psk=a=b \nimage=other\ndryrun=\n";
        assert_eq!(get(c, "image").as_deref(), Some("ghcr.io/a/b:c"));
        assert_eq!(get(c, "wifi_psk").as_deref(), Some("a=b "));
        assert_eq!(get(c, "dryrun"), None);
        assert_eq!(get(c, "wifi"), None);
    }

    #[test]
    fn wpa() {
        assert_eq!(wpa_conf("a b", None), "network={\n  ssid=612062\n  key_mgmt=NONE\n}\n");
        assert!(wpa_conf("x", Some("pass \"word\"")).contains("\n  psk=\"pass \"word\"\"\n"));
        assert!(wpa_conf("x", Some(&"aB".repeat(32))).contains(&format!("\n  psk={}\n", "aB".repeat(32))));
    }

    #[test]
    fn modules() {
        let args = module_args("amdgpu", "amdgpu  dc=1\nmoal x=1\n", "quiet amdgpu.dpm=1 amdgpux.y=1");
        assert_eq!(args, ["dpm=0", "gpu_recovery=0", "dc=1", "dpm=1"]);
        assert_eq!(module_args("snd-hda", "", "snd_hda.a=b"), ["a=b"]);
    }

    #[test]
    fn blkid() {
        let out = "/dev/nvme0n1p1: LABEL=\"ps5root\" UUID=\"1-2\" TYPE=\"ext4\"\n";
        assert_eq!((tag(out, "TYPE"), tag(out, "LABEL")), ("ext4".into(), "ps5root".into()));
        assert_eq!(tag("", "TYPE"), "");
    }
}
