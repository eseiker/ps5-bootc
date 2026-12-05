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

/// Unmounts PS5 OS's volumes on the M.2 SSD (ssd1..9; ssd0 is the internal one), as
/// shcheglovnd/ps5-m2unmount does. Linux starts from rest mode, so PS5 OS never
/// unmounts them, and without this its next boot repairs the M.2. Never forced.
pub fn unmount_m2() {
    unsafe extern "C" {
        fn sync();
        fn getfsstat(buf: *mut u8, size: i64, mode: i32) -> i32;
        fn unmount(dir: *const std::ffi::c_char, flags: i32) -> i32;
    }
    // struct statfs of the SDK (FreeBSD 11): 472 bytes, names of 88 at 296 and 384.
    const SIZE: usize = 472;
    const MNT_NOWAIT: i32 = 2;
    unsafe { sync() };
    let n = unsafe { getfsstat(std::ptr::null_mut(), 0, MNT_NOWAIT) };
    let mut buf = vec![0u8; (n.max(0) as usize + 16) * SIZE];
    let n = unsafe { getfsstat(buf.as_mut_ptr(), buf.len() as i64, MNT_NOWAIT) };
    if n < 0 {
        log(&format!("M.2 SSD left mounted: no mount table: {}", std::io::Error::last_os_error()));
        return;
    }
    let (mut done, mut seen) = (vec![], vec![]);
    for m in buf.chunks(SIZE).take(n as usize) {
        let name = |o: usize| std::ffi::CStr::from_bytes_until_nul(&m[o..o + 88]).ok();
        let (Some(from), Some(on)) = (name(296), name(384)) else { continue };
        let dev = from.to_bytes();
        let dev = dev.strip_prefix(b"/dev/").unwrap_or(dev);
        let (from_s, on_s) = (from.to_string_lossy(), on.to_string_lossy());
        if !(dev.starts_with(b"ssd") && matches!(dev.get(3), Some(b'1'..=b'9'))) {
            let line = format!("{from_s} on {on_s}");
            if from.to_bytes().starts_with(b"/dev/") && !seen.contains(&line) {
                seen.push(line);
            }
            continue;
        }
        if unsafe { unmount(on.as_ptr(), 0) } == 0 {
            done.push(format!("unmounted {on_s} ({from_s})"));
        } else {
            done.push(format!("{on_s} ({from_s}) stays mounted: {}", std::io::Error::last_os_error()));
        }
    }
    let msg = if done.is_empty() {
        format!("M.2 SSD: no PS5 OS volume on it is mounted. Mounts: {}", seen.join(", "))
    } else {
        format!("M.2 SSD: {}", done.join("; "))
    };
    log(&msg);
    toast(&msg);
}
