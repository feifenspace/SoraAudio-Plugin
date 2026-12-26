use crate::{
    matcher, parser,
    types::{LyricsCandidate, LyricsSearchRequest, SongCandidate},
};

pub fn search_candidates(
    keyword: &str,
    duration_ms: Option<u64>,
    timeout: u64,
) -> Vec<SongCandidate> {
    let c = super::client(timeout);
    let fetch = |with_duration: bool| -> Option<serde_json::Value> {
        let mut req = c
            .get("https://lyrics.kugou.com/search?ver=1&man=yes&client=pc")
            .query("keyword", keyword);
        if with_duration {
            if let Some(d) = duration_ms {
                req = req.query("duration", &d.to_string());
            }
        }
        req.call().ok()?.into_json().ok()
    };
    let Some(mut v) = fetch(true) else {
        return Vec::new();
    };
    let has = |v: &serde_json::Value| {
        v.get("candidates")
            .and_then(|x| x.as_array())
            .or_else(|| v.pointer("/data/info").and_then(|x| x.as_array()))
            .is_some_and(|a| !a.is_empty())
    };
    if !has(&v) && duration_ms.is_some() {
        if let Some(x) = fetch(false) {
            v = x;
        }
    }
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

pub fn fetch_by_id(
    id: &str,
    accesskey: &str,
    r: &LyricsSearchRequest,
    timeout: u64,
) -> Result<Option<LyricsCandidate>, String> {
    let Ok(resp) = super::client(timeout)
        .get("https://lyrics.kugou.com/download?ver=1&client=pc&fmt=krc&charset=utf8")
        .query("id", id)
        .query("accesskey", accesskey)
        .call()
    else {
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
    let q = std::iter::once(r.title.as_str())
        .chain(r.artists.iter().map(String::as_str))
        .collect::<Vec<_>>()
        .join(" ");
    let mut best = None;
    let mut score = 0.35;
    for x in search_candidates(&q, r.duration_ms, timeout) {
        let sc = matcher::score(r, &x.title, &x.artists, x.album.as_deref(), x.duration_ms);
        if sc > score {
            score = sc;
            best = Some(x);
        }
    }
    match best {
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
