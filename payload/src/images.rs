//! The disk images to pick from: the names in .github/images.json (on Pages), the tags from ghcr.io.
use crate::config::{IMAGE_CACHE, LOOKUP_THREADS, STACK};
use crate::{ghcr, registry, site};
use serde_json::{Value, json};
use std::sync::Mutex;
use std::time::Instant;

/// bazzite, ps5-bazzite, owner/ps5-bazzite or ghcr.io/owner/ps5-bazzite, with or without a tag.
pub fn normalize(r: &str) -> String {
    let r = r.trim().trim_start_matches("docker://");
    let host = r.split_once('/').is_some_and(|(h, _)| h.contains(['.', ':']) || h == "localhost");
    if r.is_empty() || host {
        r.to_string()
    } else if r.contains('/') {
        format!("ghcr.io/{r}")
    } else {
        ghcr(r.strip_prefix("ps5-").unwrap_or(r))
    }
}

fn names() -> Result<Vec<String>, String> {
    let url = site("images.json");
    let v: Value = serde_json::from_slice(&registry::get_bytes(&url)?).map_err(|e| format!("{url}: {e}"))?;
    Ok(["images", "per_release"]
        .iter()
        .flat_map(|k| v[k].as_array().cloned().unwrap_or_default())
        .filter_map(|i| i["name"].as_str().map(str::to_string))
        .collect())
}

fn order(t: &str) -> (bool, i64) {
    (t != "latest", -t.parse::<i64>().unwrap_or(0))
}

fn lookup(name: &str) -> Vec<Value> {
    let image = ghcr(name);
    let mut tags = registry::tags(&format!("{}-disk", image.trim_start_matches("ghcr.io/"))).unwrap_or_default();
    tags.sort_by_key(|t| order(t));
    tags.into_iter().map(|tag| json!({ "ref": format!("{image}:{tag}"), "name": name, "tag": tag })).collect()
}

pub fn list() -> Value {
    static CACHE: Mutex<Option<(Instant, Value)>> = Mutex::new(None);
    if let Some((t, v)) = &*CACHE.lock().unwrap()
        && t.elapsed() < IMAGE_CACHE
    {
        return v.clone();
    }
    let names = match names() {
        Ok(n) => n,
        Err(e) => return json!({ "error": e }),
    };
    let found: Vec<Value> = std::thread::scope(|s| {
        let jobs: Vec<_> = names
            .chunks(names.len().div_ceil(LOOKUP_THREADS).max(1))
            .map(|c| {
                std::thread::Builder::new()
                    .stack_size(STACK)
                    .spawn_scoped(s, || c.iter().flat_map(|n| lookup(n)).collect::<Vec<_>>())
            })
            .collect();
        jobs.into_iter().flat_map(|j| j.ok().and_then(|j| j.join().ok()).unwrap_or_default()).collect()
    });
    if found.is_empty() {
        return json!({ "error": "could not reach ghcr.io" });
    }
    let v = json!({ "images": found });
    *CACHE.lock().unwrap() = Some((Instant::now(), v.clone()));
    v
}
