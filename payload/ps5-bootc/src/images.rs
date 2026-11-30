//! The disk images to pick from: the names in .github/images.json, the tags from ghcr.io.
use crate::registry;
use serde_json::{Value, json};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const LIST: &str = include_str!("../../../.github/images.json");
pub const PREFIX: &str = "ghcr.io/eseiker/ps5-";

fn names() -> Vec<String> {
    let v: Value = serde_json::from_str(LIST).unwrap_or_default();
    ["images", "per_release"]
        .iter()
        .flat_map(|k| v[k].as_array().cloned().unwrap_or_default())
        .filter_map(|i| i["name"].as_str().map(str::to_string))
        .collect()
}

fn order(t: &str) -> (bool, i64) {
    (t != "latest", -t.parse::<i64>().unwrap_or(0))
}

fn lookup(name: &str) -> Vec<Value> {
    let repo = format!("{}{name}-disk", PREFIX.trim_start_matches("ghcr.io/"));
    let mut tags = registry::tags(&repo).unwrap_or_default();
    tags.sort_by_key(|t| order(t));
    tags.into_iter().map(|tag| json!({ "ref": format!("{PREFIX}{name}:{tag}"), "name": name, "tag": tag })).collect()
}

pub fn list() -> Value {
    static CACHE: Mutex<Option<(Instant, Value)>> = Mutex::new(None);
    if let Some((t, v)) = &*CACHE.lock().unwrap()
        && t.elapsed() < Duration::from_secs(600)
    {
        return v.clone();
    }
    let names = names();
    let found: Vec<Value> = std::thread::scope(|s| {
        let jobs: Vec<_> = names
            .chunks(names.len().div_ceil(4).max(1))
            .map(|c| std::thread::Builder::new().stack_size(8 << 20).spawn_scoped(s, || c.iter().flat_map(|n| lookup(n)).collect::<Vec<_>>()))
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
