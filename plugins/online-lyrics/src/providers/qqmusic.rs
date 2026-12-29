use crate::{
    matcher,
    types::{LyricsCandidate, LyricsSearchRequest, SongCandidate},
};
use std::{
    io::Read,
    sync::mpsc,
    time::{Duration, Instant},
};

pub fn search_candidates(keyword: &str, timeout: u64) -> Vec<SongCandidate> {
    search_candidates_with(keyword, |keyword| {
        super::call_with_rebuild_bounded(timeout, |client| {
            client
                .get("https://c.y.qq.com/splcloud/fcgi-bin/smartbox_new.fcg")
                .set("Referer", "https://y.y.qq.com/")
                .query("key", keyword)
        })
        .ok()?
        .into_json::<serde_json::Value>()
        .ok()
    })
}

fn search_candidates_with<F>(keyword: &str, fetch: F) -> Vec<SongCandidate>
where
    F: FnOnce(&str) -> Option<serde_json::Value>,
{
    let Some(value) = fetch(keyword) else {
        return Vec::new();
    };
    value
        .pointer("/data/song/itemlist")
        .and_then(|items| items.as_array())
        .into_iter()
        .flatten()
        .filter_map(|song| {
            let mid = song.get("mid")?.as_str()?;
            let id = song.get("id").and_then(|item| {
                item.as_str()
                    .map(str::to_owned)
                    .or_else(|| item.as_i64().map(|number| number.to_string()))
            })?;
            Some(SongCandidate {
                platform: "qqmusic".into(),
                id,
                mid: Some(mid.to_owned()),
                accesskey: None,
                title: song
                    .get("name")
                    .and_then(|item| item.as_str())
                    .unwrap_or("")
                    .to_owned(),
                artists: song
                    .get("singer")
                    .and_then(|item| item.as_str())
                    .map(|value| vec![value.to_owned()])
                    .unwrap_or_default(),
                album: None,
                duration_ms: None,
            })
        })
        .take(10)
        .collect()
}

pub fn fetch_by_id(
    id: &str,
    mid: Option<&str>,
    r: &LyricsSearchRequest,
    timeout: u64,
    _format_order: &[String],
) -> Result<Option<LyricsCandidate>, String> {
    let mid = mid.unwrap_or(id);
    let request_timeout = timeout.clamp(100, 900);
    let id = id.to_owned();
    let mid = mid.to_owned();
    let req_for_lrc = r.clone();
    let (tx, rx) = mpsc::channel();
    let qrc_tx = tx.clone();
    let qrc_id = id.clone();
    let qrc_mid = mid.clone();
    std::thread::spawn(move || {
        let candidate = fetch_qrc(&qrc_id, &qrc_mid, request_timeout);
        let _ = qrc_tx.send((true, candidate));
    });
    let lrc_id = id.clone();
    let lrc_mid = mid.clone();
    std::thread::spawn(move || {
        let candidate = fetch_lrc(&lrc_id, &lrc_mid, &req_for_lrc, request_timeout);
        let _ = tx.send((false, candidate));
    });

    Ok(select_lyric_response(
        &rx,
        request_timeout,
        Duration::from_millis(150),
    ))
}

fn select_lyric_response(
    rx: &mpsc::Receiver<(bool, Option<LyricsCandidate>)>,
    timeout_ms: u64,
    fallback_grace: Duration,
) -> Option<LyricsCandidate> {
    // Let QRC win when it is prompt. Once a usable LRC arrives, only give an
    // unresolved QRC request a small head start before returning that fallback.
    let deadline = Instant::now() + Duration::from_millis(timeout_ms + 30);
    let mut lrc = None;
    let mut lrc_received_at = None;
    let mut qrc_done = false;
    while !qrc_done {
        let mut stop_at = deadline;
        if let Some(received_at) = lrc_received_at {
            stop_at = stop_at.min(received_at + fallback_grace);
        }
        let remaining = stop_at.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        match rx.recv_timeout(remaining) {
            Ok((true, Some(candidate))) => return Some(candidate),
            Ok((true, None)) => {
                qrc_done = true;
                if lrc.is_some() {
                    return lrc;
                }
            }
            Ok((false, candidate)) => {
                if candidate.is_some() {
                    lrc = candidate;
                    lrc_received_at.get_or_insert_with(Instant::now);
                }
            }
            Err(_) => break,
        }
    }
    if lrc.is_some() || Instant::now() >= deadline {
        return lrc;
    }
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return None;
    }
    match rx.recv_timeout(remaining) {
        Ok((false, candidate)) => candidate,
        _ => lrc,
    }
}

