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

/// The PS5's Bluetooth chip as a FreeBSD ugen node: HCI commands go to an interface over the control endpoint.
mod hci {
    use std::fs::{File, OpenOptions};
    use std::os::fd::AsRawFd;

    unsafe extern "C" {
        fn ioctl(fd: i32, req: u64, ...) -> i32;
    }
    const USB_GET_DEVICE_DESC: u64 = 0x4012_5569;
    const USB_GET_FULL_DESC: u64 = 0xc020_556b;
    const USB_GET_IFACE_DRIVER: u64 = 0xc020_5579;
    const USB_DO_REQUEST: u64 = 0xc018_556f;

    #[repr(C)]
    #[derive(Default)]
    struct GenDesc {
        data: usize,
        lang_id: u16,
        maxlen: u16,
        actlen: u16,
        offset: u16,
        config_index: u8,
        string_index: u8,
        iface_index: u8,
        altif_index: u8,
        endpt_index: u8,
        report_type: u8,
        reserved: [u8; 8],
    }

    #[repr(C)]
    struct CtlRequest {
        data: *const u8,
        flags: u16,
        actlen: u16,
        addr: u8,
        request: [u8; 8],
    }

    /// The Bluetooth chips' USB vendors: MediaTek, Marvell (the first PS5's IW620).
    const VENDORS: [u16; 2] = [0x0e8d, 0x1286];

    pub struct Chip {
        pub node: String,
        f: File,
        pub id: (u16, u16),
    }

    impl Chip {
        pub fn find() -> Option<Chip> {
            (0..4).flat_map(|b| (1..16).map(move |d| format!("/dev/ugen{b}.{d}"))).find_map(|node| {
                let f = OpenOptions::new().read(true).write(true).open(&node).ok()?;
                let mut dd = [0u8; 18];
                (unsafe { ioctl(f.as_raw_fd(), USB_GET_DEVICE_DESC, dd.as_mut_ptr()) } == 0).then_some(())?;
                let id = (u16::from_le_bytes([dd[8], dd[9]]), u16::from_le_bytes([dd[10], dd[11]]));
                VENDORS.contains(&id.0).then_some(Chip { node, f, id })
            })
        }

        /// The HCI interfaces in the current configuration.
        pub fn hci_interfaces(&self) -> Vec<u8> {
            let mut cfg = [0u8; 1024];
            let mut g = GenDesc {
                data: cfg.as_mut_ptr() as usize,
                maxlen: cfg.len() as u16,
                config_index: 0xff,
                ..Default::default()
            };
            if unsafe { ioctl(self.f.as_raw_fd(), USB_GET_FULL_DESC, &mut g) } != 0 {
                return vec![];
            }
            super::hci_interfaces(&cfg[..(g.actlen as usize).min(cfg.len())])
        }

        /// The kernel driver that holds interface `i`, if any.
        pub fn driver(&self, i: u8) -> Option<String> {
            let mut name = [0u8; 64];
            let mut g = GenDesc {
                data: name.as_mut_ptr() as usize,
                maxlen: name.len() as u16 - 1,
                iface_index: i,
                ..Default::default()
            };
            (unsafe { ioctl(self.f.as_raw_fd(), USB_GET_IFACE_DRIVER, &mut g) } == 0).then_some(())?;
            Some(String::from_utf8_lossy(name.split(|&c| c == 0).next()?).into_owned())
        }

        /// An HCI command to interface `iface`.
        pub fn cmd(&self, iface: u8, op: u16, params: &[u8]) -> bool {
            let mut pkt = op.to_le_bytes().to_vec();
            pkt.push(params.len() as u8);
            pkt.extend_from_slice(params);
            let mut request = [0x20, 0, 0, 0, iface, 0, 0, 0]; // class request to the device
            request[6..8].copy_from_slice(&(pkt.len() as u16).to_le_bytes());
            let r = CtlRequest { data: pkt.as_ptr(), flags: 0, actlen: 0, addr: 0, request };
            unsafe { ioctl(self.f.as_raw_fd(), USB_DO_REQUEST, &r) == 0 }
        }
    }
}

/// The HCI interfaces in configuration descriptor `cfg`: class e0/01/01 with an interrupt endpoint (events), not
/// the isochronous ones for audio.
fn hci_interfaces(cfg: &[u8]) -> Vec<u8> {
    let (mut out, mut at, mut hci) = (vec![], 0, None);
    while at + 2 <= cfg.len() && cfg[at] >= 2 {
        let d = &cfg[at..(at + cfg[at] as usize).min(cfg.len())];
        match d.get(1) {
            // An interface, alternate setting 0.
            Some(4) if d.len() >= 9 => hci = (d[3] == 0 && d[5..8] == [0xe0, 1, 1]).then_some(d[2]),
            // Its interrupt endpoint.
            Some(5) if d.len() >= 7 && d[3] & 3 == 3 => out.extend(hci.take()),
            _ => {}
        }
        at += cfg[at] as usize;
    }
    out
}

/// Ends PS5 OS's Bluetooth links before Linux starts. Linux resets the chip without telling the pads, so a
/// DualSense that PS5 OS has (as after waking the PS5 with it) holds on to that link and ignores its PS button
/// until it times out. HCI Disconnect, reason "power off", for every connection handle: PS5 OS's events are not
/// ours to read, so which handles are in use is not known.
pub fn drop_pads() {
    let Some(chip) = hci::Chip::find() else {
        log("Bluetooth: no chip found under /dev/ugen*");
        return;
    };
    let ifaces = chip.hci_interfaces();
    let held: Vec<String> =
        ifaces.iter().map(|&i| format!("{i}:{}", chip.driver(i).unwrap_or_else(|| "-".into()))).collect();
    log(&format!("Bluetooth: {} {:04x}:{:04x}, HCI interfaces {}", chip.node, chip.id.0, chip.id.1, held.join(" ")));
    let start = std::time::Instant::now();
    let mut failed = 0;
    for handle in 0..=0x0effu16 {
        for &i in &ifaces {
            let [lo, hi] = handle.to_le_bytes();
            if !chip.cmd(i, 0x0406, &[lo, hi, 0x15]) {
                failed += 1;
            }
        }
        if failed > 64 {
            log(&format!("Bluetooth: commands fail; stopped at handle {handle:#05x}"));
            break;
        }
    }
    log(&format!("Bluetooth: links dropped in {:.1} s", start.elapsed().as_secs_f32()));
}
