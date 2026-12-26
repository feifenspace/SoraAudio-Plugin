use crate::{
    matcher,
    types::{LyricsCandidate, LyricsSearchRequest, SongCandidate},
};
use std::io::Read;

pub fn search_candidates(keyword: &str, timeout: u64) -> Vec<SongCandidate> {
    let c = super::client(timeout);
    let mut out = Vec::new();
    if let Ok(resp) = c
        .get("https://c.y.qq.com/splcloud/fcgi-bin/smartbox_new.fcg")
        .set("Referer", "https://y.y.qq.com/")
        .query("key", keyword)
        .call()
    {
        if let Ok(v) = resp.into_json::<serde_json::Value>() {
            for s in v
                .pointer("/data/song/itemlist")
                .and_then(|x| x.as_array())
                .into_iter()
                .flatten()
            {
                let Some(mid) = s.get("mid").and_then(|x| x.as_str()) else {
                    continue;
                };
                let Some(id) = s.get("id").and_then(|x| {
                    x.as_str()
                        .map(str::to_owned)
                        .or_else(|| x.as_i64().map(|n| n.to_string()))
                }) else {
                    continue;
                };
                out.push(SongCandidate {
                    platform: "qqmusic".into(),
                    id,
                    mid: Some(mid.to_owned()),
                    accesskey: None,
                    title: s
                        .get("name")
                        .and_then(|x| x.as_str())
                        .unwrap_or("")
                        .to_owned(),
                    artists: s
                        .get("singer")
                        .and_then(|x| x.as_str())
                        .map(|x| vec![x.to_owned()])
                        .unwrap_or_default(),
                    album: None,
                    duration_ms: None,
                });
            }
        }
    }
    if out.len() < 3 {
        if let Ok(resp) = c
            .get("https://c.y.qq.com/soso/fcgi-bin/client_search_cp")
            .set("Referer", "https://y.y.qq.com/")
            .query("w", keyword)
            .query("format", "json")
            .query("p", "1")
            .query("n", "10")
            .call()
        {
            if let Ok(v) = resp.into_json::<serde_json::Value>() {
                for s in v
                    .pointer("/data/song/list")
                    .and_then(|x| x.as_array())
                    .into_iter()
                    .flatten()
                {
                    let (Some(mid), Some(id)) = (
                        s.get("songmid").and_then(|x| x.as_str()),
                        s.get("songid").and_then(|x| x.as_i64()),
                    ) else {
                        continue;
                    };
                    out.push(SongCandidate {
                        platform: "qqmusic".into(),
                        id: id.to_string(),
                        mid: Some(mid.to_owned()),
                        accesskey: None,
                        title: s
                            .get("songname")
                            .and_then(|x| x.as_str())
                            .unwrap_or("")
                            .to_owned(),
                        artists: s
                            .get("singer")
                            .and_then(|x| x.as_array())
                            .into_iter()
                            .flatten()
                            .filter_map(|x| x.get("name")?.as_str().map(str::to_owned))
                            .collect(),
                        album: s
                            .get("albumname")
                            .and_then(|x| x.as_str())
                            .map(str::to_owned),
                        duration_ms: s.get("interval").and_then(|x| x.as_u64()).map(|x| x * 1000),
                    });
                }
            }
        }
    }
    out.truncate(10);
    out
}

