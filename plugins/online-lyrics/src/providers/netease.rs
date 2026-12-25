use crate::{
    matcher,
    types::{LyricsCandidate, LyricsSearchRequest},
};
pub fn search(r: &LyricsSearchRequest, timeout: u64) -> Result<Option<LyricsCandidate>, String> {
    let c = super::client(timeout);
    let q = if let Some(artist) = r.artists.first().filter(|a| !a.trim().is_empty()) {
        format!("{} {}", r.title, artist)
    } else {
        r.title.clone()
    };
    let Ok(resp) = c
        .get("https://music.163.com/api/search/get/web")
        .set("Referer", "https://music.163.com/")
        .set(
            "User-Agent",
            "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 Chrome/120.0.0.0 Safari/537.36",
        )
        .query("s", &q)
        .query("type", "1")
        .query("limit", "10")
        .call()
    else {
        return Ok(None);
    };
    let Ok(v) = resp.into_json::<serde_json::Value>() else {
        return Ok(None);
    };
    let Some(songs) = v.pointer("/result/songs").and_then(|x| x.as_array()) else {
        return Ok(None);
    };
    let mut best = None;
    let mut best_score = 0.35;
    for song in songs {
        let Some(id) = song.get("id").and_then(|x| x.as_i64()) else {
            continue;
        };
        let title = song.get("name").and_then(|x| x.as_str()).unwrap_or("");
        let artists: Vec<String> = song
            .get("artists")
            .and_then(|x| x.as_array())
            .into_iter()
            .flatten()
            .filter_map(|x| x.get("name")?.as_str().map(str::to_owned))
            .collect();
        let album = song.pointer("/album/name").and_then(|x| x.as_str());
        let duration = song.get("duration").and_then(|x| x.as_u64());
        let score = matcher::score(r, title, &artists, album, duration);
        if score > best_score {
            best_score = score;
            best = Some(id)
        }
    }
    let Some(id) = best else { return Ok(None) };
    let Ok(resp) = c
        .get("https://music.163.com/api/song/lyric")
        .set("Referer", "https://music.163.com/")
        .set(
            "User-Agent",
            "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 Chrome/120.0.0.0 Safari/537.36",
        )
        .query("id", &id.to_string())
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
    let Ok(v) = resp.into_json::<serde_json::Value>() else {
        return Ok(None);
    };
    let y = v
        .pointer("/yrc/lyric")
        .and_then(|x| x.as_str())
        .filter(|s| !s.trim().is_empty());
    let l = v
        .pointer("/lrc/lyric")
        .and_then(|x| x.as_str())
        .filter(|s| !s.trim().is_empty());
    let Some((s, f)) = y.map(|x| (x, "yrc")).or_else(|| l.map(|x| (x, "lrc"))) else {
        return Ok(None);
    };
    let mut candidate = matcher::parse_candidate(r, "netease", f, s);
    if let Some(cand) = candidate.as_mut() {
        cand.attribution = Some("NetEase Cloud Music".into());
        if let Some(t) = v
            .pointer("/tlyric/lyric")
            .and_then(|x| x.as_str())
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                v.pointer("/ytlrc/lyric")
                    .and_then(|x| x.as_str())
                    .filter(|s| !s.trim().is_empty())
            })
        {
            let tr = crate::parser::parse_lrc(t, 0);
            crate::parser::merge_translation(&mut cand.lines, &tr, false);
            cand.has_translation = cand.lines.iter().any(|l| l.translation.is_some());
        }
        if let Some(t) = v
            .pointer("/romalrc/lyric")
            .and_then(|x| x.as_str())
            .or_else(|| v.pointer("/yromalrc/lyric").and_then(|x| x.as_str()))
            .filter(|s| !s.trim().is_empty())
        {
            crate::parser::merge_romaji(&mut cand.lines, &crate::parser::parse_lrc(t, 0));
        }
    }
    Ok(candidate)
}
