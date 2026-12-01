//! The root file system: ext4 from the disk image, the others through bootc.
use crate::{Dev, Res, bootc, confirm, env, log, out, run, with_mounted};
use ps5_bootc_common::replace;
use ps5_bootc_common::root::USB_ROOT;
use ps5_bootc_registry::{Image, find, partition, runtime, write_partition};
use std::fs;
use std::io::Read;
use std::os::unix::fs::FileExt;
use std::path::Path;

/// The root to make: its file system and label, and the runtime bootc runs in.
pub struct Root {
    pub fs: &'static str,
    pub label: String,
    pub runtime: String,
}

impl Root {
    pub fn new(fs: &str, label: &str, runtime: Option<String>) -> Res<Root> {
        let fs = bootc::filesystem(fs)?;
        bootc::check_label(fs, label)?;
        Ok(Root { fs, label: label.into(), runtime: runtime.unwrap_or_else(runtime_ref) })
    }
}

fn runtime_ref() -> String {
    env("PS5_BOOTC_INSTALL_RUNTIME").unwrap_or_else(runtime)
}

/// image's root on part as root says: ext4 from the disk image, the others
/// through bootc. then runs with it mounted.
pub fn write_root(image: &str, part: &str, p: Dev, root: &Root, yes: bool, then: impl FnOnce(&Path) -> Res) -> Res {
    let (fs, label) = (root.fs, root.label.as_str());
    if fs != "ext4" {
        log(&format!("installs {image} as {fs} to {part} ({} MiB)", p.size >> 20));
        confirm(yes, &format!("This erases {part}."))?;
        drop(p);
        return bootc::install(image, part, root, then);
    }
    let blob = find(image)?;
    log(&format!("installs {image} ({} MiB download) to {part} ({} MiB)", blob.size >> 20, p.size >> 20));
    confirm(yes, &format!("This erases {part}."))?;
    let mut img = Image::new(&blob);
    let mut first = vec![0; 1 << 20];
    img.read_exact(&mut first).map_err(|e| format!("download: {e}"))?;
    let (start, size) = partition(&first, USB_ROOT)?;
    if size > p.size {
        return Err(format!("the image's root ({} MiB) does not fit into {part}", size >> 20));
    }
    // No file system until the download is in and checked.
    p.f.write_all_at(&vec![0; size.min(1 << 20) as usize], 0).map_err(|e| format!("{part}: {e}"))?;
    let head = write_partition(&mut img, start, size, &p.f, part)?;
    p.f.write_all_at(&head, 0).and_then(|_| p.f.sync_all()).map_err(|e| format!("{part}: {e}"))?;
    drop(p);

    log(&format!("root written; new UUID, label {label}, grow to the partition"));
    run("e2fsck", &["-f", "-y", part], 1)?;
    // The USB drive's root is a copy of the same image: same UUID, same label.
    run("tune2fs", &["-U", "random", "-L", label, part], 0)?;
    run("resize2fs", &[part], 0)?;
    // ostree copies the current entry's arguments into new deployments, so the label stays.
    with_mounted(part, |m| fix_entries(&m.join("boot/loader/entries"), label).and_then(|_| then(m)))?;
    unsafe { libc::sync() };
    Ok(())
}

fn fix_entries(dir: &Path, label: &str) -> Res {
    let err = |e: std::io::Error| format!("{}: {e}", dir.display());
    let mut n = 0;
    for e in fs::read_dir(dir).map_err(err)? {
        let p = e.map_err(err)?.path();
        if p.extension().is_none_or(|x| x != "conf") {
            continue;
        }
        let text = fs::read_to_string(&p).map_err(err)?;
        let fixed: String = text
            .lines()
            .map(|l| match l.strip_prefix("options ") {
                Some(o) => {
                    let args: Vec<String> = o
                        .split_whitespace()
                        .map(|a| if a.starts_with("root=") { format!("root=LABEL={label}") } else { a.to_string() })
                        .collect();
                    let l = format!("options {}", args.join(" "));
                    out(&l);
                    l + "\n"
                }
                None => format!("{l}\n"),
            })
            .collect();
        replace(&p, fixed.as_bytes()).map_err(err)?;
        n += 1;
    }
    if n == 0 {
        return Err(format!("no boot entries in {}", dir.display()));
    }
    Ok(())
}
