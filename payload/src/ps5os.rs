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
    fn sceRegMgrSetBin(key: i64, v: *const u8, n: i32) -> i32;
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

/// PS5 OS's power entries in the registry (keys from ps5-payload-dev/regdump). Reads only.
const STANDBY_START: i64 = 42076416;

fn power_state() -> String {
    const INTS: [(&str, i64); 7] = [
        ("shutdown_status", 42077696),
        ("power_history", 42076928),
        ("session_count", 42077440),
        ("suspend_to_ram", 42076160),
        ("spwakeup", 42077184),
        ("bootcount", 17235968),
        ("update_reboot_flag", 41944064),
    ];
    let mut out: Vec<String> = INTS
        .iter()
        .map(|&(n, k)| {
            let mut v = 0;
            match unsafe { sceRegMgrGetInt(k, &mut v) } {
                0 => format!("{n}={v:#x}"),
                e => format!("{n}=err{:#x}", e as u32),
            }
        })
        .collect();
    let mut b = [0u8; 8];
    out.push(match unsafe { sceRegMgrGetBin(STANDBY_START, b.as_mut_ptr(), 8) } {
        0 => format!("standby_start={}", b.iter().map(|c| format!("{c:02x}")).collect::<String>()),
        e => format!("standby_start=err{:#x}", e as u32),
    });
    out.join(" ")
}

const POWER_LOG: &str = "/data/ps5-bootc-power.log";

/// Appends the power entries to /data/ps5-bootc-power.log, synced: it has to outlast
/// rest mode and Linux.
fn power_note(when: &str) -> String {
    use std::io::Write;
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let line = format!("{t} {when}: {}", power_state());
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(POWER_LOG) {
        let _ = writeln!(f, "{line}");
        let _ = f.sync_all();
    }
    unsafe { sync() };
    line
}

/// At start: the power entries noted before (the last Linux start among them), then now.
pub fn power_report() {
    let old = std::fs::read_to_string(POWER_LOG).unwrap_or_default();
    for l in old.lines().rev().take(20).collect::<Vec<_>>().into_iter().rev() {
        log(&format!("power before: {l}"));
    }
    log(&format!("power now: {}", power_note("payload start")));
    let top: Vec<String> = std::fs::read_dir("/system_data")
        .map(|d| d.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect())
        .unwrap_or_default();
    log(&format!("/system_data: {}", top.join(" ")));
    log(&format!("{REG_DIR}: {}", reg_files(None)));
}

/// Where PS5 OS keeps its registry, as PS4 does.
const REG_DIR: &str = "/system_data/settings";

/// The registry files: size, modification time and, with `find`, where it occurs.
fn reg_files(find: Option<&[u8]>) -> String {
    let Ok(dir) = std::fs::read_dir(REG_DIR) else { return format!("no {REG_DIR}") };
    let mut out: Vec<String> = dir
        .flatten()
        .filter_map(|e| {
            let m = e.metadata().ok().filter(|m| m.is_file())?;
            let t = m.modified().ok()?.duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
            let mut l = format!("{} {}b@{t}", e.file_name().to_string_lossy(), m.len());
            if let Some(n) = find.filter(|_| m.len() <= 64 << 20) {
                let at: Vec<String> = std::fs::read(e.path())
                    .unwrap_or_default()
                    .windows(n.len())
                    .enumerate()
                    .filter(|(_, w)| *w == n)
                    .map(|(i, _)| format!("{i:#x}"))
                    .collect();
                if !at.is_empty() {
                    l += &format!(" has it at {}", at.join(","));
                }
            }
            Some(l)
        })
        .collect();
    out.sort();
    out.join(", ")
}

/// From Start Linux until rest mode: note the power entries whenever they change.
pub fn power_watch() {
    let mut last = power_state();
    log(&format!("power: {}", power_note("start linux")));
    std::thread::spawn(move || {
        for _ in 0..600 {
            std::thread::sleep(std::time::Duration::from_millis(100));
            let now = power_state();
            if now != last {
                power_note("changed");
                last = now;
                // Rest mode records when it started; a cold boot that finds it set may be
                // what PS5 OS calls not turned off properly. Put back the value it has awake.
                let mut b = [0u8; 8];
                if unsafe { sceRegMgrGetBin(STANDBY_START, b.as_mut_ptr(), 8) } == 0 && b != [0; 8] {
                    // Whether it reaches the registry files on disk.
                    power_note(&format!("files before: {}", reg_files(Some(&b))));
                    let r = unsafe { sceRegMgrSetBin(STANDBY_START, [0u8; 8].as_ptr(), 8) };
                    power_note(&format!("standby_start set to 0: {:#x}", r as u32));
                    last = power_state();
                    let mut files = String::new();
                    for _ in 0..25 {
                        let f = reg_files(Some(&b));
                        if f != files {
                            power_note(&format!("files: {f}"));
                            files = f;
                        }
                        std::thread::sleep(std::time::Duration::from_millis(200));
                    }
                }
            }
        }
    });
}
