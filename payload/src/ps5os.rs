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

fn reg_str(key: i64, n: usize) -> Option<String> {
    let mut b = vec![0u8; n];
    (unsafe { sceRegMgrGetStr(key, b.as_mut_ptr(), n as i32) } == 0).then_some(())?;
    let s = String::from_utf8_lossy(b.split(|&c| c == 0).next()?).into_owned();
    (!s.is_empty() && !s.contains(['\r', '\n'])).then_some(s)
}

/// The Wi-Fi PS5 OS uses (its name only; the loader hands the passphrase over). Key IDs from ps5-payload-dev/regdump.
pub fn wifi() -> Option<String> {
    let profile = |n: i64, key: i64| (n - 1) * 0x10000 + key;
    let mut cur = 0;
    unsafe { sceRegMgrGetInt(0x1419_0B00, &mut cur) };
    let cur = cur as i64;
    std::iter::once(cur).chain((1..=10).filter(|&p| p != cur)).filter(|p| (1..=10).contains(p)).find_map(|p| {
        let mut dev = 0;
        let wifi = unsafe { sceRegMgrGetInt(profile(p, 0x143C_0200), &mut dev) } == 0 && dev == 1;
        wifi.then_some(())?;
        reg_str(profile(p, 0x143C_4001), 33)
    })
}
