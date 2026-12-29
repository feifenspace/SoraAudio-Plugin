use crate::{
    config::Config,
    matcher,
    types::{LyricsCandidate, LyricsSearchRequest},
};
use std::{
    collections::HashMap,
    sync::{Arc, Condvar, Mutex, OnceLock},
    time::{Duration, Instant},
};
struct Entry {
    at: Instant,
    value: Vec<LyricsCandidate>,
}
struct Flight {
    result: Mutex<Option<Vec<LyricsCandidate>>>,
    ready: Condvar,
}
static CACHE: OnceLock<Mutex<HashMap<String, Entry>>> = OnceLock::new();
static IN_FLIGHT: OnceLock<Mutex<HashMap<String, Arc<Flight>>>> = OnceLock::new();
fn cache() -> &'static Mutex<HashMap<String, Entry>> {
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}
fn in_flight() -> &'static Mutex<HashMap<String, Arc<Flight>>> {
    IN_FLIGHT.get_or_init(|| Mutex::new(HashMap::new()))
}
pub fn fingerprint(r: &LyricsSearchRequest, settings: &Config) -> String {
    format!(
        "{}|{}|{}|{}|{}|{}",
        matcher::normalize(&r.title),
        r.artists
            .iter()
            .map(|s| matcher::normalize(s))
            .collect::<Vec<_>>()
            .join(","),
        r.duration_ms.unwrap_or(0),
        r.isrc.as_deref().unwrap_or(""),
        r.preferred_languages
            .iter()
            .filter(|s| s.starts_with("__pref:"))
            .cloned()
            .collect::<Vec<_>>()
            .join(","),
        settings.cache_key()
    )
}
pub fn get(r: &LyricsSearchRequest, settings: &Config) -> Option<Vec<LyricsCandidate>> {
    let k = fingerprint(r, settings);
    let mut c = cache().lock().ok()?;
    let v = c.get(&k)?;
    let ttl = if v.value.is_empty() {
        Duration::from_secs(90)
    } else {
        Duration::from_secs(86400)
    };
    if v.at.elapsed() > ttl {
        c.remove(&k);
        return None;
    }
    Some(v.value.clone())
}
pub fn put(r: &LyricsSearchRequest, settings: &Config, v: Vec<LyricsCandidate>) {
    if let Ok(mut c) = cache().lock() {
        let key = fingerprint(r, settings);
        if c.len() >= 256 && !c.contains_key(&key) {
            if let Some(k) = c.iter().min_by_key(|(_, x)| x.at).map(|(k, _)| k.clone()) {
                c.remove(&k);
            }
        }
        c.insert(
            key,
            Entry {
                at: Instant::now(),
                value: v,
            },
        );
    }
}

