use crate::{
    matcher,
    types::{LyricsCandidate, LyricsSearchRequest, SongCandidate},
};

const REFERER: &str = "https://music.163.com/";
const USER_AGENT: &str =
    "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 Chrome/120.0.0.0 Safari/537.36";

pub fn search_candidates(keyword: &str, timeout: u64) -> Vec<SongCandidate> {
    let Ok(resp) = super::client(timeout)
        .get("https://music.163.com/api/search/get/web")
        .set("Referer", REFERER)
        .set("User-Agent", USER_AGENT)
        .query("s", keyword)
        .query("type", "1")
        .query("limit", "10")
        .call()
    else {
        return Vec::new();
    };
    let Ok(v) = resp.into_json::<serde_json::Value>() else {
        return Vec::new();
    };
    v.pointer("/result/songs")
        .and_then(|x| x.as_array())
        .into_iter()
        .flatten()
        .filter_map(|song| {
            let id = song.get("id")?.as_i64()?.to_string();
            Some(SongCandidate {
                platform: "netease".into(),
                id,
                mid: None,
                accesskey: None,
                title: song
                    .get("name")
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .to_owned(),
                artists: song
                    .get("artists")
                    .and_then(|x| x.as_array())
                    .into_iter()
                    .flatten()
                    .filter_map(|x| x.get("name")?.as_str().map(str::to_owned))
                    .collect(),
                album: song
                    .pointer("/album/name")
                    .and_then(|x| x.as_str())
                    .map(str::to_owned),
                duration_ms: song.get("duration").and_then(|x| x.as_u64()),
            })
        })
        .take(10)
        .collect()
}

pub fn fetch_by_id(
    id: &str,
    r: &LyricsSearchRequest,
    timeout: u64,
    format_order: &[String],
) -> Result<Option<LyricsCandidate>, String> {
    let Ok(resp) = super::client(timeout)
        .get("https://music.163.com/api/song/lyric")
        .set("Referer", REFERER)
        .set("User-Agent", USER_AGENT)
        .query("id", id)
        .query("lv", "1")
        .query("tv", "1")
        .query("yv", "1")
        .query("rv", "1")
        .query("ytv", "1")
        .query("yrv", "1")
        .call()
    else {
        return Ok(None);
    };
    let Ok(value) = resp.into_json::<serde_json::Value>() else {
        return Ok(None);
    };

    let mut candidates = Vec::new();
    for (format, path) in [("yrc", "/yrc/lyric"), ("lrc", "/lrc/lyric")] {
        let Some(text) = value
            .pointer(path)
            .and_then(|item| item.as_str())
            .filter(|text| !text.trim().is_empty())
        else {
            continue;
        };
        if let Some(mut candidate) = matcher::parse_candidate(r, "netease", format, text) {
            candidate.lyric_id = format!("netease:{id}");
            candidate.platform_track_ids = vec![id.to_owned()];
            candidate.attribution = Some("NetEase Cloud Music".into());
            if let Some(translation) = value
                .pointer("/tlyric/lyric")
                .and_then(|item| item.as_str())
                .filter(|item| !item.trim().is_empty())
                .or_else(|| {
                    value
                        .pointer("/ytlrc/lyric")
                        .and_then(|item| item.as_str())
                        .filter(|item| !item.trim().is_empty())
                })
            {
                crate::parser::merge_translation(
                    &mut candidate.lines,
                    &crate::parser::parse_lrc(translation, 0),
                    false,
                );
                candidate.has_translation = candidate
                    .lines
                    .iter()
                    .any(|line| line.translation.is_some());
            }
            if let Some(romanized) = value
                .pointer("/romalrc/lyric")
                .and_then(|item| item.as_str())
                .or_else(|| {
                    value
                        .pointer("/yromalrc/lyric")
                        .and_then(|item| item.as_str())
                })
                .filter(|item| !item.trim().is_empty())
            {
                crate::parser::merge_romaji(
                    &mut candidate.lines,
                    &crate::parser::parse_lrc(romanized, 0),
                );
            }
            candidates.push(candidate);
        }
    }
    candidates.sort_by_key(|candidate| {
        format_order
            .iter()
            .position(|format| format == &candidate.format)
            .unwrap_or(format_order.len())
    });
    Ok(candidates.into_iter().next())
}

pub fn search(
    r: &LyricsSearchRequest,
    timeout: u64,
    format_order: &[String],
) -> Result<Option<super::ProviderResult>, String> {
    let q = if let Some(artist) = r.artists.first().filter(|a| !a.trim().is_empty()) {
        format!("{} {}", r.title, artist)
    } else {
        r.title.clone()
    };
    let mut best: Option<SongCandidate> = None;
    let mut best_score = 0.35;
    for candidate in search_candidates(&q, timeout) {
        let score = matcher::score(
            r,
            &candidate.title,
            &candidate.artists,
            candidate.album.as_deref(),
            candidate.duration_ms,
        );
        if score > best_score {
            best_score = score;
            best = Some(candidate);
        }
    }
    let Some(song) = best else { return Ok(None) };
    let lyric = fetch_by_id(&song.id, r, timeout, format_order)?;
    Ok(Some(super::ProviderResult {
        candidate: lyric,
        platform_track_ids: vec![song.id],
    }))
}
