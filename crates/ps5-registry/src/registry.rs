//! ghcr.io: disk images (<name>-disk, one zstd layer) and boot files (a layer per file).
use crate::log;
use ruzstd::decoding::{BlockDecodingStrategy, FrameDecoder};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::{self, Read};
use std::os::unix::fs::FileExt;
use std::sync::OnceLock;
use std::sync::mpsc::sync_channel;
use std::time::{Duration, Instant};

fn agent() -> &'static ureq::Agent {
    static A: OnceLock<ureq::Agent> = OnceLock::new();
    A.get_or_init(|| {
        let mut c = ureq::Agent::config_builder()
            .timeout_connect(Some(Duration::from_secs(20)))
            .timeout_recv_response(Some(Duration::from_secs(30)));
        if let Some(pem) = std::env::var_os("PS5_BOOTC_CA").and_then(|p| std::fs::read(p).ok()) {
            let certs = ureq::tls::parse_pem(&pem)
                .filter_map(|i| match i {
                    Ok(ureq::tls::PemItem::Certificate(c)) => Some(c),
                    _ => None,
                })
                .collect::<Vec<_>>();
            let tls = ureq::tls::TlsConfig::builder()
                .root_certs(ureq::tls::RootCerts::new_with_certs(&certs))
                .build();
            c = c.tls_config(tls);
        }
        c.build().into()
    })
}

pub fn get_bytes(url: &str) -> Result<Vec<u8>, String> {
    agent()
        .get(url)
        .call()
        .and_then(|mut r| r.body_mut().with_config().limit(64 << 20).read_to_vec())
        .map_err(|e| format!("{url}: {e}"))
}

fn registry() -> String {
    std::env::var("PS5_BOOTC_REGISTRY").unwrap_or_else(|_| "https://ghcr.io".into())
}

fn get_json(url: &str, auth: Option<&str>) -> Result<Value, String> {
    let mut req = agent().get(url).header("Accept", "application/vnd.oci.image.manifest.v1+json");
    if let Some(a) = auth {
        req = req.header("Authorization", a);
    }
    let body = req
        .call()
        .and_then(|mut r| r.body_mut().read_to_string())
        .map_err(|e| format!("{url}: {e}"))?;
    serde_json::from_str(&body).map_err(|e| format!("{url}: {e}"))
}

pub struct Blob {
    pub repo: String,
    pub title: String,
    pub digest: String,
    pub size: u64,
    pub url: String,
}

fn token(repo: &str) -> Result<String, String> {
    let v = get_json(&format!("{}/token?scope=repository:{repo}:pull&service=ghcr.io", registry()), None)?;
    v["token"].as_str().map(|t| format!("Bearer {t}")).ok_or_else(|| "no token from ghcr.io".into())
}

fn layers(image: &str, disk: bool) -> Result<Vec<Blob>, String> {
    let rest = image.strip_prefix("ghcr.io/").ok_or_else(|| format!("only ghcr.io images: {image}"))?;
    let (repo, tag) = match rest.rsplit_once(':') {
        Some((r, t)) if !t.contains('/') => (r, t),
        _ => (rest, "latest"),
    };
    let repo = if !disk || repo.ends_with("-disk") { repo.to_string() } else { format!("{repo}-disk") };
    let auth = token(&repo)?;
    let m = get_json(&format!("{}/v2/{repo}/manifests/{tag}", registry()), Some(&auth))?;
    let layers = m["layers"].as_array().map(Vec::as_slice).unwrap_or_default();
    let blobs: Vec<Blob> = layers
        .iter()
        .filter_map(|l| {
            Some(Blob {
                title: l["annotations"]["org.opencontainers.image.title"]
                    .as_str()
                    .map_or_else(|| format!("{repo}:{tag}"), str::to_string),
                url: format!("{}/v2/{repo}/blobs/{}", registry(), l["digest"].as_str()?),
                digest: l["digest"].as_str()?.to_string(),
                repo: repo.clone(),
                size: l["size"].as_u64()?,
            })
        })
        .collect();
    if blobs.is_empty() {
        return Err(format!("ghcr.io/{repo}:{tag} has no layers"));
    }
    Ok(blobs)
}