/// Return cached or in-flight results for identical metadata requests. Empty
/// results use a 90-second negative cache. `bypass_lookup` skips stored values
/// while retaining in-flight coalescing. `store_result` controls whether the
/// newly computed value replaces the cache entry.
pub fn get_or_compute<F>(
    r: &LyricsSearchRequest,
    settings: &Config,
    bypass_lookup: bool,
    store_result: bool,
    compute: F,
) -> Vec<LyricsCandidate>
where
    F: FnOnce() -> Vec<LyricsCandidate>,
{
    if !bypass_lookup
        && settings.enable_cache
        && let Some(value) = get(r, settings)
    {
        return value;
    }

    let key = fingerprint(r, settings);
    let (flight, leader) = {
        let mut flights = in_flight()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(flight) = flights.get(&key) {
            (Arc::clone(flight), false)
        } else {
            let flight = Arc::new(Flight {
                result: Mutex::new(None),
                ready: Condvar::new(),
            });
            flights.insert(key.clone(), Arc::clone(&flight));
            (flight, true)
        }
    };

    if !leader {
        let result = flight
            .result
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (result, _) = flight
            .ready
            .wait_timeout_while(result, Duration::from_secs(3), |value| value.is_none())
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        return result.clone().unwrap_or_default();
    }

    let value = compute();
    if settings.enable_cache && store_result {
        put(r, settings, value.clone());
    }
    {
        let mut result = flight
            .result
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *result = Some(value.clone());
        flight.ready.notify_all();
    }
    let mut flights = in_flight()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if flights
        .get(&key)
        .is_some_and(|current| Arc::ptr_eq(current, &flight))
    {
        flights.remove(&key);
    }
    value
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn hit() {
        let r = LyricsSearchRequest {
            track_id: "cachetest".into(),
            title: "cachetest".into(),
            artists: vec![],
            album: None,
            duration_ms: None,
            isrc: None,
            preferred_languages: vec![],
        };
        let settings = Config::default();
        put(&r, &settings, vec![]);
        assert_eq!(get(&r, &settings), Some(vec![]));
    }
    #[test]
    fn preference_isolated() {
        let mut a = LyricsSearchRequest {
            track_id: "p".into(),
            title: "p".into(),
            artists: vec![],
            album: None,
            duration_ms: None,
            isrc: None,
            preferred_languages: vec!["__pref:kugou".into()],
        };
        let b = LyricsSearchRequest {
            preferred_languages: vec!["__pref:qqmusic".into()],
            ..a.clone()
        };
        assert_ne!(
            fingerprint(&a, &Config::default()),
            fingerprint(&b, &Config::default())
        );
        a.preferred_languages.push("en".into());
        assert_eq!(
            fingerprint(&a, &Config::default()),
            fingerprint(
                &LyricsSearchRequest {
                    preferred_languages: vec!["__pref:kugou".into()],
                    ..a.clone()
                },
                &Config::default()
            )
        );
    }

    #[test]
    fn output_configuration_is_part_of_the_fingerprint() {
        let r = LyricsSearchRequest {
            track_id: "cache-config".into(),
            title: "cache-config".into(),
            artists: vec![],
            album: None,
            duration_ms: None,
            isrc: None,
            preferred_languages: vec![],
        };
        let original = Config::default();
        let mut changed = original.clone();
        changed.source_order = vec!["lrclib".into()];
        assert_ne!(fingerprint(&r, &original), fingerprint(&r, &changed));
        changed = original.clone();
        changed.normalize_spaces = false;
        assert_ne!(fingerprint(&r, &original), fingerprint(&r, &changed));
    }
    #[test]
    fn evicts_oldest_entry_at_capacity() {
        let make = |n: usize| LyricsSearchRequest {
            track_id: format!("evict-{n}"),
            title: format!("evict-{n}"),
            artists: vec![],
            album: None,
            duration_ms: None,
            isrc: None,
            preferred_languages: vec![],
        };
        for n in 0..257 {
            put(&make(n), &Config::default(), vec![]);
        }
        assert!(get(&make(0), &Config::default()).is_none());
        assert_eq!(get(&make(256), &Config::default()), Some(vec![]));
    }

    #[test]
    fn negative_cache_expires_after_its_short_ttl() {
        let r = LyricsSearchRequest {
            track_id: "negative-expiry".into(),
            title: "negative-expiry".into(),
            artists: vec![],
            album: None,
            duration_ms: None,
            isrc: None,
            preferred_languages: vec![],
        };
        let settings = Config::default();
        put(&r, &settings, vec![]);
        assert_eq!(get(&r, &settings), Some(vec![]));
        let key = fingerprint(&r, &settings);
        cache().lock().unwrap().get_mut(&key).unwrap().at =
            Instant::now() - Duration::from_secs(91);
        assert!(get(&r, &settings).is_none());
    }

    #[test]
    fn concurrent_identical_searches_share_one_provider_execution() {
        let r = LyricsSearchRequest {
            track_id: "single-flight-unique".into(),
            title: "single-flight-unique".into(),
            artists: vec![],
            album: None,
            duration_ms: None,
            isrc: None,
            preferred_languages: vec![],
        };
        let mut settings = Config::default();
        settings.enable_cache = false;
        let executions = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(3));
        let mut workers = Vec::new();
        for _ in 0..2 {
            let request = r.clone();
            let settings = settings.clone();
            let executions = std::sync::Arc::clone(&executions);
            let barrier = std::sync::Arc::clone(&barrier);
            workers.push(std::thread::spawn(move || {
                barrier.wait();
                get_or_compute(&request, &settings, false, true, || {
                    executions.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    std::thread::sleep(Duration::from_millis(80));
                    Vec::new()
                })
            }));
        }
        barrier.wait();
        for worker in workers {
            assert!(worker.join().unwrap().is_empty());
        }
        assert_eq!(executions.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[test]
    fn explicit_search_bypasses_a_cached_negative_result() {
        let r = LyricsSearchRequest {
            track_id: "negative-bypass".into(),
            title: "negative-bypass".into(),
            artists: vec![],
            album: None,
            duration_ms: None,
            isrc: None,
            preferred_languages: vec![],
        };
        let settings = Config::default();
        put(&r, &settings, vec![]);
        let computed = std::sync::atomic::AtomicBool::new(false);
        let _ = get_or_compute(&r, &settings, true, true, || {
            computed.store(true, std::sync::atomic::Ordering::SeqCst);
            vec![]
        });
        assert!(computed.load(std::sync::atomic::Ordering::SeqCst));
    }
}
