//! Short-lived catalogue latency cache.
//!
//! Android's `PingSelectionPolicy` keeps successful measurements for 10
//! minutes and failures for 30 seconds. Reusing that result keeps a server list
//! instant to open instead of measuring every node again on each view.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::latency::Latency;
use serde_json::{json, Value};

const SUCCESS_TTL: Duration = Duration::from_secs(10 * 60);
const FAILURE_TTL: Duration = Duration::from_secs(30);

#[derive(Clone, Copy)]
struct Entry {
    at: Instant,
    value: Option<Latency>,
}

fn entries() -> &'static Mutex<HashMap<String, Entry>> {
    static CACHE: OnceLock<Mutex<HashMap<String, Entry>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Fresh result for `key`: `Some(Some(latency))` for a success, `Some(None)`
/// for a recent failure, and `None` when the entry is missing or expired.
pub fn get(key: &str) -> Option<Option<Latency>> {
    let map = entries().lock().ok()?;
    let entry = map.get(key)?;
    let ttl = if entry.value.is_some() {
        SUCCESS_TTL
    } else {
        FAILURE_TTL
    };
    (entry.at.elapsed() < ttl).then_some(entry.value)
}

/// Reuses fresh cached results and returns only the targets that still need a
/// probe. A manual check (`force`) bypasses the cache.
pub fn prepare_targets(
    targets: Vec<(String, String, u16, String)>,
    force: bool,
    latencies: &mut HashMap<String, Latency>,
    failed: &mut Vec<String>,
) -> Vec<(String, String, u16, String)> {
    if force {
        return targets;
    }
    targets
        .into_iter()
        .filter(|(code, _, _, key)| match get(key) {
            Some(Some(latency)) => {
                latencies.insert(code.clone(), latency);
                false
            }
            Some(None) => {
                failed.push(code.clone());
                false
            }
            None => true,
        })
        .collect()
}

pub fn probe_keys(targets: &[(String, String, u16, String)]) -> Vec<(String, String)> {
    targets
        .iter()
        .map(|(code, _, _, key)| (code.clone(), key.clone()))
        .collect()
}

pub fn record(
    latency: Option<Latency>,
    key: &str,
    code: String,
    latencies: &mut HashMap<String, Latency>,
    failed: &mut Vec<String>,
) {
    match latency {
        Some(rtt) => {
            put(key, Some(rtt));
            latencies.insert(code, rtt);
        }
        None => {
            put(key, None);
            failed.push(code);
        }
    }
}

pub fn remember_timeouts(keys: Vec<(String, String)>, seen: Vec<String>, failed: &mut Vec<String>) {
    for (code, key) in keys {
        if !seen.iter().any(|seen| seen == &key) {
            put(&key, None);
            failed.push(code);
        }
    }
}

/// Joins cached and freshly probed values back into the catalogue rows.
pub fn apply(
    normalized: &mut [Value],
    latencies: &HashMap<String, Latency>,
    failed_codes: &[String],
) {
    for server in normalized.iter_mut() {
        let code = server
            .get("code")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        if let Some(latency) = latencies.get(&code).copied() {
            // The median is the answer; the range and the failed share travel
            // with it so a jumpy connection is visible in the UI.
            server["ping"] = json!(latency.median);
            server["rtt_ms"] = json!(latency.median);
            server["rtt_min_ms"] = json!(latency.min);
            server["rtt_max_ms"] = json!(latency.max);
            server["rtt_samples"] = json!(latency.samples);
            server["rtt_loss_percent"] = json!(latency.loss_percent());
        } else if failed_codes.iter().any(|failed| failed == &code) {
            server["ping"] = json!(-2);
        }
    }
}

pub fn put(key: &str, value: Option<Latency>) {
    let Ok(mut map) = entries().lock() else {
        return;
    };
    if map.len() >= 512 {
        map.retain(|_, entry| {
            let ttl = if entry.value.is_some() {
                SUCCESS_TTL
            } else {
                FAILURE_TTL
            };
            entry.at.elapsed() < ttl
        });
        if map.len() >= 512 {
            map.clear();
        }
    }
    map.insert(
        key.to_string(),
        Entry {
            at: Instant::now(),
            value,
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Latency {
        Latency {
            median: 42,
            min: 38,
            max: 47,
            samples: 3,
            failed: 0,
        }
    }

    #[test]
    fn a_fresh_success_is_reused() {
        put("success-key", Some(sample()));
        assert_eq!(get("success-key"), Some(Some(sample())));
    }

    #[test]
    fn a_fresh_failure_is_remembered_but_missing_keys_are_not() {
        put("failed-key", None);
        assert_eq!(get("failed-key"), Some(None));
        assert_eq!(get("unknown-key"), None);
    }
}