/// `repo` without ghcr.io/, as eseiker/ps5-bazzite-disk.
pub fn tags(repo: &str) -> Result<Vec<String>, String> {
    let v = get_json(&format!("{}/v2/{repo}/tags/list", registry()), Some(&token(repo)?))?;
    Ok(v["tags"].as_array().into_iter().flatten().filter_map(|t| t.as_str().map(str::to_string)).collect())
}

pub fn find(image: &str) -> Result<Blob, String> {
    layers(image, true)?.into_iter().next().ok_or_else(|| format!("{image} is not a disk image"))
}

/// owner/name on GitHub: PS5_BOOTC_REPO at build time (CI sets it, so a fork
/// uses its own), else Cargo.toml's repository.
pub fn repo() -> (String, String) {
    let r = option_env!("PS5_BOOTC_REPO").unwrap_or(env!("CARGO_PKG_REPOSITORY").trim_start_matches("https://github.com/"));
    let (owner, name) = r.split_once('/').unwrap_or((r, ""));
    (owner.to_lowercase(), name.to_string())
}

/// ghcr.io/<owner>/ps5-<name>
pub fn ghcr(name: &str) -> String {
    format!("ghcr.io/{}/ps5-{name}", repo().0)
}

/// What ps5-m2-install runs bootc install in (stage1/installer/runtime).
pub fn runtime() -> String {
    ghcr("install-runtime:latest")
}

/// The first layer of an artifact named as it is, not as a disk image.
pub fn find_layer(image: &str) -> Result<Blob, String> {
    layers(image, false)?.into_iter().next().ok_or_else(|| format!("{image} has no layers"))
}

pub fn files(image: &str) -> Result<Vec<(String, Vec<u8>)>, String> {
    layers(image, false)?
        .into_iter()
        .map(|b| {
            let mut r = BlobReader::new(&b);
            if b.size > 256 << 20 {
                return Err(format!("{}: {} MiB is too big for a boot file", b.title, b.size >> 20));
            }
            let mut data = Vec::with_capacity(b.size as usize);
            r.read_to_end(&mut data).map_err(|e| format!("{}: {e}", b.title))?;
            r.verify().map_err(|e| format!("{}: {e}", b.title))?;
            Ok((b.title.clone(), data))
        })
        .collect()
}

/// Resumes with Range, and gets a new token when the old one expires.
pub struct BlobReader<'a> {
    blob: &'a Blob,
    auth: String,
    body: Option<Box<dyn Read + Send>>,
    sha: Sha256,
    fails: u32,
    started: Instant,
    reported: Instant,
    shown: Instant,
    /// The total to show progress against, 0 for none; None: not shown.
    pub show: Option<u64>,
    pub pos: u64,
    pub resumes: u32,
    /// Why the last read failed: the zstd decoder hides it.
    failed: Option<String>,
}

impl<'a> BlobReader<'a> {
    pub fn new(blob: &'a Blob) -> Self {
        let now = Instant::now();
        Self {
            blob,
            auth: String::new(),
            body: None,
            sha: Sha256::new(),
            fails: 0,
            started: now,
            reported: now,
            shown: now,
            show: Some(blob.size),
            pos: 0,
            resumes: 0,
            failed: None,
        }
    }

    pub fn verify(&self) -> Result<(), String> {
        if self.pos != self.blob.size {
            return Err(format!("download stopped at {} of {} bytes", self.pos, self.blob.size));
        }
        let got = format!("sha256:{:x}", self.sha.clone().finalize());
        if got != self.blob.digest {
            return Err(format!("digest {got}, expected {}", self.blob.digest));
        }
        Ok(())
    }

