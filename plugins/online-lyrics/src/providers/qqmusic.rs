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
    let mut best_mid: Option<(String, Option<String>)> = None;
    let mut best_score = 0.35;
    if let Ok(resp) = c
        .get("https://c.y.qq.com/splcloud/fcgi-bin/smartbox_new.fcg")
        .set("Referer", "https://y.qq.com/")
        .query("key", &q)
        .call()
    {
        if let Ok(v) = resp.into_json::<serde_json::Value>() {
            for song in v
                .pointer("/data/song/itemlist")
                .and_then(|x| x.as_array())
                .into_iter()
                .flatten()
            {
                let Some(mid) = song.get("mid").and_then(|x| x.as_str()) else {
                    continue;
                };
                let title = song.get("name").and_then(|x| x.as_str()).unwrap_or("");
                let artists: Vec<String> = song
                    .get("singer")
                    .and_then(|x| x.as_str())
                    .map(|s| vec![s.to_owned()])
                    .unwrap_or_default();
                let score = matcher::score(r, title, &artists, None, None);
                if score > best_score {
                    best_score = score;
                    let sid = song
                        .get("id")
                        .and_then(|x| x.as_str().map(str::to_owned).or_else(|| x.as_i64().map(|n| n.to_string())));
                    best_mid = Some((mid.to_owned(), sid));
                }
            }
        }
    }
    if best_mid.is_none() {
        if let Ok(resp) = c
            .get("https://c.y.qq.com/soso/fcgi-bin/client_search_cp")
            .set("Referer", "https://y.qq.com/")
            .query("w", &q)
            .query("format", "json")
            .query("p", "1")
            .query("n", "10")
            .call()
        {
            if let Ok(v) = resp.into_json::<serde_json::Value>() {
                for song in v
                    .pointer("/data/song/list")
                    .and_then(|x| x.as_array())
                    .into_iter()
                    .flatten()
                {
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
                        let sid = song.get("songid").and_then(|x| x.as_i64()).map(|n| n.to_string());
                        best_mid = Some((mid.to_owned(), sid));
                    }
                }
            }
        }
    }
    let Some((mid, songid)) = best_mid else {
        return Ok(None);
    };
    let mid = mid.as_str();
    let musicid = songid.unwrap_or_else(|| mid.to_owned());
    if let Ok(resp) = c
        .get("https://c.y.qq.com/qqmusic/fcgi-bin/lyric_download.fcg")
        .set("Referer", "https://y.qq.com/")
        .query("version", "15")
        .query("miniversion", "82")
        .query("lrctype", "4")
        .query("musicid", &musicid)
        .call()
    {
        let mut body = String::new();
        if resp.into_reader().read_to_string(&mut body).is_ok() {
            if let Some(hex) = cdata_field(&body, "content") {
                if let Ok(text) = crate::parser::decrypt_qrc(&hex) {
                    let lines = crate::parser::parse_qrc(&text);
                    if !lines.is_empty() {
                        let mut cand = LyricsCandidate {
                            lyric_id: format!("qqmusic:{mid}"),
                            format: "qrc".into(),
                            synced: true,
                            language: None,
                            has_translation: false,
                            source_name: "qqmusic".into(),
                            attribution: Some("QQ Music".into()),
                            license_note: None,
                            lines,
                        };
                        for (key, romaji) in [("contentts", false), ("contentroma", true)] {
                            if let Some(enc) = cdata_field(&body, key) {
                                if let Ok(t) = crate::parser::decrypt_qrc(&enc) {
                                    let mut lines = crate::parser::parse_qrc(&t);
                                    if lines.is_empty() {
                                        lines = crate::parser::parse_lrc(&t, 0);
                                    }
                                    if romaji {
                                        crate::parser::merge_romaji(&mut cand.lines, &lines);
                                    } else {
                                        crate::parser::merge_translation(
                                            &mut cand.lines,
                                            &lines,
                                            false,
                                        );
                                    }
                                }
                            }
                        }
                        cand.has_translation = cand.lines.iter().any(|x| x.translation.is_some());
                        return Ok(Some(cand));
                    }
                }
            }
        }
    }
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
fn cdata_field(xml: &str, name: &str) -> Option<String> {
    let start = xml
        .find(&format!("<{name} "))
        .or_else(|| xml.find(&format!("<{name}>")))?;
    let rest = &xml[start..];
    let cdata = rest.find("<![CDATA[")? + 9;
    let end = rest[cdata..].find("]]>")?;
    Some(rest[cdata..cdata + end].trim().to_owned())
}
