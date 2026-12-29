pub mod amll;
pub mod kugou;
pub mod lrclib;
pub mod netease;
pub mod qqmusic;
use crate::types::{
    CandidatesSearchRequest, FetchCandidateRequest, LyricsCandidate, LyricsSearchRequest,
    SongCandidate,
};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

static CLIENTS: OnceLock<Mutex<HashMap<u64, Arc<ureq::Agent>>>> = OnceLock::new();

pub struct ProviderResult {
    pub candidate: Option<LyricsCandidate>,
    pub platform_track_ids: Vec<String>,
}

pub fn search_candidates(
    platform: &str,
    keyword: &str,
    duration_ms: Option<u64>,
    timeout: u64,
) -> Vec<SongCandidate> {
    match platform {
        "netease" => netease::search_candidates(keyword, timeout),
        "qqmusic" => qqmusic::search_candidates(keyword, timeout),
        "kugou" => kugou::search_candidates(keyword, duration_ms, timeout),
        _ => Vec::new(),
    }
}

pub fn fetch_candidate(
    req: &FetchCandidateRequest,
    timeout: u64,
    format_order: &[String],
) -> Result<Option<LyricsCandidate>, String> {
    let search = LyricsSearchRequest {
        track_id: format!("{}:{}", req.platform, req.id),
        title: req.title.clone(),
        artists: req.artists.clone(),
        album: None,
        duration_ms: req.duration_ms,
        isrc: None,
        preferred_languages: Vec::new(),
    };
    let result = match req.platform.as_str() {
        "netease" => netease::fetch_by_id(&req.id, &search, timeout, format_order),
        "qqmusic" => {
            qqmusic::fetch_by_id(&req.id, req.mid.as_deref(), &search, timeout, format_order)
        }
        "kugou" => match req.accesskey.as_deref() {
            Some(key) => kugou::fetch_by_id(&req.id, key, &search, timeout),
            None => Ok(None),
        },
        _ => Ok(None),
    };
    result.map_err(|error| sanitize_error(&error))
}

fn extract_cjk_query(keyword: &str) -> Option<String> {
    let cjk_words: Vec<&str> = keyword
        .split_whitespace()
        .filter(|w| {
            w.chars().any(|c| {
                matches!(
                    c as u32,
                    0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0x3040..=0x30FF | 0xAC00..=0xD7AF
                )
            })
        })
        .collect();
    if cjk_words.is_empty() {
        return None;
    }
    let joined = cjk_words.join(" ");
    if joined == keyword.trim() {
        None
    } else {
        Some(joined)
    }
}

pub fn candidate_search(req: &CandidatesSearchRequest, timeout: u64) -> Vec<SongCandidate> {
    let results = search_candidates(&req.platform, &req.keyword, req.duration_ms, timeout);
    if !results.is_empty() {
        return results;
    }
    let simplified = crate::matcher::to_simplified(&req.keyword);
    if simplified != req.keyword {
        let simp_results = search_candidates(&req.platform, &simplified, req.duration_ms, timeout);
        if !simp_results.is_empty() {
            return simp_results;
        }
    }
    if let Some(cjk_only) = extract_cjk_query(&simplified) {
        let cjk_results = search_candidates(&req.platform, &cjk_only, req.duration_ms, timeout);
        if !cjk_results.is_empty() {
            return cjk_results;
        }
    }
    results
}

pub fn search_best_song<F>(r: &LyricsSearchRequest, mut fetch_fn: F) -> Option<SongCandidate>
where
    F: FnMut(&str) -> Vec<SongCandidate>,
{
    search_best_song_for("", r, &mut fetch_fn)
}

