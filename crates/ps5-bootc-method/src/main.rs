//! ps5-bootc's install method, in its runtime (runtime/) at /usr/libexec/ps5-install/method:
//! ps5-install runs it chrooted there for roots the disk image does not make, and `ps5-install method convert`.
mod bootc;
mod convert;

use bootc::Install;
use ps5_install::Res;
use ps5_platform::filesystem::Filesystem;
use std::process::exit;

const USAGE: &str = "\
ps5-bootc's install method, which ps5-install runs in its runtime.

Usage (ps5-install method ...):
  convert --target m2|usb [--filesystem FS] [--backend BACKEND] [IMAGE]
                        convert a root in place, on the M.2 SSD from the USB drive's Linux, on the USB drive
                        from the SSD's, where it can: ext4 to btrfs, btrfs back to the ext4 it was (from
                        ext2_saved, losing what was written since); a backend for another (IMAGE, default the
                        one it follows, installed beside the old install, keeping /var and the changes to /etc)
  convert --target m2|usb --rollback   go back to the old install (the file system stays)
  convert --target m2|usb --finish     delete the old install and ext4's copy
  -y, --yes             do not ask

Run by ps5-install:
  install --image IMAGE --part PART [--esp ESP] --filesystem FS --backend BACKEND --label LABEL [-- BOOTC ARGS]";

/// sysexits.h's EX_USAGE.
const EXIT_USAGE: i32 = 64;

fn usage_error(msg: &str) -> ! {
    eprintln!("ps5-bootc: {msg}\n\n{USAGE}");
    exit(EXIT_USAGE)
}

/// `--name value` and `--name=value` options, switches, the words, and what follows `--`.
#[derive(Default)]
struct Args {
    opts: Vec<(String, String)>,
    switches: Vec<String>,
    words: Vec<String>,
    rest: Vec<String>,
}

const SWITCHES: [&str; 5] = ["-y", "--yes", "--rollback", "--finish", "-h"];
/// All that psboot-ps5's ps5-install passes to install.
const INSTALL_OPTS: [&str; 6] = ["image", "part", "esp", "filesystem", "backend", "label"];
const CONVERT_OPTS: [&str; 3] = ["target", "filesystem", "backend"];

impl Args {
    fn parse(argv: impl IntoIterator<Item = String>) -> Res<Args> {
        let mut a = Args::default();
        let mut argv = argv.into_iter();
        while let Some(arg) = argv.next() {
            if arg == "--" {
                a.rest.extend(argv);
                break;
            }
            if SWITCHES.contains(&arg.as_str()) || arg == "--help" {
                a.switches.push(arg);
            } else if let Some(o) = arg.strip_prefix("--") {
                let (name, value) = match o.split_once('=') {
                    Some((n, v)) => (n.to_string(), v.to_string()),
                    None => (o.to_string(), argv.next().ok_or_else(|| format!("--{o} needs a value"))?),
                };
                a.opts.push((name, value));
            } else if arg.starts_with('-') && arg.len() > 1 {
                return Err(format!("unknown option {arg}"));
            } else {
                a.words.push(arg);
            }
        }
        Ok(a)
    }

    fn opt(&self, name: &str) -> Option<&str> {
        self.opts.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str())
    }

    fn need(&self, name: &str) -> Res<&str> {
        self.opt(name).ok_or_else(|| format!("no --{name}"))
    }

    fn has(&self, s: &str) -> bool {
        self.switches.iter().any(|w| w == s)
    }

    /// The first option that is not one of allowed.
    fn unknown(&self, allowed: &[&str]) -> Option<&str> {
        self.opts.iter().map(|(n, _)| n.as_str()).find(|n| !allowed.contains(n))
    }
}

fn main() {
    // bootctl checks the ESP's partition type with libblkid, which cannot read the M.2 SSD's table. An SELinux
    // host where bootc still cannot enter install_t: permissive while it installs.
    unsafe {
        std::env::set_var("SYSTEMD_RELAX_ESP_CHECKS", "1");
        std::env::set_var("BOOTC_SETENFORCE0_FALLBACK", "1");
    }
    let a = Args::parse(std::env::args().skip(1)).unwrap_or_else(|e| usage_error(&e));
    if a.has("-h") || a.has("--help") {
        println!("{USAGE}");
        exit(0);
    }
    let yes = a.has("-y") || a.has("--yes");
    let only = |allowed: &[&str]| {
        if let Some(o) = a.unknown(allowed) {
            usage_error(&format!("unknown option --{o}"))
        }
    };
    let r = match a.words.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["install"] => {
            only(&INSTALL_OPTS);
            install(&a)
        }
        ["convert", ref image @ ..] if image.len() < 2 => {
            only(&CONVERT_OPTS);
            convert(&a, image.first().copied(), yes)
        }
        [] => usage_error("no command"),
        _ => usage_error(&format!("unknown command: {}", a.words.join(" "))),
    };
    if let Err(e) = r {
        ps5_install::log(&e);
        exit(1);
    }
}

fn convert(a: &Args, image: Option<&str>, yes: bool) -> Res {
    let target = a.need("target")?.parse()?;
    if a.has("--rollback") {
        return convert::rollback(target, yes);
    }
    if a.has("--finish") {
        return convert::finish(target, yes);
    }
    let fs = a.opt("filesystem").map(Filesystem::named).transpose()?;
    let backend = a.opt("backend").map(str::parse).transpose()?;
    convert::start(&convert::Want { target, fs, backend, image: image.map(String::from) }, yes)
}

fn install(a: &Args) -> Res {
    bootc::install(&Install {
        image: a.need("image")?,
        part: a.need("part")?,
        esp: a.opt("esp"),
        fs: Filesystem::named(a.need("filesystem")?)?,
        backend: a.need("backend")?.parse()?,
        label: a.need("label")?,
        args: &a.rest,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn args() {
        let p = |v: &[&str]| Args::parse(v.iter().map(|s| s.to_string()));
        let a = p(&["install", "--image=i", "--part", "/dev/x", "--", "--karg", "a"]).unwrap();
        assert_eq!((a.opt("image"), a.opt("part")), (Some("i"), Some("/dev/x")));
        assert_eq!((a.words, a.rest), (vec!["install".to_string()], vec!["--karg".to_string(), "a".into()]));
        let a = p(&["convert", "-y", "--target", "m2", "--finish"]).unwrap();
        assert!(a.has("-y") && a.has("--finish") && a.opt("target") == Some("m2") && a.words == ["convert"]);
        assert_eq!(p(&["install", "--part"]).err().as_deref(), Some("--part needs a value"));
        assert_eq!(p(&["-x"]).err().as_deref(), Some("unknown option -x"));
        let a = p(&["convert", "--target", "m2", "--filesytem", "btrfs"]).unwrap();
        assert_eq!(a.unknown(&CONVERT_OPTS), Some("filesytem"));
        let install = ["install", "--image=i", "--part", "p", "--esp", "e", "--filesystem", "f", "--backend", "b"];
        let a = p(&[&install[..], &["--label", "l", "--", "--karg", "a"]].concat()).unwrap();
        assert_eq!(a.unknown(&INSTALL_OPTS), None);
        assert_eq!(a.unknown(&CONVERT_OPTS), Some("image"));
    }
}
