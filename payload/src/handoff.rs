//! What Linux needs and cannot read itself, as a cpio archive the loader puts in front of initrd.img.
use serde_json::{Value, json};
use std::path::Path;

const WIFI_FW: (&str, &str) = ("lib/nxp/pcieuartiw620_combo_v1.bin", "lib/firmware/nxp/pcieuartiw620_combo_v1.bin");
const VIOLA: [&str; 8] = ["ce", "me", "mec", "mec2", "pfp", "rlc", "sdma", "sdma1"];

/// A newc archive of `files` (name, mode, data), with the directories above them.
pub fn cpio(files: &[(&str, u32, &[u8])]) -> Vec<u8> {
    let mut entries: Vec<(&str, u32, &[u8])> = vec![];
    for &(name, mode, data) in files {
        for (i, _) in name.match_indices('/') {
            if !entries.iter().any(|e| e.0 == &name[..i]) {
                entries.push((&name[..i], 0o40755, &[]));
            }
        }
        entries.push((name, mode, data));
    }
    let mut out = Vec::new();
    let trailer = (0, ("TRAILER!!!", 0, &[][..]));
    for (ino, (name, mode, data)) in entries.into_iter().enumerate().map(|(i, e)| (i + 1, e)).chain([trailer]) {
        let nlink = if mode & 0o40000 != 0 { 2 } else { 1 };
        // ino, mode, uid, gid, nlink, mtime, filesize, 4 x dev, namesize, check
        out.extend(b"070701");
        for v in [ino, mode as usize, 0, 0, nlink, 0, data.len(), 0, 0, 0, 0, name.len() + 1, 0] {
            out.extend(format!("{v:08X}").bytes());
        }
        out.extend(name.bytes().chain([0]));
        out.resize(out.len().next_multiple_of(4), 0);
        out.extend(data);
        out.resize(out.len().next_multiple_of(4), 0);
    }
    out
}

fn read(dir: &Path, name: &str, max: usize) -> Option<Vec<u8>> {
    std::fs::read(dir.join(name)).ok().filter(|b| !b.is_empty() && b.len() <= max)
}

/// Wi-Fi networks for Linux, the one typed on the page first, then the PS5 OS's, each name once.
fn networks() -> Vec<Value> {
    let mut out: Vec<(String, Option<String>)> = crate::settings::typed_wifi().into_iter().collect();
    for n in crate::ps5os::networks() {
        if !out.iter().any(|o| o.0 == n.0) {
            out.push(n);
        }
    }
    out.into_iter()
        .map(|(ssid, psk)| match psk {
            Some(psk) => json!({ "ssid": ssid, "psk": psk }),
            None => json!({ "ssid": ssid }),
        })
        .collect()
}

/// psboot/connection.json: the pairings in ps5-bt-sync.json and the Wi-Fi networks.
fn connection(dir: &Path) -> Vec<u8> {
    let devices = read(dir, "ps5-bt-sync.json", 32 << 10)
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        .and_then(|mut v| v.get_mut("devices").map(Value::take))
        .filter(Value::is_array)
        .unwrap_or_else(|| json!([]));
    let mut out = serde_json::to_vec(&json!({ "version": 2, "devices": devices, "networks": networks() })).unwrap();
    out.push(b'\n');
    out
}

/// The archive for boot files in `dir`, after the dumps there. `from_data`: they are on /data,
/// so the pairings and the Wi-Fi firmware go in too.
pub fn archive(dir: &Path, from_data: bool) -> Vec<u8> {
    let mut files: Vec<(String, u32, Vec<u8>)> = vec![];
    if from_data {
        if let Some(b) = read(dir, "ps5-bt-sync.json", 32 << 10) {
            files.push(("ps5-bt-sync.json".into(), 0o100600, b));
        }
        if let Some(b) = read(dir, WIFI_FW.0, 4 << 20) {
            files.push((WIFI_FW.1.into(), 0o100644, b));
        }
    }
    let viola: Vec<_> = VIOLA.iter().map(|n| format!("lib/firmware/amdgpu/viola_{n}.bin")).collect();
    let viola: Option<Vec<_>> = viola.into_iter().map(|n| read(dir, &n, 1 << 20).map(|b| (n, 0o100644, b))).collect();
    files.extend(viola.unwrap_or_default());
    files.push(("psboot/connection.json".into(), 0o100600, connection(dir)));
    let refs: Vec<_> = files.iter().map(|(n, m, b)| (n.as_str(), *m, b.as_slice())).collect();
    let out = cpio(&refs);
    files.iter_mut().for_each(|f| f.2.fill(0));
    out
}