pub fn fetch_by_id(
    id: &str,
    mid: Option<&str>,
    r: &LyricsSearchRequest,
    timeout: u64,
    format_order: &[String],
) -> Result<Option<LyricsCandidate>, String> {
    let c = super::client(timeout);
    let mid = mid.unwrap_or(id);
    let mut candidates = Vec::new();
    if let Ok(resp) = c
        .get("https://c.y.qq.com/qqmusic/fcgi-bin/lyric_download.fcg")
        .set("Referer", "https://y.y.qq.com/")
        .query("version", "15")
        .query("miniversion", "82")
        .query("lrctype", "4")
        .query("musicid", id)
        .call()
    {
        let mut body = String::new();
        if resp.into_reader().read_to_string(&mut body).is_ok() {
            if let Some(hex) = cdata_field(&body, "content") {
                if let Ok(text) = crate::parser::decrypt_qrc(&hex) {
                    let lines = crate::parser::parse_qrc(&text);
                    if !lines.is_empty() {
                        let mut cand = LyricsCandidate {
                            lyric_id: format!("qqmusic:{id}"),
                            format: "qrc".into(),
                            synced: true,
                            language: None,
                            has_translation: false,
                            source_name: "qqmusic".into(),
                            attribution: Some("QQ Music".into()),
                            license_note: None,
                            lines,
                            platform_track_ids: vec![mid.to_owned(), id.to_owned()],
                        };
                        for (key, roma) in [("contentts", false), ("contentroma", true)] {
                            if let Some(enc) = cdata_field(&body, key) {
                                if let Ok(t) = crate::parser::decrypt_qrc(&enc) {
                                    let mut ls = crate::parser::parse_qrc(&t);
                                    if ls.is_empty() {
                                        ls = crate::parser::parse_lrc(&t, 0)
                                    }
                                    if roma {
                                        crate::parser::merge_romaji(&mut cand.lines, &ls)
                                    } else {
                                        crate::parser::merge_translation(
                                            &mut cand.lines,
                                            &ls,
                                            false,
                                        )
                                    }
                                }
                            }
                        }
                        cand.has_translation = cand.lines.iter().any(|x| x.translation.is_some());
                        candidates.push(cand);
                    }
                }
            }
        }
    }
    if let Ok(resp) = c
        .get("https://c.y.qq.com/lyric/fcgi-bin/fcg_query_lyric_new.fcg")
        .set("Referer", "https://y.y.qq.com/")
        .query("songmid", mid)
        .query("format", "json")
        .query("n", "1")
        .call()
    {
        let mut body = String::new();
        if resp.into_reader().read_to_string(&mut body).is_ok()
            && let Ok(value) = serde_json::from_str::<serde_json::Value>(&body)
            && let Some(encoded) = value
                .get("lyric")
                .and_then(|item| item.as_str())
                .filter(|text| !text.trim().is_empty())
            && let Ok(raw) = decode64(encoded)
            && let Ok(text) = String::from_utf8(raw)
            && let Some(mut candidate) = matcher::parse_candidate(r, "qqmusic", "lrc", &text)
        {
            candidate.lyric_id = format!("qqmusic:{id}");
            candidate.platform_track_ids = vec![mid.to_owned(), id.to_owned()];
            candidate.attribution = Some("QQ Music".into());
            if let Some(encoded_translation) = value
                .get("trans")
                .and_then(|item| item.as_str())
                .filter(|text| !text.trim().is_empty())
                && let Ok(bytes) = decode64(encoded_translation)
                && let Ok(translation) = String::from_utf8(bytes)
            {
                crate::parser::merge_translation(
                    &mut candidate.lines,
                    &crate::parser::parse_lrc(&translation, 0),
                    false,
                );
                candidate.has_translation = candidate
                    .lines
                    .iter()
                    .any(|line| line.translation.is_some());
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
    let q = if let Some(a) = r.artists.first().filter(|a| !a.trim().is_empty()) {
        format!("{} {}", r.title, a)
    } else {
        r.title.clone()
    };
    let mut best = None;
    let mut score = 0.35;
    for x in search_candidates(&q, timeout) {
        let sc = matcher::score(r, &x.title, &x.artists, x.album.as_deref(), x.duration_ms);
        if sc > score {
            score = sc;
            best = Some(x)
        }
    }
    let Some(song) = best else { return Ok(None) };
    let mut ids = Vec::new();
    if let Some(mid) = song.mid.as_ref() {
        ids.push(mid.clone());
    }
    if !ids.contains(&song.id) {
        ids.push(song.id.clone());
    }
    let lyric = fetch_by_id(&song.id, song.mid.as_deref(), r, timeout, format_order)?;
    Ok(Some(super::ProviderResult {
        candidate: lyric,
        platform_track_ids: ids,
    }))
}
fn decode64(s: &str) -> Result<Vec<u8>, ()> {
    let mut out = Vec::new();
    let (mut acc, mut bits) = (0u32, 0);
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
            out.push((acc >> bits) as u8)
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
