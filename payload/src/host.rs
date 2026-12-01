//! ps5os.rs off the PS5, for the tests.
pub fn toast(msg: &str) {
    eprintln!("toast: {msg}");
}
pub fn power_tick() {}
pub fn open_browser() {}
pub fn wifi() -> Option<(String, String)> {
    None
}
