pub mod amll;
pub mod kugou;
pub mod lrclib;
pub mod netease;
pub mod qqmusic;
use crate::types::{
    CandidatesSearchRequest, FetchCandidateRequest, LyricsCandidate, LyricsSearchRequest,
    SongCandidate,
};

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
        "netease" => netease::fetch_by_id(&req.id, &search, timeout),
        "qqmusic" => qqmusic::fetch_by_id(&req.id, req.mid.as_deref(), &search, timeout),
        "kugou" => match req.accesskey.as_deref() {
            Some(key) => kugou::fetch_by_id(&req.id, key, &search, timeout),
            None => Ok(None),
        },
        _ => Ok(None),
    }
}

pub fn candidate_search(req: &CandidatesSearchRequest, timeout: u64) -> Vec<SongCandidate> {
    search_candidates(&req.platform, &req.keyword, req.duration_ms, timeout)
}
pub fn fetch(
    source: &str,
    r: &LyricsSearchRequest,
    timeout: u64,
    mirror: Option<&str>,
) -> Result<Option<LyricsCandidate>, String> {
    match source {
        "lrclib" => lrclib::search(r, timeout),
        "kugou" => kugou::search(r, timeout),
        "netease" => netease::search(r, timeout),
        "qqmusic" => qqmusic::search(r, timeout),
        "amll" => amll::search(r, timeout, mirror),
        _ => Ok(None),
    }
}
pub fn client(timeout: u64) -> ureq::Agent {
    let total = timeout.min(3500);
    ureq::AgentBuilder::new()
        .timeout_connect(std::time::Duration::from_millis(total.min(2000)))
        .timeout(std::time::Duration::from_millis(total))
        .build()
}
