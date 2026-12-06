//! What boot files and loaders from before need. Each says when it can go.
use crate::log;
use ps5_bootc_common::cmdline;

/// `key=value` for this start also as `ps5boot.<key>`, the only spelling a stage-1 from before psboot reads.
/// Goes when no ps5-boot from before the psboot.<key> rename is in use.
pub fn stage1_args(key: &str, value: &str) -> [String; 2] {
    [cmdline::old(key, value), format!("{key}={value}")]
}

/// A loader built before the payload's marker for `what`: an error when this start needs it.
/// Goes when the payload stops downloading the loader (the built-in one has every marker).
pub fn missing_marker(what: &str, needed: bool) -> Result<(), String> {
    let msg = format!("this ps5-linux-loader cannot take {what}");
    if needed {
        return Err(msg);
    }
    log(&format!("{msg}; starting it without"));
    Ok(())
}
