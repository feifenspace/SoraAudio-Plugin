pub mod amll;
pub mod lrclib;
pub mod netease;
pub mod qqmusic;
use crate::types::{LyricsCandidate, LyricsSearchRequest};
pub fn fetch(
    source: &str,
    r: &LyricsSearchRequest,
    timeout: u64,
    mirror: Option<&str>,
) -> Result<Option<LyricsCandidate>, String> {
    match source {
        "lrclib" => lrclib::search(r, timeout),
        "netease" => netease::search(r, timeout),
        "qqmusic" => qqmusic::search(r, timeout),
        "amll" => amll::search(r, timeout, mirror),
        _ => Ok(None),
    }
}
pub fn client(timeout: u64) -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout(std::time::Duration::from_millis(timeout.min(4000)))
        .build()
}
