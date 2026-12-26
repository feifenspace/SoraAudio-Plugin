use crate::{
    config::Config,
    matcher,
    types::{LyricsCandidate, LyricsSearchRequest},
};
use std::{
    collections::HashMap,
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};
struct Entry {
    at: Instant,
    value: Vec<LyricsCandidate>,
}
static CACHE: OnceLock<Mutex<HashMap<String, Entry>>> = OnceLock::new();
fn cache() -> &'static Mutex<HashMap<String, Entry>> {
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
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
    if v.at.elapsed() > Duration::from_secs(86400) {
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
}
