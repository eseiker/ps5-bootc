//! The payload on a Linux host against the stand-in registry, with PS5_BOOTC_FS as the PS5's file system.
//! GHCR_BOOT=<ps5-boot tag> also gets real boot files from ghcr.io.

use serde_json::Value;
use standin::*;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::process::{Child, Command};
use std::time::{Duration, SystemTime};

struct Payload(Child);

impl Drop for Payload {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn serve(w: &Work, registry: Option<&str>, env: &[(&str, &str)]) -> Payload {
    let log = File::create(w.p("log")).unwrap();
    let mut c = Command::new(env!("CARGO_BIN_EXE_ps5-bootc"));
    c.env("PS5_BOOTC_FS", w.p("fs")).envs(env.iter().copied()).stdout(log.try_clone().unwrap()).stderr(log);
    match registry {
        Some(r) => c.env("PS5_BOOTC_REGISTRY", r).env("PS5_BOOTC_SITE", r),
        None => c.env_remove("PS5_BOOTC_REGISTRY"),
    };
    let p = Payload(c.spawn().unwrap());
    assert!(until(10, || get("status").is_ok()), "the payload did not come up");
    p
}

const API: &str = "http://localhost:8085/api/";

/// ghcr.io/<owner>/ps5-<name>, the owner from PS5_BOOTC_REPO or the repository in Cargo.toml, as the payload has it.
fn ghcr(name: &str) -> String {
    let repo =
        option_env!("PS5_BOOTC_REPO").unwrap_or(env!("CARGO_PKG_REPOSITORY").trim_start_matches("https://github.com/"));
    format!("ghcr.io/{}/ps5-{name}", repo.split('/').next().unwrap().to_lowercase())
}

fn get(path: &str) -> Result<String, ureq::Error> {
    ureq::get(format!("{API}{path}")).call()?.body_mut().read_to_string()
}

fn post(path: &str, body: &str) -> String {
    ureq::post(format!("{API}{path}"))
        .header("Content-Type", "application/json")
        .send(body)
        .and_then(|mut r| r.body_mut().read_to_string())
        .unwrap_or_else(|e| panic!("POST {path}: {e}"))
}

fn json(path: &str) -> Value {
    serde_json::from_str(&get(path).unwrap()).unwrap()
}

fn text(s: &str) -> String {
    serde_json::json!({ "text": s }).to_string()
}

/// The status code of a request written by hand.
fn code(method: &str, path: &str, headers: &str) -> u16 {
    let mut s = TcpStream::connect("127.0.0.1:8085").unwrap();
    let body = if method == "POST" { "{}" } else { "" };
    write!(
        s,
        "{method} /api/{path} HTTP/1.1\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    let mut r = String::new();
    s.read_to_string(&mut r).unwrap();
    r[9..12].parse().unwrap()
}

fn log(w: &Work) -> String {
    fs::read_to_string(w.p("log")).unwrap()
}

fn ends(w: &Work, job: &str) -> Vec<String> {
    let (done, failed) = (format!("{job}: done"), format!("{job}: FAILED"));
    log(w).lines().filter(|l| l.starts_with(&done) || l.starts_with(&failed)).map(String::from).collect()
}

/// Runs a job; whether it succeeded.
fn job(w: &Work, name: &str, body: &str) -> bool {
    let n = ends(w, name).len();
    post(name, body);
    assert!(until(60, || ends(w, name).len() > n), "{name} did not end");
    ends(w, name).last().unwrap().starts_with(&format!("{name}: done"))
}

fn read(p: &Path) -> Vec<u8> {
    fs::read(p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}

fn cpio_file(w: &Work, archive: &[u8], name: &str) -> String {
    String::from_utf8(pipe(&w.0, "cpio", &["-i", "--quiet", "--to-stdout", name], archive)).unwrap()
}

fn origin(dir: &Path, name: &str, reference: &str, time: Option<u64>) {
    let p = dir.join(name);
    fs::write(&p, format!("[origin]\ncontainer-image-reference={reference}\n")).unwrap();
    if let Some(t) = time {
        File::options()
            .write(true)
            .open(&p)
            .unwrap()
            .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(t))
            .unwrap();
    }
}

#[test]
fn payload() {
    let w = Work::new("ps5-bootc-test");
    let p = |rel: &str| w.p(rel);
    let holds = |b: &[u8], s: &[u8]| b.windows(s.len()).any(|w| w == s);
    let mkfs = |tree: Option<&str>, out: &str, size: &str| {
        let mut a = vec!["-q", "-F", "-t", "ext4", "-L", "ps5root"];
        a.extend(tree.map(|t| ["-d", t]).into_iter().flatten());
        a.extend([out, size]);
        cmd(&w.0, "mke2fs", &a);
    };

    // The disk image: p2 "ps5boot" FAT32 1..100 MiB, p1 "ps5root" 100..200 MiB.
    fs::create_dir(p("in")).unwrap();
    let mut bz = b"xx".repeat(256);
    bz.resize(0x202, 0);
    bz.extend(b"HdrS");
    bz.extend(random(9 * MIB));
    fs::write(p("in/bzImage"), &bz).unwrap();
    fs::write(p("in/initrd.img"), random(3 * MIB)).unwrap();
    fs::write(p("in/install.img"), pipe(&w.0, "zstd", &["-q", "-c"], &random(7 * MIB))).unwrap();
    fs::write(p("in/cmdline.txt"), "root=LABEL=ps5root rw console=tty0\n").unwrap();
    fs::write(p("in/vram.txt"), "0x20\n").unwrap();
    fs::write(p("in/notes-with-a-long-name.bin"), random(5 * MIB)).unwrap();
    sized(&p("disk.img"), 201 << 20);
    pipe(&w.0, "sfdisk", &["--quiet", "disk.img"], b"label: gpt\nstart=204800, size=204800, type=linux, name=ps5root\nstart=2048, size=202752, type=uefi, name=ps5boot\n");
    cmd(&w.0, "mkfs.vfat", &["-F", "32", "-n", "boot", "-C", "fat.img", "101376"]);
    let files = ["notes-with-a-long-name.bin", "bzImage", "initrd.img", "install.img", "cmdline.txt", "vram.txt"]
        .map(|f| format!("in/{f}"));
    let mut a = vec!["-i", "fat.img"];
    a.extend(files.iter().map(String::as_str));
    a.push("::/");
    cmd(&w.0, "mcopy", &a);
    write_at(&p("disk.img"), 1 << 20, &read(&p("fat.img")));
    // The image's root: another image, and incompressible bulk.
    let o = p("tree2/ostree/deploy/default/deploy");
    fs::create_dir_all(&o).unwrap();
    origin(&o, "cccc.0.origin", "ostree-unverified-registry:ghcr.io/someone/ps5-aurora:latest", None);
    fs::write(p("tree2/bulk"), random(60 * MIB)).unwrap();
    mkfs(Some("tree2"), "root.bin", "100M");
    let root_bin = read(&p("root.bin"));
    write_at(&p("disk.img"), 100 << 20, &root_bin);
    // Two zstd frames.
    let disk = read(&p("disk.img"));
    let mut blob = pipe(&w.0, "zstd", &["-q", "-T0", "-c"], &disk[..150 * MIB]);
    blob.extend(pipe(&w.0, "zstd", &["-q", "-T0", "-c"], &disk[150 * MIB..]));

    // The USB drive's root after a `bootc switch`, its deploy directory over several blocks.
    let d = p("tree/ostree/deploy/default/deploy");
    for i in 1..=300 {
        fs::create_dir_all(d.join(format!("{i:064}.0"))).unwrap();
    }
    origin(&d, "aaaa.0.origin", "ostree-unverified-registry:ghcr.io/someone/ps5-aurora:latest", Some(1_767_225_600));
    origin(&d, "bbbb.0.origin", "ostree-image-signed:docker://ghcr.io/someone/ps5-bazzite:latest", Some(1_769_904_000));
    mkfs(Some("tree"), "root.orig", "128M");
    let orig = read(&p("root.orig"));
    fs::create_dir_all(p("fs/dev")).unwrap();
    fs::create_dir_all(p("fs/mnt/usb0")).unwrap();
    let dev = p("fs/dev/da0p1");
    let usb = |img: &[u8]| fs::write(&dev, img).unwrap();
    usb(&orig);
    fs::copy(p("in/bzImage"), p("fs/mnt/usb0/bzImage")).unwrap();

    // ps5-boot, one layer per file.
    fs::create_dir(p("boot")).unwrap();
    for f in ["bzImage", "initrd.img", "install.img", "cmdline.txt", "vram.txt"] {
        fs::copy(p(&format!("in/{f}")), p(&format!("boot/{f}"))).unwrap();
    }
    let reg = Registry::start(blob, Some(p("boot")));
    reg.with(|s| s.images = r#"{"images":[{"name":"bazzite"}],"per_release":[{"name":"fedora-kinoite"}]}"#.into());
    let manifest =
        |tag: &str| reg.with(|s| s.manifests.iter().any(|m| m.ends_with(&format!("/ps5-boot/manifests/{tag}"))));

    eprintln!("=== from another address, a POST needs the token in the notification ===");
    let payload = serve(&w, Some(&reg.url), &[("PS5_BOOTC_TOKEN_ALL", "1")]);
    assert!(until(5, || log(&w).contains("toast: http://")));
    let toast = log(&w).lines().find_map(|l| l.strip_prefix("toast: http://").map(str::to_string)).unwrap();
    let token = toast.split_once("/?token=").unwrap().1.to_string();
    assert!(token.len() == 8 && token.bytes().all(|c| c.is_ascii_alphanumeric()), "{toast}");
    let host = "Host: localhost:8085\r\nContent-Type: application/json\r\n";
    assert_eq!(code("GET", "status", host), 200);
    assert!(!get("status").unwrap().contains(&token));
    assert_eq!(code("POST", "cancel", host), 401);
    assert_eq!(code("POST", "cancel", &format!("{host}Authorization: Bearer nope\r\n")), 401);
    assert_eq!(code("POST", "cancel", &format!("{host}Authorization: Bearer {token}\r\n")), 200);
    drop(payload);
    let payload = serve(&w, Some(&reg.url), &[]);
    let same_head = || read(&dev)[..MIB] == orig[..MIB];

    eprintln!("=== the image the USB drive follows ===");
    assert_eq!(json("status")["usb"]["image"], "ghcr.io/someone/ps5-bazzite:latest");

    eprintln!("=== only the UI's own requests ===");
    let host = "Host: localhost:8085\r\n";
    let json_ct = "Content-Type: application/json\r\n";
    assert_eq!(code("GET", "status", host), 200);
    assert_eq!(code("GET", "status", "Host: ps5.example.com:8085\r\n"), 403);
    assert_eq!(code("POST", "cancel", host), 403);
    assert_eq!(code("POST", "cancel", &format!("{host}Content-Type: text/plain\r\n")), 403);
    assert_eq!(code("POST", "cancel", &format!("{host}{json_ct}Origin: http://example.com\r\n")), 403);
    assert_eq!(code("POST", "cancel", &format!("{host}{json_ct}Origin: http://localhost:8085\r\n")), 200);

    eprintln!("=== requests that make no sense ===");
    let status = |r: Result<ureq::http::Response<ureq::Body>, ureq::Error>| match r {
        Ok(r) => r.status().as_u16(),
        Err(ureq::Error::StatusCode(c)) => c,
        Err(e) => panic!("{e}"),
    };
    let send = |path: &str, body: &[u8]| {
        status(ureq::post(format!("{API}{path}")).header("Content-Type", "application/json").send(body))
    };
    assert_eq!(send("settings", b"{\"image\":"), 400);
    assert_eq!(send("settings", &vec![b' '; 100 << 10]), 413);
    assert_eq!(send("settings", br#"{"imgae":"x"}"#), 400, "a key the page does not send");
    assert_eq!(send("reinstall", br#"{"image":1}"#), 400);
    assert_eq!(status(ureq::get(format!("{API}file?name=ps5-bootc.conf")).call()), 404);
    assert_eq!(send("file?name=ps5-bootc.conf", text("x").as_bytes()), 404);
    let page = ureq::get("http://localhost:8085/").call().unwrap();
    assert_eq!(page.headers()["x-frame-options"], "DENY");
    assert_eq!(page.headers()["content-security-policy"], "frame-ancestors 'none'");

    eprintln!("=== reinstall ===");
    assert!(job(&w, "reinstall", "{}"));
    let now = read(&dev);
    assert!(now[..100 * MIB] == root_bin[..] && now[100 * MIB..] == orig[100 * MIB..]);
    let last = fs::read_to_string(p("fs/mnt/usb0/ps5-reinstall.last")).unwrap();
    assert!(last.lines().any(|l| l == "ghcr.io/someone/ps5-bazzite:latest"));
    let l = log(&w);
    let words: Vec<&str> = l.split_whitespace().collect();
    assert!(
        words.windows(2).any(|v| v[1].starts_with("resumes") && v[0].parse::<u32>().is_ok_and(|n| n > 0)),
        "no resume"
    );
    assert_eq!(json("status")["usb"]["image"], "ghcr.io/someone/ps5-aurora:latest");

    eprintln!("=== a wrong digest writes everything but the first MiB ===");
    usb(&orig);
    let digest = reg.with(|s| std::mem::replace(&mut s.digest, format!("sha256:{}", "0".repeat(64))));
    assert!(!job(&w, "reinstall", r#"{"image":"x/y:t"}"#));
    assert!(log(&w).contains("looking up ghcr.io/x/y:t"));
    assert!(log(&w).contains("FAILED: digest"));
    assert!(same_head());
    reg.with(|s| s.digest = digest);

    eprintln!("=== cancelled ===");
    usb(&orig);
    reg.with(|s| s.slow = true);
    let n = ends(&w, "reinstall").len();
    post("reinstall", "{}");
    assert!(until(30, || json("log")["progress"]["done"].as_u64().is_some_and(|d| d > 10_000_000)));
    post("cancel", "");
    assert!(until(30, || ends(&w, "reinstall").len() > n));
    assert!(ends(&w, "reinstall").last().unwrap().contains("cancelled"));
    assert!(same_head());
    reg.with(|s| s.slow = false);

    eprintln!("=== an image that does not fit writes nothing ===");
    mkfs(None, "small.img", "64M");
    let small = read(&p("small.img"));
    usb(&small);
    assert!(!job(&w, "reinstall", "{}"));
    assert!(log(&w).contains("does not fit"));
    assert!(read(&dev) == small);

    eprintln!("=== btrfs: the installer in stage-1 makes it at the next start ===");
    let mut btrfs = vec![0; 128 * MIB];
    btrfs[0x10040..0x10048].copy_from_slice(b"_BHRfS_M");
    btrfs[0x1012b..0x10132].copy_from_slice(b"ps5root");
    usb(&btrfs);
    assert_eq!(json("status")["usb"]["fs"], "btrfs");
    assert!(job(&w, "reinstall", r#"{"image":"ghcr.io/someone/ps5-bazzite:latest","filesystem":"btrfs"}"#));
    let now = read(&dev);
    assert!(now.starts_with(b"ps5-bootc: ") && now[64..MIB].iter().all(|&b| b == 0) && now[MIB..] == btrfs[MIB..]);
    assert_eq!(json("status")["usb"]["fs"], "pending");
    assert!(read(&p("fs/mnt/usb0/bzImage")) == read(&p("in/bzImage")));
    let initrd = read(&p("fs/mnt/usb0/initrd.img"));
    let conf = String::from_utf8_lossy(&initrd[..512]);
    assert!(
        conf.contains("image=ghcr.io/someone/ps5-bazzite:latest\nfilesystem=btrfs\nbackend=ostree\ntarget=usb\n"),
        "{conf}"
    );
    assert!(initrd.ends_with(&read(&p("in/install.img"))));
    assert!(!job(&w, "reinstall", r#"{"filesystem":"zfs"}"#));
    assert!(!job(&w, "reinstall", r#"{"backend":"zfs"}"#));
    fs::remove_file(p("fs/mnt/usb0/initrd.img")).unwrap();

    eprintln!("=== composefs: ext4 too goes through the installer ===");
    usb(&btrfs);
    assert!(job(&w, "reinstall", r#"{"image":"ghcr.io/someone/ps5-bazzite:latest","backend":"composefs"}"#));
    assert_eq!(json("status")["usb"]["fs"], "pending");
    let initrd = read(&p("fs/mnt/usb0/initrd.img"));
    let conf = String::from_utf8_lossy(&initrd[..512]);
    assert!(conf.contains("filesystem=ext4\nbackend=composefs\ntarget=usb\n"), "{conf}");
    fs::remove_file(p("fs/mnt/usb0/initrd.img")).unwrap();

    eprintln!("=== no label: the disk image's partition named ps5root ===");
    usb(&vec![0; 64 * MIB]);
    assert!(json("status")["usb"].is_null());
    fs::File::create(p("fs/dev/da0")).unwrap().set_len(8 << 20).unwrap();
    pipe(&w.0, "sfdisk", &["--quiet", "fs/dev/da0"], b"label: gpt\nstart=2048, size=4096, name=ps5root\n");
    assert_eq!(json("status")["usb"]["fs"], "none");
    fs::remove_file(p("fs/dev/da0")).unwrap();
    usb(&orig);

    eprintln!("=== the USB drive's root ===");
    fs::write(p("fs/mnt/usb0/cmdline.txt"), "root=x\n").unwrap();
    assert!(json("status")["usb_root"].is_null());
    post("file?name=usb/cmdline.txt", &text("psboot.root=LABEL=other quiet"));
    assert_eq!(json("status")["usb_root"], "LABEL=other");
    // As it was spelled before psboot.root=.
    post("file?name=usb/cmdline.txt", &text("ps5boot.root=LABEL=old quiet"));
    assert_eq!(json("status")["usb_root"], "LABEL=old");
    let data_cmdline = || fs::read_to_string(p("fs/data/ps5-linux/cmdline.txt")).unwrap();

    eprintln!("=== boot files and the installer from ps5-boot ===");
    fs::remove_dir_all(p("fs/mnt/usb0")).unwrap();
    let install = r#"{"install":true,"erase_ok":true}"#;
    assert_eq!(send("data-boot", br#"{"install":true}"#), 400, "the page did not ask before the M.2 SSD is erased");
    assert!(!job(&w, "data-boot", install));
    eprintln!("=== /data/ps5-bootc.conf: what the page does not set stays ===");
    fs::create_dir_all(p("fs/data")).unwrap();
    fs::write(p("fs/data/ps5-bootc.conf"), "# mine\nimage=ghcr.io/x/old\nmine=1\n").unwrap();
    assert_eq!(json("status")["install"]["image"], "ghcr.io/x/old");
    post("settings", r#"{"image":"ps5-aurora","wifi_ssid":"net","wifi_psk":"secret"}"#);
    assert_eq!(json("status")["install"]["image"], ghcr("aurora"));
    post("settings", r#"{"image":" ghcr.io/x/y:t "}"#);
    let st = json("status");
    assert_eq!(st["install"]["image"], "ghcr.io/x/y:t");
    assert_eq!(st["install"]["wifi_ssid"], "net");
    assert_eq!(st["install"]["wifi_psk"], true);
    assert!(job(&w, "data-boot", install));
    assert_eq!(json("status")["installer"], true);
    assert!(read(&p("in/bzImage")) == read(&p("fs/data/ps5-linux/bzImage")));
    assert!(read(&p("in/vram.txt")) == read(&p("fs/data/ps5-linux/vram.txt")));
    // initrd.img = stage-1 and the settings, then the installer.
    let settings = |installer: &str| {
        let (initrd, inst) = (read(&p("fs/data/ps5-linux/initrd.img")), read(&p(installer)));
        let (front, back) = initrd.split_at(initrd.len() - inst.len());
        assert!(back == inst, "the installer is not at the end of initrd.img");
        cpio_file(&w, front, "ps5-bootc-install.conf")
    };
    let conf = settings("in/install.img");
    eprintln!("{conf}");
    let has = |conf: &str, line: &str| conf.lines().any(|l| l == line);
    assert!(has(&conf, "image=ghcr.io/x/y:t") && has(&conf, "mine=1"));
    // The Wi-Fi goes to Linux in memory, never into a boot file.
    assert!(!conf.contains("wifi_") && !holds(&read(&p("fs/data/ps5-linux/initrd.img")), b"secret"));
    assert!(!conf.contains("x/old"));
    assert!(!conf.contains("time="), "the time goes to Linux in memory");
    assert_eq!(data_cmdline().trim_end(), "root=LABEL=ps5root rw console=tty0 psboot.root=LABEL=ps5root-m2");
    assert!(manifest("latest"));

    eprintln!("=== kept: cmdline.txt with a root (as it was spelled before psboot.root=), vram.txt ===");
    fs::write(p("fs/data/ps5-linux/cmdline.txt"), "ps5boot.root=LABEL=other mine\n").unwrap();
    fs::write(p("fs/data/ps5-linux/vram.txt"), "0x10\n").unwrap();
    assert!(job(&w, "data-boot", install));
    assert_eq!(data_cmdline().trim_end(), "ps5boot.root=LABEL=other mine");
    assert_eq!(fs::read_to_string(p("fs/data/ps5-linux/vram.txt")).unwrap(), "0x10\n");

    eprintln!("=== Start Linux: the settings as they are now ===");
    post("settings", r#"{"dryrun":true,"boot":"pr-7"}"#);
    assert_eq!(json("status")["install"]["dryrun"], true);
    assert!(!job(&w, "linux", "{}"));
    assert!(log(&w).contains("installer settings from /data/ps5-bootc.conf"));
    assert!(log(&w).contains("nor its sha256"), "no loader to check a download against");
    let conf = settings("boot/install.img");
    assert!(has(&conf, "dryrun=1") && !conf.contains("wifi_"));
    let ino = || std::os::unix::fs::MetadataExt::ino(&fs::metadata(p("fs/data/ps5-linux/initrd.img")).unwrap());
    let before = ino();
    assert!(!job(&w, "linux", "{}"));
    assert_eq!(ino(), before, "the same settings: initrd.img stays as it is");
    let bad =
        ureq::post(format!("{API}settings")).header("Content-Type", "application/json").send(r#"{"wifi_ssid":"a\nb"}"#);
    assert!(matches!(bad, Err(ureq::Error::StatusCode(400))));

    eprintln!("=== a file system and a label of its own ===");
    post("settings", r#"{"filesystem":"btrfs","label":"ps5games"}"#);
    assert_eq!(json("status")["install"]["label"], "ps5games");
    assert!(!job(&w, "linux", "{}"));
    let conf = settings("boot/install.img");
    assert!(has(&conf, "filesystem=btrfs") && has(&conf, "label=ps5games"), "{conf}");
    assert_eq!(data_cmdline().trim_end(), "mine psboot.root=LABEL=ps5games");
    post("settings", r#"{"backend":"composefs"}"#);
    assert_eq!(json("status")["install"]["backend"], "composefs");
    post("settings", r#"{"backend":""}"#);
    assert!(json("status")["install"]["backend"].is_null());
    let bad = [
        r#"{"filesystem":"zfs"}"#,
        r#"{"backend":"zfs"}"#,
        r#"{"label":"a b"}"#,
        r#"{"label":"much-too-long-a-label"}"#,
    ];
    for bad in bad {
        let r = ureq::post(format!("{API}settings")).header("Content-Type", "application/json").send(bad);
        assert!(matches!(r, Err(ureq::Error::StatusCode(400))), "{bad}");
    }
    post("settings", r#"{"filesystem":"","label":""}"#);

    eprintln!("=== another folder for the boot files, and the loader looks there ===");
    for bad in [r#"{"data_dir":"/tmp/x"}"#, r#"{"data_dir":"/data/../x"}"#, r#"{"data_dir":"/data/a b"}"#] {
        let r = ureq::post(format!("{API}settings")).header("Content-Type", "application/json").send(bad);
        assert!(matches!(r, Err(ureq::Error::StatusCode(400))), "{bad}");
    }
    post("settings", r#"{"data_dir":"/data/linux2"}"#);
    assert_eq!(json("status")["data_dir"], "/data/linux2/");
    assert!(job(&w, "data-boot", "{}"));
    assert!(read(&p("boot/bzImage")) == read(&p("fs/data/linux2/bzImage")));
    let mut elf = b"\x7fELF".to_vec();
    elf.extend(random(100));
    elf.extend(b"PS5BOOTC_DATA_DIR=/data/ps5-linux/");
    elf.resize(elf.len() + 192 - 34, 0);
    let old_loader = elf.clone();
    elf.extend(b"PS5BOOTC_CMDLINE=");
    elf.resize(elf.len() + 512 - 17, 0);
    elf.extend(b"PS5BOOTC_CPIO=");
    elf.resize(elf.len() + 64 * 1024, 0);
    elf.extend(b"rest");
    reg.with(|s| s.loader = elf.clone());
    // The loader's sha256 as the build that published it would have it built in.
    let sum = |b: &[u8]| format!("{:x}", <sha2::Sha256 as sha2::Digest>::digest(b));
    drop(payload);
    let payload = serve(&w, Some(&reg.url), &[("PS5_BOOTC_LOADER_SHA256", &sum(&elf))]);
    let loader = std::net::TcpListener::bind("127.0.0.1:9021").unwrap();
    let sent = |body: &str| {
        assert!(job(&w, "linux", body), "{body}");
        let (mut c, _) = loader.accept().unwrap();
        let mut sent = vec![0; elf.len()];
        c.read_exact(&mut sent).unwrap();
        c.write_all(b"Going to rest mode in 5 seconds\r\n").unwrap();
        sent
    };
    // The files for Linux in the loader: the cpio after the marker, its size first.
    let files = |elf: &[u8]| {
        let at = elf.windows(14).position(|w| w == b"PS5BOOTC_CPIO=").unwrap() + 14;
        let n = u64::from_le_bytes(elf[at..at + 8].try_into().unwrap()) as usize;
        elf[at + 8..at + 8 + n].to_vec()
    };
    let names = |a: &[u8]| String::from_utf8(pipe(&w.0, "cpio", &["-t", "--quiet"], a)).unwrap();
    fs::write(p("fs/data/linux2/ps5-bt-sync.json"), r#"{"version":2,"devices":[{"peer":"AA:BB"}]}"#).unwrap();
    fs::create_dir_all(p("fs/data/linux2/lib/nxp")).unwrap();
    fs::write(p("fs/data/linux2/lib/nxp/pcieuartiw620_combo_v1.bin"), "wifi").unwrap();
    post("settings", r#"{"wifi_ssid":"open","wifi_psk":"typed pass"}"#);
    let got = sent("{}");
    post("settings", r#"{"wifi_ssid":"","wifi_psk":""}"#);
    assert_eq!(got.len(), elf.len());
    assert!(holds(&got, b"PS5BOOTC_DATA_DIR=/data/linux2/\0") && holds(&got, b"PS5BOOTC_CMDLINE=\0"));
    assert!(got.ends_with(b"\0rest") && !holds(&got, b"ps5-linux/"));
    assert!(until(5, || log(&w).contains("loader: Going to rest mode in 5 seconds\n")), "the loader's output");
    let a = files(&got);
    assert_eq!(
        names(&a),
        "ps5-bt-sync.json\nlib\nlib/firmware\nlib/firmware/nxp\nlib/firmware/nxp/pcieuartiw620_combo_v1.bin\nps5-bootc-install.time\npsboot\npsboot/connection.json\n"
    );
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap().as_secs();
    let time: u64 = cpio_file(&w, &a, "ps5-bootc-install.time").strip_suffix('\n').unwrap().parse().unwrap();
    assert!(time.abs_diff(now) < 600, "the time for the installer, in memory");
    assert_eq!(cpio_file(&w, &a, "lib/firmware/nxp/pcieuartiw620_combo_v1.bin"), "wifi");
    let conn: Value = serde_json::from_str(&cpio_file(&w, &a, "psboot/connection.json")).unwrap();
    let pad = serde_json::json!([{
        "peer": "A0:5A:5E:01:02:03", "name": "Wireless Controller", "type": 4, "class": 0x2508,
        "key": "11111111111111111111111111111111"
    }]);
    assert_eq!(conn["devices"], pad, "the pairings from the registry, in memory");
    let bt: Value = serde_json::from_str(&cpio_file(&w, &a, "ps5-bt-sync.json")).unwrap();
    assert_eq!((&bt["devices"], &bt["skipped"]), (&pad, &serde_json::json!(0)));
    assert!(!p("fs/data/linux2/ps5-bt-sync.json").exists(), "a stale copy on /data is gone");
    assert_eq!(
        conn["networks"],
        serde_json::json!([{ "ssid": "open", "psk": "typed pass" }, { "ssid": "home \"5G\"", "psk": "pass\\word" }]),
        "the Wi-Fi typed on the page first, each name once"
    );

    eprintln!("=== a boot entry for one start ===");
    fs::create_dir_all(p("fs/mnt/usb0")).unwrap();
    fs::write(p("fs/mnt/usb0/bzImage"), "k").unwrap();
    let uuid = "0f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0";
    fs::write(
        p("fs/mnt/usb0/ps5boot-entries.txt"),
        format!("PARTUUID={uuid}\tps5root-m2\tc0ffee.0\tFedora Linux 43 (ostree:0)\nbroken line\n"),
    )
    .unwrap();
    let e = &json("status")["entries"];
    assert_eq!(e.as_array().unwrap().len(), 1);
    assert_eq!(
        (e[0]["root"].as_str(), e[0]["name"].as_str(), e[0]["id"].as_str()),
        (Some(&*format!("PARTUUID={uuid}")), Some("ps5root-m2"), Some("c0ffee.0"))
    );
    fs::write(p("fs/mnt/usb0/ps5-bt-sync.json"), "{}").unwrap();
    let got = sent(&format!(r#"{{"root":"PARTUUID={uuid}","entry":"c0ffee.0"}}"#));
    let names_usb = "ps5-bt-sync.json\nps5-bootc-install.time\npsboot\npsboot/connection.json\n";
    assert_eq!(names(&files(&got)), names_usb, "a USB drive: the pairings in memory, Linux reads the rest itself");
    assert!(!p("fs/mnt/usb0/ps5-bt-sync.json").exists(), "a stale copy on the USB drive is gone");
    // Also as a stage-1 from before psboot.<key> reads them.
    let root = format!("root=PARTUUID={uuid}");
    let once = format!("ps5boot.{root} psboot.{root} ps5boot.entry=c0ffee.0 psboot.entry=c0ffee.0");
    assert!(holds(&got, format!("PS5BOOTC_CMDLINE={once}\0").as_bytes()));
    assert!(holds(&sent(r#"{"entry":"2"}"#), b"PS5BOOTC_CMDLINE=ps5boot.entry=2 psboot.entry=2\0"));
    let bad = ureq::post(format!("{API}linux"))
        .header("Content-Type", "application/json")
        .send(r#"{"entry":"2 init=/bin/sh"}"#);
    assert!(matches!(bad, Err(ureq::Error::StatusCode(400))));
    reg.with(|s| s.loader = old_loader.clone());
    assert!(!job(&w, "linux", r#"{"entry":"2"}"#));
    assert!(log(&w).contains("not the one this payload was built for"));
    drop(payload);
    let payload = serve(&w, Some(&reg.url), &[("PS5_BOOTC_LOADER_SHA256", &sum(&old_loader))]);
    assert!(!job(&w, "linux", r#"{"entry":"2"}"#));
    assert!(log(&w).contains("cannot take kernel arguments for one start"));
    fs::remove_dir_all(p("fs/mnt/usb0")).unwrap();
    reg.with(|s| s.loader.clear());
    drop(loader);
    post("settings", r#"{"data_dir":""}"#);
    assert_eq!(json("status")["data_dir"], "/data/ps5-linux/");
    fs::write(p("fs/data/ps5-linux/cmdline.txt"), "psboot.root=LABEL=other mine\n").unwrap();

    eprintln!("=== updating the boot files: the USB drive and /data ===");
    let mut bz2 = read(&p("in/bzImage"));
    bz2.extend(random(MIB));
    fs::write(p("boot/bzImage"), bz2).unwrap();
    fs::write(p("boot/install.img"), pipe(&w.0, "zstd", &["-q", "-c"], &random(5 * MIB))).unwrap();
    fs::write(p("boot/initrd.img"), random(2 * MIB)).unwrap();
    // U-Boot and the kernel with stage-1 replace the kernel and stage-1 outside the installer.
    fs::write(p("boot/uboot-shim"), random(MIB)).unwrap();
    fs::write(p("boot/psboot.efi"), random(3 * MIB)).unwrap();
    fs::create_dir_all(p("fs/mnt/usb0")).unwrap();
    for f in ["bzImage", "initrd.img", "cmdline.txt"] {
        fs::copy(p(&format!("in/{f}")), p(&format!("fs/mnt/usb0/{f}"))).unwrap();
    }
    assert!(job(&w, "boot-files", r#"{"ref":"pr-7"}"#));
    assert!(manifest("pr-7"));
    for (f, to) in [("uboot-shim", "bzImage"), ("psboot.efi", "initrd.img"), ("install.img", "install.img")] {
        assert!(read(&p(&format!("boot/{f}"))) == read(&p(&format!("fs/mnt/usb0/{to}"))), "{f}");
    }
    assert!(read(&p("in/cmdline.txt")) == read(&p("fs/mnt/usb0/cmdline.txt")));
    assert!(read(&p("boot/bzImage")) == read(&p("fs/data/ps5-linux/bzImage")));
    assert!(has(&settings("boot/install.img"), "dryrun=1"));
    // /data copied from the USB drive: stage-1 alone.
    fs::copy(p("in/initrd.img"), p("fs/data/ps5-linux/initrd.img")).unwrap();
    assert!(job(&w, "boot-files", r#"{"ref":"ghcr.io/someone/ps5-boot:pr-8"}"#));
    assert!(manifest("pr-8"));
    assert!(read(&p("boot/psboot.efi")) == read(&p("fs/data/ps5-linux/initrd.img")));
    assert!(read(&p("boot/uboot-shim")) == read(&p("fs/data/ps5-linux/bzImage")));
    fs::remove_dir_all(p("fs/mnt/usb0")).unwrap();

    eprintln!("=== keeping the Linux on the M.2 SSD: stage-1 alone from ps5-boot ===");
    post("settings", r#"{"boot":""}"#);
    assert!(job(&w, "data-boot", "{}"));
    assert!(read(&p("boot/psboot.efi")) == read(&p("fs/data/ps5-linux/initrd.img")));
    assert_eq!(json("status")["installer"], false);

    eprintln!("=== the images to pick from ===");
    let images = json("images")["images"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["ref"].as_str().unwrap().to_string())
        .collect::<Vec<_>>();
    assert_eq!(images[0], ghcr("bazzite:latest"));
    let kinoite: Vec<_> =
        images.iter().filter(|r| r.contains("/ps5-fedora-kinoite:")).map(|r| r.rsplit(':').next().unwrap()).collect();
    assert_eq!(kinoite, ["latest", "44", "43"]);

    eprintln!("=== saving /data's cmdline.txt without a root adds the M.2's ===");
    post("file?name=data/cmdline.txt", &text("quiet"));
    assert_eq!(data_cmdline().trim_end(), "quiet psboot.root=LABEL=ps5root-m2");
    eprintln!("=== a word on a second line joins the first: the loader reads one ===");
    post("file?name=data/cmdline.txt", &text("quiet\npsboot.unbind\n"));
    assert_eq!(data_cmdline(), "quiet psboot.unbind psboot.root=LABEL=ps5root-m2\n");
    post("file?name=data/cmdline.txt", &text(""));
    assert_eq!(data_cmdline().trim_end(), "psboot.root=LABEL=ps5root-m2");
    eprintln!("{}", log(&w));

    let Ok(boot) = std::env::var("GHCR_BOOT") else { return };
    eprintln!("=== the boot files {boot} from ghcr.io ===");
    drop(payload);
    fs::remove_dir_all(p("fs/data")).unwrap();
    let _payload = serve(&w, None, &[]);
    fs::create_dir_all(p("fs/data")).unwrap();
    fs::write(p("fs/data/ps5-bootc.conf"), format!("image=ghcr.io/x/y\nboot={boot}\n")).unwrap();
    let ok = job(&w, "data-boot", install);
    eprintln!("{}", log(&w));
    assert!(ok);
    assert_eq!(&read(&p("fs/data/ps5-linux/bzImage"))[0x202..0x206], b"HdrS");
}