fn fetch_qrc(id: &str, mid: &str, timeout: u64) -> Option<LyricsCandidate> {
    let response = super::call_with_rebuild_bounded(timeout, |client| {
        client
            .get("https://c.y.qq.com/qqmusic/fcgi-bin/lyric_download.fcg")
            .set("Referer", "https://y.y.qq.com/")
            .query("version", "15")
            .query("miniversion", "82")
            .query("lrctype", "4")
            .query("musicid", id)
    })
    .ok()?;
    let mut body = String::new();
    if response.into_reader().read_to_string(&mut body).is_err() {
        return None;
    }
    let hex = cdata_field(&body, "content")?;
    let text = crate::parser::decrypt_qrc(&hex).ok()?;
    let lines = crate::parser::parse_qrc(&text);
    if lines.is_empty() {
        return None;
    }
    let mut candidate = LyricsCandidate {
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
    for (key, romaji) in [("contentts", false), ("contentroma", true)] {
        if let Some(encoded) = cdata_field(&body, key)
            && let Ok(decoded) = crate::parser::decrypt_qrc(&encoded)
        {
            let mut lines = crate::parser::parse_qrc(&decoded);
            if lines.is_empty() {
                lines = crate::parser::parse_lrc(&decoded, 0);
            }
            if romaji {
                crate::parser::merge_romaji(&mut candidate.lines, &lines);
            } else {
                crate::parser::merge_translation(&mut candidate.lines, &lines, false);
            }
        }
    }
    candidate.has_translation = candidate
        .lines
        .iter()
        .any(|line| line.translation.is_some());
    Some(candidate)
}

fn fetch_lrc(
    id: &str,
    mid: &str,
    request: &LyricsSearchRequest,
    timeout: u64,
) -> Option<LyricsCandidate> {
    let response = super::call_with_rebuild_bounded(timeout, |client| {
        client
            .get("https://c.y.qq.com/lyric/fcgi-bin/fcg_query_lyric_new.fcg")
            .set("Referer", "https://y.y.qq.com/")
            .query("songmid", mid)
            .query("format", "json")
            .query("n", "1")
    })
    .ok()?;
    let mut body = String::new();
    response.into_reader().read_to_string(&mut body).ok()?;
    let value = serde_json::from_str::<serde_json::Value>(&body).ok()?;
    let encoded = value.get("lyric")?.as_str()?.trim();
    if encoded.is_empty() {
        return None;
    }
    let text = String::from_utf8(decode64(encoded).ok()?).ok()?;
    let mut candidate = matcher::parse_candidate(request, "qqmusic", "lrc", &text)?;
    candidate.lyric_id = format!("qqmusic:{id}");
    candidate.platform_track_ids = vec![mid.to_owned(), id.to_owned()];
    candidate.attribution = Some("QQ Music".into());
    if let Some(encoded) = value
        .get("trans")
        .and_then(|item| item.as_str())
        .filter(|text| !text.trim().is_empty())
        && let Ok(bytes) = decode64(encoded)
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
    Some(candidate)
}
pub fn search(
    r: &LyricsSearchRequest,
    timeout: u64,
    format_order: &[String],
) -> Result<Option<super::ProviderResult>, String> {
    let Some(song) = super::search_best_song(r, |q| search_candidates(q, timeout)) else {
        return Ok(None);
    };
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn smartbox_candidates_do_not_trigger_the_dead_legacy_search() {
        let calls = AtomicUsize::new(0);
        let candidates = search_candidates_with("晴天 周杰伦", |_| {
            calls.fetch_add(1, Ordering::SeqCst);
            Some(serde_json::json!({
                "data": { "song": { "itemlist": [{
                    "id": 97773,
                    "mid": "0039MnYb0qxYhV",
                    "name": "晴天",
                    "singer": "周杰伦"
                }] } }
            }))
        });
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].title, "晴天");
        assert_eq!(candidates[0].artists, vec!["周杰伦"]);
    }

    #[test]
    fn valid_lrc_is_returned_after_a_short_qrc_preference_grace() {
        let (tx, rx) = mpsc::channel();
        let fallback = LyricsCandidate {
            lyric_id: "lrc".into(),
            format: "lrc".into(),
            synced: true,
            language: None,
            has_translation: false,
            source_name: "qqmusic".into(),
            attribution: None,
            license_note: None,
            lines: vec![crate::types::LyricsV1Line {
                start_ms: Some(0),
                end_ms: None,
                text: "line".into(),
                translation: None,
                romaji: None,
                is_bg: false,
                is_duet: false,
                words: None,
            }],
            platform_track_ids: Vec::new(),
        };
        tx.send((false, Some(fallback))).unwrap();
        let slow_qrc = tx.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            let _ = slow_qrc.send((true, None));
        });
        drop(tx);
        let started = Instant::now();
        let selected = select_lyric_response(&rx, 500, Duration::from_millis(20)).unwrap();
        assert_eq!(selected.format, "lrc");
        assert!(started.elapsed() < Duration::from_millis(80));
    }
}