pub fn search_best_song_for<F>(
    platform: &str,
    r: &LyricsSearchRequest,
    fetch_fn: &mut F,
) -> Option<SongCandidate>
where
    F: FnMut(&str) -> Vec<SongCandidate>,
{
    let title = crate::matcher::to_simplified(r.title.trim());
    if title.is_empty() {
        return None;
    }
    let artist = r
        .artists
        .first()
        .map(|a| crate::matcher::to_simplified(a.trim()))
        .filter(|a| !a.is_empty());
    let queries = match (&artist, platform) {
        (Some(a), "kugou") => vec![format!("{a} {title}"), format!("{title} {a}")],
        (Some(a), _) => vec![format!("{title} {a}")],
        (None, _) => vec![title.clone()],
    };
    let mut best: Option<SongCandidate> = None;
    let mut best_score = 0.35;
    let mut seen = std::collections::HashSet::new();
    for query in &queries {
        for candidate in fetch_fn(query) {
            if !seen.insert(candidate.id.clone()) {
                continue;
            }
            let sc = crate::matcher::score(
                r,
                &candidate.title,
                &candidate.artists,
                candidate.album.as_deref(),
                candidate.duration_ms,
            );
            if sc > best_score {
                best_score = sc;
                best = Some(candidate);
            }
        }
    }
    // Fallback to simplified title-only search when artist tags use a different script
    // (e.g. English artist "Faye Wong" with Chinese title "胡思亂想").
    // Require a stricter score (>= 0.60) so title-only fallback never picks an unrelated cover.
    if artist.is_some() && best_score < 0.55 {
        let mut fallback_score = best_score.max(0.60);
        for candidate in fetch_fn(&title) {
            if !seen.insert(candidate.id.clone()) {
                continue;
            }
            let sc = crate::matcher::score(
                r,
                &candidate.title,
                &candidate.artists,
                candidate.album.as_deref(),
                candidate.duration_ms,
            );
            if sc > fallback_score {
                fallback_score = sc;
                best = Some(candidate);
            }
        }
    }
    best
}
pub fn fetch(
    source: &str,
    r: &LyricsSearchRequest,
    timeout: u64,
    format_order: &[String],
) -> Result<Option<ProviderResult>, String> {
    let result = match source {
        "lrclib" => lrclib::search(r, timeout).and_then(wrap_result),
        "kugou" => kugou::search(r, timeout).and_then(wrap_result),
        "netease" => netease::search(r, timeout, format_order),
        "qqmusic" => qqmusic::search(r, timeout, format_order),
        _ => Ok(None),
    };
    result.map_err(|error| sanitize_error(&error))
}

fn wrap_result(candidate: Option<LyricsCandidate>) -> Result<Option<ProviderResult>, String> {
    Ok(candidate.map(|candidate| ProviderResult {
        platform_track_ids: candidate.platform_track_ids.clone(),
        candidate: Some(candidate),
    }))
}
fn shared_client(timeout: u64) -> Arc<ureq::Agent> {
    let timeout = timeout.max(1);
    let clients = CLIENTS.get_or_init(|| Mutex::new(HashMap::new()));
    let mut clients = clients
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    Arc::clone(clients.entry(timeout).or_insert_with(|| {
        Arc::new(
            ureq::AgentBuilder::new()
                .timeout_connect(std::time::Duration::from_millis(timeout.min(2000)))
                .timeout(std::time::Duration::from_millis(timeout))
                .build(),
        )
    }))
}

pub fn client(timeout: u64) -> ureq::Agent {
    shared_client(timeout).as_ref().clone()
}

/// Make a request from the timeout-specific shared connection pool. A failed
/// transport invalidates that pool entry and gets one fresh-agent retry.
pub fn call_with_rebuild<F>(timeout: u64, build_request: F) -> Result<ureq::Response, ureq::Error>
where
    F: Fn(&ureq::Agent) -> ureq::Request,
{
    let agent = shared_client(timeout);
    let result = build_request(&client(timeout)).call();
    if !matches!(&result, Err(ureq::Error::Transport(_))) {
        return result;
    }

    let key = timeout.max(1);
    if let Some(clients) = CLIENTS.get() {
        let mut clients = clients
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if clients
            .get(&key)
            .is_some_and(|current| Arc::ptr_eq(current, &agent))
        {
            clients.remove(&key);
        }
    }
    build_request(&client(timeout)).call()
}

