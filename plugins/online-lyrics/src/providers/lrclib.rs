use crate::{
    matcher,
    types::{LyricsCandidate, LyricsSearchRequest},
};
pub fn search(r: &LyricsSearchRequest, timeout: u64) -> Result<Option<LyricsCandidate>, String> {
    let base = "https://lrclib.net/api";
    let exact = super::call_with_rebuild_bounded(timeout, |client| {
        let mut exact = client
            .get(&format!("{base}/get"))
            .query("track_name", &r.title);
        for artist in &r.artists {
            exact = exact.query("artist_name", artist);
        }
        if let Some(album) = &r.album {
            exact = exact.query("album_name", album);
        }
        if let Some(duration_ms) = r.duration_ms {
            exact = exact.query("duration", &(duration_ms / 1000).to_string());
        }
        exact
    });
    if let Ok(resp) = exact {
        if let Ok(v) = resp.into_json::<serde_json::Value>() {
            let synced = v
                .get("syncedLyrics")
                .and_then(|x| x.as_str())
                .filter(|s| !s.trim().is_empty());
            let plain = v
                .get("plainLyrics")
                .and_then(|x| x.as_str())
                .filter(|s| !s.trim().is_empty());
            if let Some((s, f)) = synced
                .map(|s| (s, "lrc"))
                .or_else(|| plain.map(|s| (s, "plain")))
            {
                let mut cand = matcher::parse_candidate(r, "lrclib", f, s);
                if let Some(c) = cand.as_mut() {
                    c.attribution = Some("LRCLIB".into());
                }
                return Ok(cand);
            }
        }
    }
    let Ok(resp) = super::call_with_rebuild_bounded(timeout, |client| {
        let mut req = client
            .get(&format!("{base}/search"))
            .query("track_name", &r.title);
        if let Some(artist) = r.artists.first().filter(|artist| !artist.trim().is_empty()) {
            req = req.query("artist_name", artist);
        }
        req
    }) else {
        return Ok(None);
    };
    let Ok(v) = resp.into_json::<Vec<serde_json::Value>>() else {
        return Ok(None);
    };
    let mut best: Option<serde_json::Value> = None;
    let mut best_score = 0.35;
    for item in v {
        let title = item.get("trackName").and_then(|x| x.as_str()).unwrap_or("");
        let artists: Vec<String> = item
            .get("artistName")
            .and_then(|x| x.as_str())
            .map(|s| vec![s.to_owned()])
            .unwrap_or_default();
        let album = item.get("albumName").and_then(|x| x.as_str());
        let duration = item
            .get("duration")
            .and_then(|x| x.as_f64())
            .map(|sec| (sec * 1000.0) as u64);
        let has_synced = item
            .get("syncedLyrics")
            .and_then(|x| x.as_str())
            .is_some_and(|s| !s.trim().is_empty());
        let mut s = matcher::score(r, title, &artists, album, duration);
        if s > 0.0 && has_synced {
            s += 0.1;
        }
        if s > best_score {
            best_score = s;
            best = Some(item);
        }
    }
    let Some(x) = best else { return Ok(None) };
    let synced = x
        .get("syncedLyrics")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty());
    let plain = x
        .get("plainLyrics")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty());
    let Some((s, f)) = synced
        .map(|s| (s, "lrc"))
        .or_else(|| plain.map(|s| (s, "plain")))
    else {
        return Ok(None);
    };
    let mut cand = matcher::parse_candidate(r, "lrclib", f, s);
    if let Some(c) = cand.as_mut() {
        c.attribution = Some("LRCLIB".into());
    }
    Ok(cand)
}
