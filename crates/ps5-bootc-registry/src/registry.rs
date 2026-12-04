//! ghcr.io: disk images (<name>-disk, one zstd layer) and boot files (a layer per file).
use crate::blob::BlobReader;
use serde_json::Value;
use std::io::Read;
use std::sync::OnceLock;
use std::time::Duration;

pub(crate) fn agent() -> &'static ureq::Agent {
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
            let tls = ureq::tls::TlsConfig::builder().root_certs(ureq::tls::RootCerts::new_with_certs(&certs)).build();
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
    let body = req.call().and_then(|mut r| r.body_mut().read_to_string()).map_err(|e| format!("{url}: {e}"))?;
    serde_json::from_str(&body).map_err(|e| format!("{url}: {e}"))
}

pub struct Blob {
    pub repo: String,
    pub title: String,
    pub digest: String,
    pub size: u64,
    pub url: String,
}

pub(crate) fn token(repo: &str) -> Result<String, String> {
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

/// `repo` without ghcr.io/, as owner/ps5-bazzite-disk.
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
    let r =
        option_env!("PS5_BOOTC_REPO").unwrap_or(env!("CARGO_PKG_REPOSITORY").trim_start_matches("https://github.com/"));
    let (owner, name) = r.split_once('/').unwrap_or((r, ""));
    (owner.to_lowercase(), name.to_string())
}

/// ghcr.io/<owner>/ps5-<name>
pub fn ghcr(name: &str) -> String {
    format!("ghcr.io/{}/ps5-{name}", repo().0)
}

/// What ps5-bootc-install runs bootc install in (stage1/installer/runtime).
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

/// The bytes a pull of image downloads: its layers, compressed.
pub fn size(image: &str) -> Result<u64, String> {
    Ok(layers(image, false)?.iter().map(|b| b.size).sum())
}