/// Retry once while keeping the combined transport budget within `timeout`.
pub fn call_with_rebuild_bounded<F>(
    timeout: u64,
    build_request: F,
) -> Result<ureq::Response, ureq::Error>
where
    F: Fn(&ureq::Agent) -> ureq::Request,
{
    call_with_rebuild(timeout.div_ceil(2).max(1), build_request)
}

pub fn sanitize_error(err: &str) -> String {
    let mut remaining = err;
    let mut sanitized = String::with_capacity(err.len());
    while let Some(start) = next_url_start(remaining) {
        sanitized.push_str(&remaining[..start]);
        let url = &remaining[start..];
        let end = url
            .find(|character: char| {
                character.is_whitespace() || matches!(character, '"' | '\'' | '<' | '>' | ')' | ']')
            })
            .unwrap_or(url.len());
        let mut url_end = end;
        while url_end > 0 && matches!(url.as_bytes()[url_end - 1], b'.' | b',' | b';' | b':') {
            url_end -= 1;
        }
        let visible_url = &url[..url_end];
        let trailing = &url[url_end..end];
        if let Some(query_start) = visible_url.find('?') {
            sanitized.push_str(&visible_url[..query_start]);
            sanitized.push_str("?<redacted>");
            if let Some(fragment_start) = visible_url[query_start + 1..].find('#') {
                sanitized.push_str(&visible_url[query_start + 1 + fragment_start..]);
            }
        } else {
            sanitized.push_str(visible_url);
        }
        sanitized.push_str(trailing);
        remaining = &url[end..];
    }
    sanitized.push_str(remaining);
    sanitized
}

fn next_url_start(text: &str) -> Option<usize> {
    ["https://", "http://"]
        .into_iter()
        .filter_map(|scheme| text.find(scheme))
        .min()
}

#[cfg(test)]
mod tests {
    use super::{call_with_rebuild, sanitize_error, shared_client};
    use crate::types::LyricsSearchRequest;
    use std::sync::Arc;

    #[test]
    fn kugou_search_tries_artist_then_title_and_merges_deduplicated_candidates() {
        let request = LyricsSearchRequest {
            track_id: "kugou-order".into(),
            title: "晴天".into(),
            artists: vec!["周杰伦".into()],
            album: None,
            duration_ms: Some(269_000),
            isrc: None,
            preferred_languages: Vec::new(),
        };
        let mut queries = Vec::new();
        let selected = super::search_best_song_for("kugou", &request, &mut |query| {
            queries.push(query.to_owned());
            let candidate = crate::types::SongCandidate {
                platform: "kugou".into(),
                id: "accurate".into(),
                mid: None,
                accesskey: Some("key".into()),
                title: "晴天".into(),
                artists: vec!["周杰伦".into()],
                album: None,
                duration_ms: Some(269_635),
            };
            vec![candidate]
        });
        assert_eq!(queries, ["周杰伦 晴天", "晴天 周杰伦"]);
        assert_eq!(selected.unwrap().id, "accurate");
    }

    #[test]
    fn clients_with_the_same_timeout_share_an_agent_pool() {
        let first = shared_client(4321);
        let second = shared_client(4321);
        let different_timeout = shared_client(4322);
        assert!(Arc::ptr_eq(&first, &second));
        assert!(!Arc::ptr_eq(&first, &different_timeout));
    }

    #[test]
    fn transport_failures_rebuild_the_shared_agent_and_retry_once() {
        let timeout = 4379;
        let previous = shared_client(timeout);
        let attempts = std::sync::atomic::AtomicUsize::new(0);
        let result = call_with_rebuild(timeout, |_| {
            attempts.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            ureq::get("http://127.0.0.1:1/unavailable")
        });
        assert!(result.is_err());
        assert_eq!(attempts.load(std::sync::atomic::Ordering::Relaxed), 2);
        assert!(!Arc::ptr_eq(&previous, &shared_client(timeout)));
    }

    #[test]
    fn sanitize_error_redacts_url_queries_and_preserves_error_context() {
        let message =
            "request failed for https://example.test/lyrics?token=secret&user=42: connection reset";
        assert_eq!(
            sanitize_error(message),
            "request failed for https://example.test/lyrics?<redacted>: connection reset"
        );
    }
}
