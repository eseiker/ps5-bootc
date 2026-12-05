//! ps5os.rs off the PS5, for the tests.
pub fn toast(msg: &str) {
    eprintln!("toast: {msg}");
}
pub fn power_tick() {}
pub fn open_browser() {}
pub fn wifi() -> Option<String> {
    None
}
pub fn networks() -> Vec<(String, Option<String>)> {
    vec![("home \"5G\"".into(), Some("pass\\word".into())), ("open".into(), None)]
}
pub fn dump(_dir: &std::path::Path) {}
pub fn unmount_m2() {}
pub fn m2_report() {}
pub fn power_report() {}
pub fn remount_internal_ro() {}