    fn rate(&self) -> f64 {
        self.pos as f64 / 1048576.0 / self.started.elapsed().as_secs_f64().max(0.001)
    }

    pub fn summary(&self) -> String {
        format!("{} MiB in {:.0} s, {:.1} MiB/s, {} resumes", self.pos >> 20, self.started.elapsed().as_secs_f64(), self.rate(), self.resumes)
    }

    fn open(&mut self) -> Result<Box<dyn Read + Send>, String> {
        for _ in 0..2 {
            if self.auth.is_empty() {
                self.auth = token(&self.blob.repo)?;
            }
            let mut req = agent().get(&self.blob.url).header("Authorization", &self.auth);
            if self.pos > 0 {
                req = req.header("Range", &format!("bytes={}-", self.pos));
            }
            match req.call() {
                Ok(r) if self.pos > 0 && r.status() != 206 => return Err(format!("HTTP {} to a Range request", r.status())),
                Ok(r) => return Ok(Box::new(r.into_body().into_reader())),
                Err(ureq::Error::StatusCode(401)) => self.auth.clear(),
                Err(e) => return Err(e.to_string()),
            }
        }
        Err("ghcr.io refuses the token".into())
    }

    fn report(&mut self) {
        if let Some(total) = self.show.filter(|_| self.shown.elapsed() >= Duration::from_millis(500)) {
            self.shown = Instant::now();
            crate::progress(self.pos, total, self.rate());
        }
        if self.reported.elapsed() >= Duration::from_secs(30) {
            self.reported = Instant::now();
            crate::tick();
            log(&format!("{} of {} MiB, {:.1} MiB/s", self.pos >> 20, self.blob.size >> 20, self.rate()));
        }
    }
}

impl Read for BlobReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            if self.pos >= self.blob.size || buf.is_empty() {
                return Ok(0);
            }
            let stop = if crate::CANCEL.load(std::sync::atomic::Ordering::Relaxed) {
                "cancelled"
            } else if self.fails > 5 {
                "the download failed 5 times in a row"
            } else {
                ""
            };
            if !stop.is_empty() {
                self.failed = Some(stop.into());
                return Err(io::Error::other(stop));
            }
            if self.body.is_none() {
                if self.pos > 0 {
                    self.resumes += 1;
                }
                match self.open() {
                    Ok(b) => self.body = Some(b),
                    Err(e) => {
                        self.fails += 1;
                        log(&format!("{e}; retrying"));
                        std::thread::sleep(Duration::from_secs(5));
                        continue;
                    }
                }
            }
            let n = buf.len().min((self.blob.size - self.pos) as usize);
            match self.body.as_mut().unwrap().read(&mut buf[..n]) {
                Ok(0) | Err(_) => {
                    self.body = None;
                    self.fails += 1;
                    log(&format!("the connection ended at {} MiB; resuming", self.pos >> 20));
                }
                Ok(n) => {
                    self.pos += n as u64;
                    self.sha.update(&buf[..n]);
                    self.fails = 0;
                    self.report();
                    return Ok(n);
                }
            }
        }
    }
}

/// One zstd frame after another.
pub struct Image<'a> {
    pub src: BlobReader<'a>,
    dec: FrameDecoder,
    pub pos: u64,
}

impl<'a> Image<'a> {
    pub fn new(blob: &'a Blob) -> Self {
        Self { src: BlobReader::new(blob), dec: FrameDecoder::new(), pos: 0 }
    }

    pub fn skip(&mut self, n: u64) -> io::Result<()> {
        let got = io::copy(&mut self.by_ref().take(n), &mut io::sink())?;
        if got < n {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        Ok(())
    }
}

impl Read for Image<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            while self.dec.can_collect() < buf.len() && !self.dec.is_finished() {
                let want = buf.len() - self.dec.can_collect();
                self.dec
                    .decode_blocks(&mut self.src, BlockDecodingStrategy::UptoBytes(want))
                    .map_err(|e| io::Error::other(self.src.failed.clone().unwrap_or_else(|| e.to_string())))?;
            }
            let n = self.dec.read(buf)?;
            if n > 0 || buf.is_empty() {
                self.pos += n as u64;
                return Ok(n);
            }
            if self.src.pos >= self.src.blob.size {
                return Ok(0);
            }
            self.dec
                .reset(&mut self.src)
                .map_err(|e| io::Error::other(self.src.failed.clone().unwrap_or_else(|| e.to_string())))?;
        }
    }
}

