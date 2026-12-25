use crate::{
    matcher, parser,
    types::{LyricsCandidate, LyricsSearchRequest},
};
pub fn search(r: &LyricsSearchRequest, timeout: u64) -> Result<Option<LyricsCandidate>, String> {
    let c = super::client(timeout.min(3500));
    let q = std::iter::once(r.title.as_str())
        .chain(r.artists.iter().map(String::as_str))
        .collect::<Vec<_>>()
        .join(" ");
    let fetch = |with_duration: bool| -> Option<serde_json::Value> {
        let mut req = c
            .get("https://lyrics.kugou.com/search?ver=1&man=yes&client=pc")
            .query("keyword", &q);
        if with_duration {
            if let Some(d) = r.duration_ms {
                req = req.query("duration", &d.to_string());
            }
        }
        req.call().ok()?.into_json().ok()
    };
    let Some(mut v) = fetch(true) else {
        return Ok(None);
    };
    let has_candidates = |v: &serde_json::Value| {
        v.get("candidates")
            .and_then(|x| x.as_array())
            .or_else(|| v.pointer("/data/info").and_then(|x| x.as_array()))
            .is_some_and(|a| !a.is_empty())
    };
    if !has_candidates(&v) && r.duration_ms.is_some() {
        if let Some(retried) = fetch(false) {
            v = retried;
        }
    }
    let Some(list) = v
        .get("candidates")
        .and_then(|x| x.as_array())
        .or_else(|| v.pointer("/data/info").and_then(|x| x.as_array()))
    else {
        return Ok(None);
    };
    let mut best: Option<(String, String)> = None;
    let mut score = 0.35;
    for x in list {
        let Some(id) = x
            .get("id")
            .and_then(|v| {
                v.as_str()
                    .map(str::to_owned)
                    .or_else(|| v.as_i64().map(|n| n.to_string()))
            })
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let Some(accesskey) = x
            .get("accesskey")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let title = x.get("song").and_then(|x| x.as_str()).unwrap_or("");
        let singers = x.get("singer").and_then(|x| x.as_str()).unwrap_or("");
        let artists = vec![singers.to_owned()];
        let dur = x
            .get("duration")
            .and_then(|x| x.as_u64())
            .map(|d| if d < 10_000 { d * 1000 } else { d });
        let sc = matcher::score(r, title, &artists, None, dur);
        if sc > score {
            score = sc;
            best = Some((id, accesskey.to_owned()));
        }
    }
    let Some((id, key)) = best else {
        return Ok(None);
    };
    let Ok(resp) = c
        .get("https://lyrics.kugou.com/download?ver=1&client=pc&fmt=krc&charset=utf8")
        .query("id", &id)
        .query("accesskey", &key)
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
            })
        }
    } else {
        matcher::parse_candidate(r, "kugou", "lrc", &text)
    };
    if let Some(x) = cand.as_mut() {
        x.attribution = Some("Kugou Music".into())
    }
    Ok(cand)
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
