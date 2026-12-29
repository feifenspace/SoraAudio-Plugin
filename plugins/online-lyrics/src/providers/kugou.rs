use crate::{
    matcher, parser,
    types::{LyricsCandidate, LyricsSearchRequest, SongCandidate},
};

fn parse_lyric_candidates(v: &serde_json::Value) -> Vec<SongCandidate> {
    v.get("candidates")
        .and_then(|x| x.as_array())
        .or_else(|| v.pointer("/data/info").and_then(|x| x.as_array()))
        .into_iter()
        .flatten()
        .filter_map(|x| {
            let id = x.get("id").and_then(|v| {
                v.as_str()
                    .map(str::to_owned)
                    .or_else(|| v.as_i64().map(|n| n.to_string()))
            })?;
            let accesskey = x.get("accesskey")?.as_str()?.to_owned();
            let duration = x
                .get("duration")
                .and_then(|x| x.as_u64())
                .map(|d| if d < 10_000 { d * 1000 } else { d });
            Some(SongCandidate {
                platform: "kugou".into(),
                id,
                mid: None,
                accesskey: Some(accesskey),
                title: x
                    .get("song")
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .to_owned(),
                artists: vec![
                    x.get("singer")
                        .and_then(|x| x.as_str())
                        .unwrap_or("")
                        .to_owned(),
                ],
                album: None,
                duration_ms: duration,
            })
        })
        .take(10)
        .collect()
}

fn fetch_lyric_candidates(
    keyword: &str,
    hash: Option<&str>,
    duration_ms: Option<u64>,
    timeout: u64,
) -> Vec<SongCandidate> {
    let fetch = |with_duration: bool| -> Option<serde_json::Value> {
        super::call_with_rebuild_bounded(timeout, |client| {
            let mut req = client
                .get("https://lyrics.kugou.com/search?ver=1&man=yes&client=pc")
                .query("keyword", keyword);
            if let Some(h) = hash.filter(|h| !h.is_empty()) {
                req = req.query("hash", h);
            }
            if with_duration {
                if let Some(d) = duration_ms {
                    req = req.query("duration", &d.to_string());
                }
            }
            req
        })
        .ok()?
        .into_json()
        .ok()
    };
    let Some(mut v) = fetch(true) else {
        return Vec::new();
    };
    let mut items = parse_lyric_candidates(&v);
    if items.is_empty() && duration_ms.is_some() {
        if let Some(x) = fetch(false) {
            v = x;
            items = parse_lyric_candidates(&v);
        }
    }
    items
}

fn search_songs_v3(keyword: &str, timeout: u64) -> Vec<(String, String, Option<u64>)> {
    let Ok(resp) = super::call_with_rebuild_bounded(timeout.min(1200), |client| {
        client
            .get("http://mobilecdn.kugou.com/api/v3/search/song?format=json&page=1&pagesize=3")
            .query("keyword", keyword)
    }) else {
        return Vec::new();
    };
    let Ok(v) = resp.into_json::<serde_json::Value>() else {
        return Vec::new();
    };
    v.pointer("/data/info")
        .and_then(|x| x.as_array())
        .into_iter()
        .flatten()
        .filter_map(|item| {
            let hash = item
                .get("hash")
                .or_else(|| item.get("320hash"))
                .and_then(|x| x.as_str())
                .filter(|s| !s.is_empty())?
                .to_owned();
            let song = item
                .get("songname")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .trim();
            let singer = item
                .get("singername")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .trim();
            let kw = if singer.is_empty() {
                song.to_owned()
            } else {
                format!("{singer} {song}")
            };
            let dur = item
                .get("duration")
                .and_then(|x| x.as_u64())
                .filter(|&d| d > 0)
                .map(|d| if d < 10_000 { d * 1000 } else { d });
            Some((hash, kw, dur))
        })
        .take(2)
        .collect()
}

pub fn search_candidates(
    keyword: &str,
    duration_ms: Option<u64>,
    timeout: u64,
) -> Vec<SongCandidate> {
    let direct = fetch_lyric_candidates(keyword, None, duration_ms, timeout);
    if !direct.is_empty() {
        return direct;
    }
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for (hash, kw, song_dur) in search_songs_v3(keyword, timeout) {
        for cand in fetch_lyric_candidates(&kw, Some(&hash), song_dur.or(duration_ms), timeout) {
            if seen.insert(cand.id.clone()) {
                out.push(cand);
                if out.len() >= 10 {
                    return out;
                }
            }
        }
    }
    out
}

pub fn fetch_by_id(
    id: &str,
    accesskey: &str,
    r: &LyricsSearchRequest,
    timeout: u64,
) -> Result<Option<LyricsCandidate>, String> {
    let Ok(resp) = super::call_with_rebuild_bounded(timeout, |client| {
        client
            .get("https://lyrics.kugou.com/download?ver=1&client=pc&fmt=krc&charset=utf8")
            .query("id", id)
            .query("accesskey", accesskey)
    }) else {
        return Ok(None);
    };
    let Ok(v) = resp.into_json::<serde_json::Value>() else {
        return Ok(None);
    };
    let Some(enc) = v["content"].as_str() else {
        return Ok(None);
    };
    let Ok(bytes) = decode(enc) else {
        return Ok(None);
    };
    let (text, fmt) = if bytes.starts_with(b"krc1") {
        match parser::decrypt_krc(&bytes) {
            Ok(s) => (s, "krc"),
            Err(_) => return Ok(None),
        }
    } else {
        (String::from_utf8_lossy(&bytes).into_owned(), "lrc")
    };
    let mut cand = if fmt == "krc" {
        let lines = parser::parse_krc(&text);
        if lines.is_empty() {
            None
        } else {
            Some(LyricsCandidate {
                lyric_id: format!("kugou:{id}"),
                format: fmt.into(),
                synced: true,
                language: None,
                has_translation: lines.iter().any(|x| x.translation.is_some()),
                source_name: "kugou".into(),
                attribution: Some("Kugou Music".into()),
                license_note: None,
                lines,
                platform_track_ids: Vec::new(),
            })
        }
    } else {
        matcher::parse_candidate(r, "kugou", "lrc", &text)
    };
    if let Some(x) = cand.as_mut() {
        x.lyric_id = format!("kugou:{id}");
        x.attribution = Some("Kugou Music".into());
    }
    Ok(cand)
}

pub fn search(r: &LyricsSearchRequest, timeout: u64) -> Result<Option<LyricsCandidate>, String> {
    match super::search_best_song_for("kugou", r, &mut |q| {
        search_candidates(q, r.duration_ms, timeout.min(450))
    }) {
        Some(x) => fetch_by_id(&x.id, x.accesskey.as_deref().unwrap_or(""), r, timeout),
        None => Ok(None),
    }
}
fn decode(s: &str) -> Result<Vec<u8>, ()> {
    let mut o = Vec::new();
    let (mut a, mut n) = (0u32, 0);
    for b in s.bytes() {
        let v = match b {
            b'A'..=b'Z' => (b - b'A') as u32,
            b'a'..=b'z' => (b - b'a' + 26) as u32,
            b'0'..=b'9' => (b - b'0' + 52) as u32,
            b'+' => 62,
            b'/' => 63,
            b'=' => break,
            b' ' | b'\r' | b'\n' => continue,
            _ => return Err(()),
        };
        a = (a << 6) | v;
        n += 6;
        if n >= 8 {
            n -= 8;
            o.push((a >> n) as u8)
        }
    }
    Ok(o)
}
