use crate::{
    matcher,
    types::{LyricsCandidate, LyricsSearchRequest},
};
use std::io::Read;
pub fn search(r: &LyricsSearchRequest, timeout: u64) -> Result<Option<LyricsCandidate>, String> {
    let c = super::client(timeout);
    let q = if let Some(artist) = r.artists.first().filter(|a| !a.trim().is_empty()) {
        format!("{} {}", r.title, artist)
    } else {
        r.title.clone()
    };
    let Ok(resp) = c
        .get("https://c.y.qq.com/soso/fcgi-bin/client_search_cp")
        .set("Referer", "https://y.qq.com/")
        .query("w", &q)
        .query("format", "json")
        .query("p", "1")
        .query("n", "10")
        .call()
    else {
        return Ok(None);
    };
    let Ok(v) = resp.into_json::<serde_json::Value>() else {
        return Ok(None);
    };
    let Some(songs) = v.pointer("/data/song/list").and_then(|x| x.as_array()) else {
        return Ok(None);
    };
    let mut best_mid: Option<&str> = None;
    let mut best_score = 0.35;
    for song in songs {
        let Some(mid) = song.get("songmid").and_then(|x| x.as_str()) else {
            continue;
        };
        let title = song.get("songname").and_then(|x| x.as_str()).unwrap_or("");
        let artists: Vec<String> = song
            .get("singer")
            .and_then(|x| x.as_array())
            .into_iter()
            .flatten()
            .filter_map(|x| x.get("name")?.as_str().map(str::to_owned))
            .collect();
        let album = song.get("albumname").and_then(|x| x.as_str());
        let duration = song
            .get("interval")
            .and_then(|x| x.as_u64())
            .map(|sec| sec * 1000);
        let score = matcher::score(r, title, &artists, album, duration);
        if score > best_score {
            best_score = score;
            best_mid = Some(mid);
        }
    }
    let Some(mid) = best_mid else {
        return Ok(None);
    };
    let Ok(resp) = c
        .get("https://c.y.qq.com/lyric/fcgi-bin/fcg_query_lyric_new.fcg")
        .set("Referer", "https://y.qq.com/")
        .query("songmid", mid)
        .query("format", "json")
        .query("n", "1")
        .call()
    else {
        return Ok(None);
    };
    let mut body = String::new();
    if resp.into_reader().read_to_string(&mut body).is_err() {
        return Ok(None);
    }
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&body) else {
        return Ok(None);
    };
    let Some(encoded) = v
        .get("lyric")
        .and_then(|x| x.as_str())
        .filter(|s| !s.trim().is_empty())
    else {
        return Ok(None);
    };
    let Ok(raw) = decode64(encoded) else {
        return Ok(None);
    };
    let Ok(text) = String::from_utf8(raw) else {
        return Ok(None);
    };
    let mut candidate = matcher::parse_candidate(r, "qqmusic", "lrc", &text);
    if let Some(cand) = candidate.as_mut() {
        cand.attribution = Some("QQ Music".into());
        if let Some(encoded) = v
            .get("trans")
            .and_then(|x| x.as_str())
            .filter(|s| !s.trim().is_empty())
        {
            if let Ok(raw) = decode64(encoded) {
                if let Ok(trans) = String::from_utf8(raw) {
                    let lines = crate::parser::parse_lrc(&trans, 0);
                    crate::parser::merge_translation(&mut cand.lines, &lines, false);
                    cand.has_translation = cand.lines.iter().any(|line| line.translation.is_some());
                }
            }
        }
    }
    Ok(candidate)
}
fn decode64(s: &str) -> Result<Vec<u8>, ()> {
    let mut out = Vec::new();
    let mut acc = 0u32;
    let mut bits = 0;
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
        acc = (acc << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    Ok(out)
}