/// (start, size) in bytes, from the GPT in the image's first MiB.
pub fn partition(gpt: &[u8], name: &str) -> Result<(u64, u64), String> {
    let le = |p: &[u8]| p.iter().rev().fold(0u64, |v, &b| v << 8 | b as u64);
    let h = &gpt[512..];
    if &h[..8] != b"EFI PART" {
        return Err("the image has no GPT".into());
    }
    let (lba, num, size) = (le(&h[72..80]), le(&h[80..84]), le(&h[84..88]));
    let table = lba.checked_mul(512).filter(|t| size >= 128 && t.saturating_add(num * size) <= gpt.len() as u64);
    let table = table.ok_or("unexpected GPT layout")?;
    for i in 0..num {
        let e = &gpt[(table + i * size) as usize..][..size as usize];
        let label: Vec<u16> = e[56..128].chunks(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|&c| c != 0).collect();
        if String::from_utf16_lossy(&label) != name {
            continue;
        }
        let (first, last) = (le(&e[32..40]), le(&e[40..48]));
        if first < gpt.len() as u64 / 512 || last < first || last >= u64::MAX >> 9 {
            return Err(format!("bad {name} entry in the image"));
        }
        return Ok((first * 512, (last - first + 1) * 512));
    }
    Err(format!("the image has no {name} partition"))
}

/// Writes all but the partition's first MiB, which it returns once the blob is checked.
pub fn write_partition(img: &mut Image, start: u64, size: u64, dev: &File, name: &str) -> Result<Vec<u8>, String> {
    let io = |e: io::Error| format!("download: {e}");
    img.skip(start - img.pos).map_err(io)?;
    let mut head = vec![0; (1u64 << 20).min(size) as usize];
    img.read_exact(&mut head).map_err(io)?;
    // Progress is what is written: the image's free space at the end is
    // GiBs of zeros in the last MiB of the download.
    img.src.show = None;
    let t = Instant::now();
    std::thread::scope(|sc| {
        let (tx, rx) = sync_channel::<(u64, Vec<u8>)>(8);
        let writer = sc.spawn(|| {
            let mut shown = Instant::now();
            for (off, buf) in rx {
                dev.write_all_at(&buf, off).map_err(|e| format!("{name}: write at {off}: {e}"))?;
                if shown.elapsed().as_millis() >= 500 {
                    shown = Instant::now();
                    let done = off + buf.len() as u64;
                    crate::progress(done, size, done as f64 / 1048576.0 / t.elapsed().as_secs_f64().max(0.001));
                }
            }
            Ok::<_, String>(())
        });
        let mut off = head.len() as u64;
        let read = loop {
            if off >= size {
                break io::copy(img, &mut io::sink()).map(|_| ()).map_err(io);
            }
            let mut buf = vec![0; (size - off).min(4 << 20) as usize];
            if let Err(e) = img.read_exact(&mut buf) {
                break Err(io(e));
            }
            let n = buf.len() as u64;
            if tx.send((off, buf)).is_err() {
                break Ok(());
            }
            off += n;
        };
        drop(tx);
        writer.join().unwrap().and(read)
    })?;
    log(&format!("{}; {} MiB written in {:.0} s", img.src.summary(), size >> 20, t.elapsed().as_secs_f64()));
    img.src.verify()?;
    if let Err(e) = dev.sync_all() {
        log(&format!("{name}: fsync: {e}"));
    }
    Ok(head)
}
