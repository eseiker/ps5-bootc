//! The settings, /data/ps5-bootc.conf: what the page saves and the installer gets.
use crate::{log, sys};
use ps5_bootc_common::backend::Backend;
use ps5_bootc_common::filesystem::Filesystem;
use ps5_bootc_common::root::M2_ROOT;
use ps5_bootc_common::{cmdline, conf};
use std::path::PathBuf;

pub const DATA_DIR: &str = "/data/ps5-linux/";

/// The M.2 SSD's root: label= in the settings, else ps5root-m2.
fn root() -> String {
    format!("LABEL={}", conf::get(&conf(), "label").unwrap_or(M2_ROOT))
}

/// The settings: /data/ps5-bootc.conf.
pub fn conf_path() -> PathBuf {
    sys("/data/ps5-bootc.conf")
}

/// What the loader can take: under /data/, at most 173 bytes (its buffer), plain characters.
pub fn valid_data_dir(d: &str) -> bool {
    d.starts_with("/data/")
        && d.len() < 173
        && !d.split('/').any(|c| c == ".." || c == ".")
        && d.bytes().all(|c| c.is_ascii_alphanumeric() || b"-_./".contains(&c))
}

/// data_dir= in the settings, with a slash at the end.
pub fn data_dir_str() -> String {
    let conf = conf();
    let d = conf::get(&conf, "data_dir").filter(|d| valid_data_dir(d)).unwrap_or(DATA_DIR);
    format!("{}/", d.trim_end_matches('/'))
}

pub fn data_dir() -> PathBuf {
    sys(&data_dir_str())
}

/// One line, with the M.2 SSD's root unless it names one.
pub fn with_root(text: &str) -> String {
    match cmdline::get(text, cmdline::ROOT) {
        Some(_) => format!("{}\n", cmdline::one_line(text)),
        None => format!("{}\n", cmdline::set(text, cmdline::ROOT, &root())),
    }
}

/// One line, booting the root label= has the installer make.
pub fn with_label(text: &str) -> String {
    match conf::get(&conf(), "label") {
        Some(_) => format!("{}\n", cmdline::set(text, cmdline::ROOT, &root())),
        None => with_root(text),
    }
}

/// The settings' key=value lines.
pub fn conf() -> String {
    let text = std::fs::read_to_string(conf_path()).unwrap_or_default();
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#') && l.contains('='))
        .map(|l| format!("{l}\n"))
        .collect()
}

pub fn install_conf() -> Result<(String, String), String> {
    let conf = conf();
    let image = conf::get(&conf, "image").map(str::to_string);
    image.map(|i| (conf, i)).ok_or_else(|| "no image picked for the M.2 SSD (image= in /data/ps5-bootc.conf)".into())
}

/// Settings that stay in /data/ps5-bootc.conf: Linux gets the Wi-Fi in memory ([`typed_wifi`]).
const NOT_FOR_INSTALLER: [&str; 3] = ["time", "wifi_ssid", "wifi_psk"];

/// The installer's settings from the payload's, without the Wi-Fi, and the time.
pub fn installer(conf: &str) -> String {
    let keep = |l: &&str| l.split_once('=').is_none_or(|(k, _)| !NOT_FOR_INSTALLER.contains(&k.trim()));
    let mut conf: Vec<String> = conf.lines().filter(keep).map(str::to_string).collect();
    // Linux on the PS5 has no clock before the network, and TLS needs one.
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    conf.push(format!("time={now}"));
    conf.iter().map(|l| format!("{l}\n")).collect()
}

/// The Wi-Fi typed on the page: (name, passphrase).
pub fn typed_wifi() -> Option<(String, Option<String>)> {
    let conf = conf();
    let ssid = conf::get(&conf, "wifi_ssid")?.to_string();
    Some((ssid, conf::get(&conf, "wifi_psk").map(str::to_string)))
}

/// The Wi-Fi Linux tries first: the one typed on the page, else the one PS5 OS uses.
pub fn first_wifi() -> Option<String> {
    typed_wifi().map(|(ssid, _)| ssid).or_else(crate::wifi)
}

/// The installer's settings from the page; a key it leaves out stays as it is.
pub fn save(args: &serde_json::Value) -> Result<(), String> {
    let path = conf_path();
    let mut lines: Vec<String> =
        std::fs::read_to_string(&path).unwrap_or_default().lines().map(str::to_string).collect();
    for key in ["image", "boot", "dryrun", "wifi_ssid", "wifi_psk", "filesystem", "backend", "label", "data_dir"] {
        let v = match &args[key] {
            serde_json::Value::String(s) if key.starts_with("wifi") => s.clone(),
            serde_json::Value::String(s) if key == "image" => crate::images::normalize(s),
            serde_json::Value::String(s) => s.trim().to_string(),
            serde_json::Value::Bool(b) => if *b { "1" } else { "" }.to_string(),
            _ => continue,
        };
        if v.contains(['\n', '\r']) {
            return Err(format!("{key} has a line break"));
        }
        if key == "filesystem" && !v.is_empty() {
            Filesystem::named(&v)?;
        }
        if key == "backend" && !v.is_empty() {
            v.parse::<Backend>()?;
        }
        if key == "label" && (v.len() > 12 || !v.bytes().all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))) {
            return Err(format!("label {v}: up to 12 letters, digits, -, _ or ."));
        }
        if key == "data_dir" && !v.is_empty() && !valid_data_dir(&v) {
            return Err(format!("folder {v}: under /data/, letters, digits, -, _, . or /"));
        }
        lines.retain(|l| l.split_once('=').is_none_or(|(k, _)| k.trim() != key));
        if !v.is_empty() {
            lines.push(format!("{key}={v}"));
        }
    }
    let text: String = lines.iter().map(|l| format!("{l}\n")).collect();
    ps5_bootc_common::replace(&path, text.as_bytes()).map_err(|e| format!("{}: {e}", path.display()))?;
    log(&format!("saved {}", path.display()));
    Ok(())
}
