//! What the payload asks of PS5 OS.
use crate::{PORT, log};
use ps5::sys::{sceSystemServiceLaunchWebBrowser, sceUserServiceInitialize};

#[link(name = "SceSystemService")]
unsafe extern "C" {
    fn sceSystemServicePowerTick() -> i32;
}
#[link(name = "SceRegMgr")]
unsafe extern "C" {
    fn sceRegMgrGetInt(key: i64, v: *mut i32) -> i32;
    fn sceRegMgrGetStr(key: i64, v: *mut u8, n: i32) -> i32;
    fn sceRegMgrGetBin(key: i64, v: *mut u8, n: i32) -> i32;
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

fn reg_bytes(key: i64, n: usize) -> Option<Vec<u8>> {
    let mut b = vec![0u8; n];
    (unsafe { sceRegMgrGetStr(key, b.as_mut_ptr(), n as i32) } == 0).then_some(b)
}

/// The PS5 OS network profiles' Wi-Fi names, the one in use first, and the passphrases.
/// Key IDs from ps5-payload-dev/regdump.
fn wifi_profiles() -> impl Iterator<Item = (String, Option<String>)> {
    let key = |n: i64, key: i64| (n - 1) * 0x10000 + key;
    let mut cur = 0;
    unsafe { sceRegMgrGetInt(0x1419_0B00, &mut cur) };
    let cur = cur as i64;
    let text = |b: Vec<u8>| String::from_utf8(b.split(|&c| c == 0).next()?.to_vec()).ok().filter(|s| !s.is_empty());
    std::iter::once(cur).chain((1..=10).filter(move |&p| p != cur)).filter(|p| (1..=10).contains(p)).filter_map(
        move |p| {
            let mut dev = 0;
            (unsafe { sceRegMgrGetInt(key(p, 0x143C_0200), &mut dev) } == 0 && dev == 1).then_some(())?;
            let ssid = reg_bytes(key(p, 0x143C_4001), 33).filter(|b| b[32] == 0).and_then(text)?;
            Some((ssid, reg_bytes(key(p, 0x143C_4006), 260).and_then(text)))
        },
    )
}

/// The Wi-Fi PS5 OS uses (its name only).
pub fn wifi() -> Option<String> {
    wifi_profiles().map(|(ssid, _)| ssid).find(|s| !s.contains(['\r', '\n']))
}

/// Every Wi-Fi network PS5 OS knows, once each, for Linux.
pub fn networks() -> Vec<(String, Option<String>)> {
    let mut out: Vec<(String, Option<String>)> = vec![];
    for n in wifi_profiles() {
        if !out.iter().any(|o| o.0 == n.0) {
            out.push(n);
        }
    }
    out
}

unsafe extern "C" {
    fn set_offsets() -> i32;
    fn init_global_vars() -> i32;
    fn dump_device_firmwares(boot_file_path: *const std::ffi::c_char) -> i32;
    fn dump_bluetooth_pairings(boot_file_path: *const std::ffi::c_char) -> i32;
}

/// ps5-linux-loader's dumps into `dir`, beside the boot files: the Wi-Fi (and PS5 Pro GPU)
/// firmware and the Bluetooth pairings.
pub fn dump(dir: &std::path::Path) {
    static READY: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if !*READY.get_or_init(|| unsafe { set_offsets() == 0 && init_global_vars() == 0 }) {
        log("ps5-linux-loader has no offsets for this firmware: no firmware for Linux");
        return;
    }
    let Ok(path) = std::ffi::CString::new(dir.join("initrd.img").into_os_string().into_encoded_bytes()) else { return };
    if unsafe { dump_device_firmwares(path.as_ptr()) } < 0 {
        log("could not dump the device firmware for Linux");
    }
    if unsafe { dump_bluetooth_pairings(path.as_ptr()) } < 0 {
        log("could not export the Bluetooth pairings");
    }
}

unsafe extern "C" {
    fn sync();
    fn getfsstat(buf: *mut u8, size: i64, mode: i32) -> i32;
    fn unmount(dir: *const std::ffi::c_char, flags: i32) -> i32;
    fn sysctl(name: *const i32, namelen: u32, old: *mut u8, oldlen: *mut usize, new: *const u8, newlen: usize) -> i32;
}

/// The mount table: (from, on) of each mount.
fn mounts() -> Vec<(String, std::ffi::CString)> {
    // struct statfs of the SDK (FreeBSD 11): 472 bytes, names of 88 at 296 and 384.
    const SIZE: usize = 472;
    const MNT_NOWAIT: i32 = 2;
    let n = unsafe { getfsstat(std::ptr::null_mut(), 0, MNT_NOWAIT) };
    let mut buf = vec![0u8; (n.max(0) as usize + 16) * SIZE];
    let n = unsafe { getfsstat(buf.as_mut_ptr(), buf.len() as i64, MNT_NOWAIT) };
    let name = |m: &[u8], o: usize| std::ffi::CStr::from_bytes_until_nul(&m[o..o + 88]).ok().map(|c| c.to_owned());
    buf.chunks(SIZE)
        .take(n.max(0) as usize)
        .filter_map(|m| Some((name(m, 296)?.to_string_lossy().into_owned(), name(m, 384)?)))
        .collect()
}

/// PS5 OS's volumes on the M.2 SSD: ssd1..9 (ssd0 is the internal one).
fn m2_mounts() -> Vec<(String, std::ffi::CString)> {
    let m2 = |from: &str| {
        let d = from.strip_prefix("/dev/").unwrap_or(from).as_bytes();
        d.starts_with(b"ssd") && matches!(d.get(3), Some(b'1'..=b'9'))
    };
    mounts().into_iter().filter(|(from, _)| m2(from)).collect()
}

fn sysctl_bytes(mib: &[i32]) -> Option<Vec<u8>> {
    let mut len = 0;
    unsafe { sysctl(mib.as_ptr(), mib.len() as u32, std::ptr::null_mut(), &mut len, std::ptr::null(), 0) };
    let mut buf = vec![0u8; len + 64 * 1024];
    len = buf.len();
    (unsafe { sysctl(mib.as_ptr(), mib.len() as u32, buf.as_mut_ptr(), &mut len, std::ptr::null(), 0) } == 0).then(
        || {
            buf.truncate(len);
            buf
        },
    )
}

/// Records of a kern.proc sysctl, each led by its size.
fn records(buf: &[u8]) -> impl Iterator<Item = &[u8]> {
    let mut rest = buf;
    std::iter::from_fn(move || {
        let len = i32::from_ne_bytes(rest.get(..4)?.try_into().ok()?) as usize;
        let (r, next) = (rest.get(..len.max(4))?, &rest[len.max(4)..]);
        rest = next;
        (len > 0).then_some(r)
    })
}

/// What keeps `on` busy: mounts inside it or from it, and processes with files (or their
/// working directory) in it.
fn inside(p: &str, dir: &str) -> bool {
    p.strip_prefix(dir).is_some_and(|r| r.is_empty() || r.starts_with('/'))
}

/// Mounts inside `on` or of a path in it (nullfs, such as /mnt/original_m2 of /mnt/ext1),
/// the deepest first.
fn inner_mounts(on: &str) -> Vec<(String, std::ffi::CString)> {
    let mut m: Vec<_> = mounts()
        .into_iter()
        .filter(|(from, o)| {
            let o = o.to_string_lossy();
            o != on && (inside(&o, on) || inside(from, on))
        })
        .collect();
    m.sort_by_key(|(_, o)| std::cmp::Reverse(o.as_bytes().len()));
    m
}

fn holders(on: &str) -> Vec<String> {
    let inside = |p: &str| inside(p, on);
    let mut out: Vec<String> =
        inner_mounts(on).iter().map(|(from, o)| format!("mount {from} on {}", o.to_string_lossy())).collect();
    // kinfo_proc as this kernel has it (ps5-payload-dev/shsrv): pid at 72, name at 447.
    const CTL_KERN: i32 = 1;
    const KERN_PROC: i32 = 14;
    const KERN_PROC_PROC: i32 = 8;
    const KERN_PROC_FILEDESC: i32 = 33;
    let Some(procs) = sysctl_bytes(&[CTL_KERN, KERN_PROC, KERN_PROC_PROC, 0]) else {
        out.push(format!("no process list: {}", std::io::Error::last_os_error()));
        return out;
    };
    let needle = on.as_bytes();
    for p in records(&procs).filter(|p| p.len() >= 464) {
        let pid = i32::from_ne_bytes(p[72..76].try_into().unwrap());
        let name = std::ffi::CStr::from_bytes_until_nul(&p[447..464]).map(|c| c.to_string_lossy()).unwrap_or_default();
        let Some(files) = sysctl_bytes(&[CTL_KERN, KERN_PROC, KERN_PROC_FILEDESC, pid]) else { continue };
        // A path anywhere in a kinfo_file record: its layout is left alone.
        let mut paths: Vec<String> = records(&files)
            .filter_map(|f| {
                let at = f.windows(needle.len()).position(|w| w == needle)?;
                let path = std::ffi::CStr::from_bytes_until_nul(&f[at..]).ok()?.to_string_lossy().into_owned();
                inside(&path).then_some(path)
            })
            .collect();
        paths.sort();
        paths.dedup();
        if !paths.is_empty() {
            out.push(format!("{name} ({pid}): {}", paths.join(" ")));
        }
    }
    out
}

/// At start: whether PS5 OS has the M.2 SSD mounted and what keeps it busy. Reads only.
pub fn m2_report() {
    for (from, on) in m2_mounts() {
        let on = on.to_string_lossy();
        let h = holders(&on);
        log(&format!(
            "M.2 SSD: PS5 OS has {from} on {on}; in use by: {}",
            if h.is_empty() { "nothing".into() } else { h.join("; ") }
        ));
    }
}

/// Unmounts PS5 OS's volumes on the M.2 SSD, mounts of them first (shcheglovnd/ps5-m2unmount
/// unmounts the volume alone). Linux starts from rest mode, so PS5 OS never unmounts them,
/// and without this its next boot repairs the M.2. Never forced.
pub fn unmount_m2() {
    unsafe { sync() };
    let found = m2_mounts();
    if found.is_empty() {
        let seen: Vec<String> = mounts()
            .into_iter()
            .filter(|(f, _)| f.starts_with("/dev/"))
            .map(|(f, o)| format!("{f} on {}", o.to_string_lossy()))
            .collect();
        let msg = format!("M.2: not mounted. Mounts: {}", seen.join(", "));
        log(&msg);
        toast(&msg);
    }
    for (from, on) in found {
        let on_s = on.to_string_lossy();
        for (f, o) in inner_mounts(&on_s) {
            let r = if unsafe { unmount(o.as_ptr(), 0) } == 0 {
                "unmounted".into()
            } else {
                format!("stays: {}", std::io::Error::last_os_error())
            };
            log(&format!("M.2 SSD: {f} on {}: {r}", o.to_string_lossy()));
        }
        if unsafe { unmount(on.as_ptr(), 0) } == 0 {
            log(&format!("M.2 SSD: unmounted {on_s} ({from})"));
            toast(&format!("M.2 unmounted: {on_s}"));
            continue;
        }
        let err = std::io::Error::last_os_error();
        let h = holders(&on_s);
        log(&format!("M.2 SSD: {on_s} ({from}) stays mounted: {err}; in use by: {}", h.join("; ")));
        toast(&format!("M.2 busy: {}", h.first().map_or(err.to_string(), |h| h.clone())));
    }
}

/// The registry entries PS5 OS has without an index: name, key, type (0 int, 1 string,
/// 2 binary), size. From ps5-payload-dev/regdump's regmgr.h, without passwords, keys and accounts.
const REG_KEYS: &str = include_str!("regkeys.txt");
const STANDBY_START: i64 = 42076416;

/// Every entry of REG_KEYS: ints as they are, strings and binaries as a hash, so that no
/// secret reaches the log.
fn reg_snapshot() -> Vec<(&'static str, String)> {
    let mut buf = vec![0u8; 2048];
    REG_KEYS
        .lines()
        .filter_map(|l| {
            let mut w = l.split(' ');
            let (name, key, typ, size) = (w.next()?, w.next()?.parse::<i64>().ok()?, w.next()?, w.next()?);
            let n = size.parse::<usize>().ok()?.clamp(1, buf.len());
            let v = if typ == "0" {
                let mut v = 0;
                match unsafe { sceRegMgrGetInt(key, &mut v) } {
                    0 => format!("{v:#x}"),
                    e => format!("err{:#x}", e as u32),
                }
            } else {
                buf.fill(0);
                let r = match typ {
                    "1" => unsafe { sceRegMgrGetStr(key, buf.as_mut_ptr(), n as i32) },
                    _ => unsafe { sceRegMgrGetBin(key, buf.as_mut_ptr(), n as i32) },
                };
                match r {
                    0 => {
                        let h = buf[..n]
                            .iter()
                            .fold(0xcbf2_9ce4_8422_2325u64, |h, &c| (h ^ c as u64).wrapping_mul(0x100_0000_01b3));
                        let zero = buf[..n].iter().all(|&c| c == 0);
                        if zero { "zero".into() } else { format!("h{h:016x}") }
                    }
                    e => format!("err{:#x}", e as u32),
                }
            };
            Some((name, v))
        })
        .collect()
}

fn reg_diff(old: &[(impl AsRef<str>, String)], new: &[(&str, String)]) -> String {
    let d: Vec<String> = new
        .iter()
        .filter_map(|(n, v)| {
            let o = old.iter().find(|(on, _)| on.as_ref() == *n).map(|(_, v)| v.as_str());
            (o != Some(v.as_str())).then(|| format!("{n} {}->{v}", o.unwrap_or("?")))
        })
        .collect();
    if d.is_empty() { "no change".into() } else { d.join(", ") }
}

const POWER_LOG: &str = "/data/ps5-bootc-power.log";
const REG_SNAP: &str = "/data/ps5-bootc-reg.txt";

/// Appends to /data/ps5-bootc-power.log, synced: it has to outlast rest mode and Linux.
fn power_note(what: &str) {
    use std::io::Write;
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(POWER_LOG) {
        let _ = writeln!(f, "{t} {what}");
        let _ = f.sync_all();
    }
    unsafe { sync() };
}

/// At start: the notes from before (the last Linux start among them), and what changed in
/// the registry since the payload last started.
pub fn power_report() {
    let old = std::fs::read_to_string(POWER_LOG).unwrap_or_default();
    for l in old.lines().rev().take(8).collect::<Vec<_>>().into_iter().rev() {
        log(&format!("power before: {l}"));
    }
    let now = reg_snapshot();
    let prev: Vec<(String, String)> = std::fs::read_to_string(REG_SNAP)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| l.split_once(' ').map(|(n, v)| (n.to_string(), v.to_string())))
        .collect();
    let d = if prev.is_empty() { "first snapshot".into() } else { reg_diff(&prev, &now) };
    log(&format!("registry since the last payload start: {d}"));
    power_note(&format!("payload start, registry since the last start: {d}"));
    let text: String = now.iter().map(|(n, v)| format!("{n} {v}\n")).collect();
    let _ = std::fs::write(REG_SNAP, text);
}

/// From Start Linux until rest mode: what rest mode changes in the registry.
pub fn power_watch() {
    let start = reg_snapshot();
    power_note("start linux");
    std::thread::spawn(move || {
        for _ in 0..600 {
            std::thread::sleep(std::time::Duration::from_millis(100));
            let mut b = [0u8; 8];
            if unsafe { sceRegMgrGetBin(STANDBY_START, b.as_mut_ptr(), 8) } == 0 && b != [0; 8] {
                let rest = reg_snapshot();
                power_note(&format!("rest mode, registry since start linux: {}", reg_diff(&start, &rest)));
                std::thread::sleep(std::time::Duration::from_secs(1));
                power_note(&format!("1 s later: {}", reg_diff(&rest, &reg_snapshot())));
                return;
            }
        }
    });
}
