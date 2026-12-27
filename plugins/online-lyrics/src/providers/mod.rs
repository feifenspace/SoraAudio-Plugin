pub mod amll;
pub mod kugou;
pub mod lrclib;
pub mod netease;
pub mod qqmusic;
use crate::types::{
    CandidatesSearchRequest, FetchCandidateRequest, LyricsCandidate, LyricsSearchRequest,
    SongCandidate,
};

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
    match req.platform.as_str() {
        "netease" => netease::fetch_by_id(&req.id, &search, timeout, format_order),
        "qqmusic" => {
            qqmusic::fetch_by_id(&req.id, req.mid.as_deref(), &search, timeout, format_order)
        }
        "kugou" => match req.accesskey.as_deref() {
            Some(key) => kugou::fetch_by_id(&req.id, key, &search, timeout),
            None => Ok(None),
        },
        _ => Ok(None),
    }
}

pub fn candidate_search(req: &CandidatesSearchRequest, timeout: u64) -> Vec<SongCandidate> {
    let results = search_candidates(&req.platform, &req.keyword, req.duration_ms, timeout);
    if !results.is_empty() {
        return results;
    }
    let simplified = crate::matcher::to_simplified(&req.keyword);
    if simplified != req.keyword {
        return search_candidates(&req.platform, &simplified, req.duration_ms, timeout);
    }
    results
}

pub fn search_best_song<F>(r: &LyricsSearchRequest, mut fetch_fn: F) -> Option<SongCandidate>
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
    let primary_query = match &artist {
        Some(a) => format!("{title} {a}"),
        None => title.clone(),
    };
    let mut best: Option<SongCandidate> = None;
    let mut best_score = 0.35;
    for candidate in fetch_fn(&primary_query) {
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
    // Fallback to simplified title-only search when artist tags use a different script
    // (e.g. English artist "Faye Wong" with Chinese title "胡思亂想").
    // Require a stricter score (>= 0.60) so title-only fallback never picks an unrelated cover.
    if artist.is_some() && best_score < 0.55 {
        let mut fallback_score = best_score.max(0.60);
        for candidate in fetch_fn(&title) {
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
    match source {
        "lrclib" => wrap_result(lrclib::search(r, timeout)?),
        "kugou" => wrap_result(kugou::search(r, timeout)?),
        "netease" => netease::search(r, timeout, format_order),
        "qqmusic" => qqmusic::search(r, timeout, format_order),
        _ => Ok(None),
    }
}

fn wrap_result(candidate: Option<LyricsCandidate>) -> Result<Option<ProviderResult>, String> {
    Ok(candidate.map(|candidate| ProviderResult {
        platform_track_ids: candidate.platform_track_ids.clone(),
        candidate: Some(candidate),
    }))
}
pub fn client(timeout: u64) -> ureq::Agent {
    let total = timeout.max(1);
    ureq::AgentBuilder::new()
        .timeout_connect(std::time::Duration::from_millis(total.min(2000)))
        .timeout(std::time::Duration::from_millis(total))
        .build()
}
