use crate::types::LyricsV1Line;
use serde_json::{Value, json};
use std::io::Read;

fn parse_frac_ms(frac: &str) -> Option<u64> {
    if frac.is_empty() {
        return Some(0);
    }
    let digits: String = frac.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        return Some(0);
    }
    match digits.len() {
        1 => digits.parse::<u64>().ok()?.checked_mul(100),
        2 => digits.parse::<u64>().ok()?.checked_mul(10),
        _ => digits[..3].parse::<u64>().ok(),
    }
}

fn parse_seconds(s: &str) -> Option<u64> {
    let s = s.trim().trim_end_matches('s');
    let (whole, frac) = s.split_once('.').unwrap_or((s, ""));
    let sec: u64 = whole.parse().ok()?;
    let ms = parse_frac_ms(frac)?;
    sec.checked_mul(1000)?.checked_add(ms)
}

fn parse_lrc_stamp(s: &str) -> Option<u64> {
    let s = s.trim();
    let parts: Vec<&str> = s.split(':').collect();
    match parts.len() {
        2 => {
            let mins: u64 = parts[0].parse().ok()?;
            let secs = parse_seconds(parts[1])?;
            mins.checked_mul(60_000)?.checked_add(secs)
        }
        3 => {
            // LRC colon-separated centiseconds/ms: [mm:ss:xx]
            let mins: u64 = parts[0].parse().ok()?;
            let sec: u64 = parts[1].parse().ok()?;
            let ms = parse_frac_ms(parts[2])?;
            mins.checked_mul(60_000)?
                .checked_add(sec.checked_mul(1000)?)?
                .checked_add(ms)
        }
        _ => None,
    }
}

fn parse_ttml_stamp(s: &str) -> Option<u64> {
    let s = s.trim();
    let parts: Vec<&str> = s.split(':').collect();
    match parts.len() {
        1 => parse_seconds(parts[0]),
        2 => {
            let mins: u64 = parts[0].parse().ok()?;
            let secs = parse_seconds(parts[1])?;
            mins.checked_mul(60_000)?.checked_add(secs)
        }
        3 => {
            // TTML clock-time: hh:mm:ss.mmm
            let hours: u64 = parts[0].parse().ok()?;
            let mins: u64 = parts[1].parse().ok()?;
            let secs = parse_seconds(parts[2])?;
            hours
                .checked_mul(3_600_000)?
                .checked_add(mins.checked_mul(60_000)?)?
                .checked_add(secs)
        }
        _ => None,
    }
}

pub fn parse_lrc(input: &str, offset_ms: i64) -> Vec<LyricsV1Line> {
    let mut offset = offset_ms;
    let mut out = Vec::new();
    for raw in input.lines() {
        let line = raw.trim();
        if let Some(v) = line
            .strip_prefix("[offset:")
            .and_then(|x| x.strip_suffix(']'))
        {
            if let Ok(n) = v.parse() {
                offset = n;
            }
            continue;
        }
        let mut rest = line;
        let mut times = Vec::new();
        while rest.starts_with('[') {
            if let Some(end) = rest.find(']') {
                let tag = &rest[1..end];
                if let Some(t) = parse_lrc_stamp(tag) {
                    times.push(t);
                }
                rest = &rest[end + 1..];
            } else {
                break;
            }
        }
        if times.is_empty() || rest.trim().is_empty() {
            continue;
        }
        if rest.starts_with("[ti:")
            || rest.starts_with("[ar:")
            || rest.starts_with("[al:")
            || rest.starts_with("[by:")
        {
            continue;
        }
        for t in times {
            out.push(LyricsV1Line {
                start_ms: Some((t as i64 + offset).max(0) as u64),
                end_ms: None,
                text: unescape_xml(rest.trim()),
                translation: None,
                romaji: None,
                is_bg: false,
                is_duet: false,
                words: None,
            });
        }
    }
    out.sort_by_key(|l| l.start_ms);
    for i in 0..out.len().saturating_sub(1) {
        out[i].end_ms = out[i + 1].start_ms;
    }
    out
}

fn unescape_xml(s: &str) -> String {
    s.replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&#39;", "'")
        .replace("&#10;", "\n")
        .replace("&#13;", "\r")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
}

pub fn merge_translation(base: &mut [LyricsV1Line], translation: &[LyricsV1Line], inline: bool) {
    for line in base {
        if let Some(t) = translation
            .iter()
            .find(|t| t.start_ms.unwrap_or(0).abs_diff(line.start_ms.unwrap_or(0)) <= 150)
        {
            if inline {
                line.text.push('\n');
                line.text.push_str(&t.text);
            } else {
                line.translation = Some(t.text.clone());
            }
        }
    }
}

pub fn parse_yrc(input: &str) -> Vec<LyricsV1Line> {
    let mut out = Vec::new();
    for raw in input.lines() {
        let Some(close) = raw.find(']') else { continue };
        let Some((start, dur)) = raw[1..close].split_once(',') else {
            continue;
        };
        let (Ok(start), Ok(dur)) = (start.parse::<u64>(), dur.parse::<u64>()) else {
            continue;
        };
        let body = &raw[close + 1..];
        let mut words = Vec::new();
        let mut text = String::new();
        let mut cursor = body;
        while let Some(open) = cursor.find('(') {
            text.push_str(&cursor[..open]);
            cursor = &cursor[open + 1..];
            let Some(end) = cursor.find(')') else { break };
            let spec = &cursor[..end];
            cursor = &cursor[end + 1..];
            let mut nums = spec.split(',');
            let (Some(a), Some(d)) = (nums.next(), nums.next()) else {
                continue;
            };
            let (Ok(a), Ok(d)) = (a.parse::<u64>(), d.parse::<u64>()) else {
                continue;
            };
            let stop = cursor.find('(').unwrap_or(cursor.len());
            let word = &cursor[..stop];
            text.push_str(word);
            words.push(json!({"start_ms":a,"end_ms":a+d,"text":word}));
            cursor = &cursor[stop..];
        }
        text.push_str(cursor);
        let text = if out.is_empty() {
            text.trim_start().to_owned()
        } else {
            text
        };
        out.push(LyricsV1Line {
            start_ms: Some(start),
            end_ms: Some(start + dur),
            text: text.trim().to_owned(),
            translation: None,
            romaji: None,
            is_bg: false,
            is_duet: false,
            words: Some(Value::Array(words)),
        });
    }
    out.sort_by_key(|l| l.start_ms);
    out
}

pub fn parse_ttml(input: &str) -> Vec<LyricsV1Line> {
    let mut out = Vec::new();
    let mut rest = input;
    while let Some(p) = rest.find("<p") {
        rest = &rest[p..];
        let Some(gt) = rest.find('>') else { break };
        let tag = &rest[..gt + 1];
        let Some(end) = rest[gt + 1..].find("</p>") else {
            break;
        };
        let content = &rest[gt + 1..gt + 1 + end];
        let begin = attr(tag, "begin").and_then(parse_ttml_stamp);
        let finish = attr(tag, "end").and_then(parse_ttml_stamp);
        let mut text = String::new();
        let mut trans = None;
        let mut roman = None;
        let mut bg = None;
        let mut words = Vec::new();
        let mut bg_words = Vec::new();
        let mut c = content;
        while let Some(s) = c.find('<') {
            text.push_str(&c[..s]);
            c = &c[s..];
            let Some(g) = c.find('>') else { break };
            let span = &c[..g + 1];
            let inner = &c[g + 1..];
            let close = find_matching_span_end(inner).unwrap_or(inner.len());
            let raw = &inner[..close];
            let val = strip_tags(raw).trim().to_owned();
            if span.contains("x-translation") {
                trans = Some(val);
            } else if span.contains("x-roman") {
                roman = Some(val);
            } else if span.contains("x-bg") {
                bg = Some(val);
                let mut nested = raw;
                while let Some(n) = nested.find("<span") {
                    nested = &nested[n..];
                    let Some(ng) = nested.find('>') else { break };
                    let ntag = &nested[..ng + 1];
                    let Some(nend) = nested[ng + 1..].find("</span>") else {
                        break;
                    };
                    let ntext = strip_tags(&nested[ng + 1..ng + 1 + nend]).trim().to_owned();
                    if !ntext.is_empty() {
                        if let (Some(st), Some(en)) = (
                            attr(ntag, "begin").and_then(parse_ttml_stamp),
                            attr(ntag, "end").and_then(parse_ttml_stamp),
                        ) {
                            bg_words.push(json!({"start_ms":st,"end_ms":en,"text":ntext}));
                        }
                    }
                    nested = &nested[ng + 1 + nend + 7..];
                }
            } else if !val.is_empty() {
                text.push_str(&val);
                if let Some(st) = attr(span, "begin").and_then(parse_ttml_stamp) {
                    let en = attr(span, "end").and_then(parse_ttml_stamp).unwrap_or(st);
                    words.push(json!({"start_ms":st,"end_ms":en,"text":val}));
                }
            }
            c = if close < inner.len() {
                &inner[close + 7..]
            } else {
                ""
            };
        }
        text.push_str(&strip_tags(c));
        if !text.trim().is_empty() {
            out.push(LyricsV1Line {
                start_ms: begin,
                end_ms: finish,
                text: text.trim().to_owned(),
                translation: trans,
                romaji: None,
                is_bg: false,
                is_duet: attr(tag, "agent").is_some_and(|a| a != "v1"),
                words: if words.is_empty() {
                    None
                } else {
                    Some(Value::Array(words))
                },
            });
            if let Some(line) = out.last_mut() {
                line.romaji = roman;
            }
            if let Some(background) = bg {
                if !background.is_empty() {
                    out.push(LyricsV1Line {
                        start_ms: begin,
                        end_ms: finish,
                        text: background,
                        translation: None,
                        romaji: None,
                        is_bg: true,
                        is_duet: attr(tag, "agent").is_some_and(|a| a != "v1"),
                        words: if bg_words.is_empty() {
                            None
                        } else {
                            Some(Value::Array(bg_words))
                        },
                    });
                }
            }
        }
        rest = &rest[gt + 1 + end + 4..];
    }
    out
}
fn attr<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let needle = format!("{name}=\"");
    let i = tag.find(&needle)? + needle.len();
    Some(&tag[i..tag[i..].find('"')? + i])
}
fn find_matching_span_end(s: &str) -> Option<usize> {
    let mut depth = 1usize;
    let mut pos = 0usize;
    while let Some(rel) = s[pos..].find('<') {
        let open = pos + rel;
        let end = s[open..].find('>')? + open + 1;
        let tag = &s[open..end];
        if tag.starts_with("</span") {
            depth -= 1;
            if depth == 0 {
                return Some(open);
            }
        } else if tag.starts_with("<span") && !tag.ends_with("/>") {
            depth += 1;
        }
        pos = end;
    }
    None
}
fn strip_tags(s: &str) -> String {
    let mut o = String::new();
    let mut inside = false;
    for c in s.chars() {
        match c {
            '<' => inside = true,
            '>' => inside = false,
            _ if !inside => o.push(c),
            _ => (),
        }
    }
    o.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn lrc_multi_offset_merge() {
        let mut a = parse_lrc("[offset:+100]\n[00:12.34][01:23.45]chorus", 0);
        assert_eq!(a.len(), 2);
        assert_eq!(a[0].start_ms, Some(12440));
        merge_translation(&mut a, &parse_lrc("[00:12.34]歌詞", 0), false);
        assert_eq!(a[0].translation.as_deref(), Some("歌詞"));
    }
    #[test]
    fn yrc_words() {
        let x = parse_yrc("[1000,2000](1000,500,0)Hi (1500,500,0)there");
        assert_eq!(x[0].end_ms, Some(3000));
        assert_eq!(x[0].words.as_ref().unwrap().as_array().unwrap().len(), 2);
    }
    #[test]
    fn qrc_xml_and_word_times() {
        let x =
            parse_qrc("<Lyric_1 LyricContent=\"[12340,3450]晴(12340,400)天(12740,500)&amp;\" />");
        assert_eq!(x[0].text, "晴天&");
        assert_eq!(x[0].words.as_ref().unwrap()[0]["start_ms"], 12340);
        assert_eq!(x[0].words.as_ref().unwrap()[1]["end_ms"], 13240);
        assert_eq!(
            parse_qrc("<Lyric_1 LyricContent=\"[1,2]plain text\" />")[0].words,
            None
        );
        assert_eq!(
            parse_qrc("<Lyric_1 LyricContent=\"[1,2]a&quot;b&apos;c &amp; &lt; &gt;\" />")[0].text,
            "a\"b'c & < >"
        );
    }
    #[test]
    fn ttml_roman_bg_duet() {
        let x = parse_ttml(
            "<p begin=\"1s\" end=\"2s\" ttm:agent=\"v2\">main<span ttm:role=\"x-roman\">mai-n</span><span ttm:role=\"x-bg\">ah</span></p>",
        );
        assert_eq!(x.len(), 2);
        assert_eq!(x[0].romaji.as_deref(), Some("mai-n"));
        assert!(x[0].is_duet);
        assert!(x[1].is_bg);
    }
    #[test]
    fn ttml_spans() {
        let x = parse_ttml(
            "<p begin=\"00:01.000\" end=\"00:02.000\">Hi<span begin=\"00:01.1\" end=\"00:01.5\">there</span><span ttm:role=\"x-translation\">嗨</span></p>",
        );
        assert_eq!(x[0].start_ms, Some(1000));
        assert_eq!(x[0].translation.as_deref(), Some("嗨"));
    }
    #[test]
    fn lrc_unescapes_entities() {
        assert_eq!(
            parse_lrc("[00:01.00]don&apos;t &quot;stop&quot; &amp; go &#39;", 0)[0].text,
            "don't \"stop\" & go '"
        );
    }
    #[test]
    fn ttml_nested_background_span_keeps_all_words() {
        let lines = parse_ttml(
            "<p begin=\"1s\" end=\"3s\">main<span ttm:role=\"x-bg\"><span begin=\"1s\" end=\"1.5s\">oh</span> <span begin=\"2s\" end=\"2.5s\">yeah</span></span></p>",
        );
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[1].text, "oh yeah");
        assert_eq!(
            lines[1].words.as_ref().unwrap().as_array().unwrap().len(),
            2
        );
    }
    #[test]
    fn krc_empty_word_and_blank_language_rows_are_none() {
        let language = "[language:eyJjb250ZW50IjpbeyJ0eXBlIjoxLCJseXJpY0NvbnRlbnQiOltbIiAgIl1dfSx7InR5cGUiOjAsImx5cmljQ29udGVudCI6W1siIl1dfV19XQ==]";
        let lines = parse_krc(&format!("{language}\n[100,200]plain"));
        assert_eq!(lines[0].words, None);
        assert_eq!(lines[0].translation, None);
        assert_eq!(lines[0].romaji, None);
    }
    #[test]
    fn decrypt_krc_strips_bom() {
        use std::io::Write;
        let mut encoder =
            flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        encoder
            .write_all("\u{feff}[100,200]plain".as_bytes())
            .unwrap();
        let compressed = encoder.finish().unwrap();
        let key: [u8; 16] = [
            64, 71, 97, 119, 94, 50, 116, 71, 81, 54, 49, 45, 206, 210, 110, 105,
        ];
        let mut data = b"krc1".to_vec();
        data.extend(
            compressed
                .iter()
                .enumerate()
                .map(|(i, byte)| byte ^ key[i % key.len()]),
        );
        let plain = decrypt_krc(&data).unwrap();
        assert_eq!(plain, "[100,200]plain");
        let line = parse_krc(&plain).remove(0);
        assert_eq!(line.words, None);
    }
    #[test]
    fn lrc_colon_centiseconds_and_ttml_hms_and_seconds() {
        let lrc = parse_lrc("[01:23:45]colon line", 0);
        assert_eq!(lrc[0].start_ms, Some(83_450));
        let ttml = parse_ttml(
            "<p begin=\"01:02:03.456\" end=\"01:02:05.000\">hour line</p><p begin=\"12.34s\" end=\"14s\">sec line</p>",
        );
        assert_eq!(ttml[0].start_ms, Some(3_723_456));
        assert_eq!(ttml[1].start_ms, Some(12_340));
        assert_eq!(ttml[1].end_ms, Some(14_000));
    }
}

pub fn merge_romaji(base: &mut [LyricsV1Line], romanized: &[LyricsV1Line]) {
    for line in base {
        if let Some(r) = romanized
            .iter()
            .find(|x| x.start_ms.unwrap_or(0).abs_diff(line.start_ms.unwrap_or(0)) <= 150)
        {
            line.romaji = Some(r.text.clone());
        }
    }
}

pub fn decrypt_krc(data: &[u8]) -> Result<String, String> {
    const KEY: [u8; 16] = [
        64, 71, 97, 119, 94, 50, 116, 71, 81, 54, 49, 45, 206, 210, 110, 105,
    ];
    if data.get(..4) != Some(b"krc1") {
        return Err("invalid KRC magic".into());
    }
    let x: Vec<u8> = data[4..]
        .iter()
        .enumerate()
        .map(|(i, b)| b ^ KEY[i % 16])
        .collect();
    let mut s = String::new();
    flate2::read::ZlibDecoder::new(x.as_slice())
        .read_to_string(&mut s)
        .map_err(|e| e.to_string())?;
    Ok(s.trim_start_matches('\u{feff}').to_owned())
}
fn b64(s: &str) -> Result<Vec<u8>, ()> {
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
pub fn parse_krc(input: &str) -> Vec<LyricsV1Line> {
    let (mut lyrics, mut trans, mut roma) = (
        String::new(),
        Vec::<Vec<String>>::new(),
        Vec::<Vec<String>>::new(),
    );
    for l in input.lines() {
        if let Some(enc) = l
            .strip_prefix("[language:")
            .and_then(|x| x.strip_suffix(']'))
        {
            if let Ok(bytes) = b64(enc) {
                if let Ok(v) = serde_json::from_slice::<Value>(&bytes) {
                    for item in v["content"].as_array().into_iter().flatten() {
                        let rows = item["lyricContent"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .map(|r| {
                                r.as_array()
                                    .into_iter()
                                    .flatten()
                                    .filter_map(Value::as_str)
                                    .map(str::to_owned)
                                    .collect()
                            })
                            .collect();
                        match item["type"].as_i64() {
                            Some(1) => trans = rows,
                            Some(0) => roma = rows,
                            _ => (),
                        }
                    }
                }
            }
        } else {
            lyrics.push_str(l);
            lyrics.push('\n')
        }
    }
    let mut out = Vec::new();
    for raw in lyrics.lines() {
        let Some(c) = raw.find(']') else { continue };
        let Some((s, d)) = raw[1..c].split_once(',') else {
            continue;
        };
        let (Ok(st), Ok(dur)) = (s.parse::<u64>(), d.parse::<u64>()) else {
            continue;
        };
        let (mut cur, mut text, mut words) = (&raw[c + 1..], String::new(), Vec::new());
        while let Some(o) = cur.find('<') {
            cur = &cur[o + 1..];
            let Some(e) = cur.find('>') else { break };
            let mut it = cur[..e].split(',');
            let (Some(a), Some(d)) = (it.next(), it.next()) else {
                break;
            };
            let (Ok(a), Ok(d)) = (a.parse::<u64>(), d.parse::<u64>()) else {
                break;
            };
            cur = &cur[e + 1..];
            let n = cur.find('<').unwrap_or(cur.len());
            let w = &cur[..n];
            text.push_str(w);
            words.push(json!({"start_ms":st+a,"end_ms":st+a+d,"text":w}));
            cur = &cur[n..]
        }
        let i = out.len();
        out.push(LyricsV1Line {
            start_ms: Some(st),
            end_ms: Some(st + dur),
            text,
            translation: trans
                .get(i)
                .map(|x| x.join("").trim().to_owned())
                .filter(|s| !s.is_empty()),
            romaji: roma
                .get(i)
                .map(|x| x.join("").trim().to_owned())
                .filter(|s| !s.is_empty()),
            is_bg: false,
            is_duet: false,
            words: if words.is_empty() {
                None
            } else {
                Some(Value::Array(words))
            },
        })
    }
    out
}

pub fn decrypt_qrc(hex: &str) -> Result<String, String> {
    use cipher::{BlockDecrypt, KeyInit, generic_array::GenericArray};
    use des::TdesEde3;
    let mut b = Vec::new();
    if hex.len() % 2 != 0 {
        return Err("invalid hex".into());
    }
    for x in hex.as_bytes().chunks_exact(2) {
        b.push(
            u8::from_str_radix(std::str::from_utf8(x).map_err(|e| e.to_string())?, 16)
                .map_err(|e| e.to_string())?,
        )
    }
    if b.len() % 8 != 0 {
        return Err("invalid block size".into());
    }
    let key = *b"!@#)(*$%123ZXC!@!@#)(NHL";
    let c = TdesEde3::new_from_slice(&key).map_err(|e| e.to_string())?;
    for x in b.chunks_exact_mut(8) {
        c.decrypt_block(GenericArray::from_mut_slice(x))
    }
    let mut o = Vec::new();
    flate2::read::ZlibDecoder::new(b.as_slice())
        .read_to_end(&mut o)
        .map_err(|e| e.to_string())?;
    let s = String::from_utf8(o).map_err(|e| e.to_string())?;
    Ok(s.trim_start_matches('\u{feff}').to_owned())
}
pub fn parse_qrc(input: &str) -> Vec<LyricsV1Line> {
    let content = input.find("LyricContent=\"").and_then(|i| {
        input[i + 14..]
            .find('"')
            .map(|e| unescape_xml(&input[i + 14..i + 14 + e]))
    });
    let s = content.as_deref().unwrap_or(input);
    let mut out = Vec::new();
    for raw in s.lines() {
        let Some(c) = raw.find(']') else { continue };
        let Some((a, d)) = raw[1..c].split_once(',') else {
            continue;
        };
        let (Ok(st), Ok(dur)) = (a.parse::<u64>(), d.parse::<u64>()) else {
            continue;
        };
        let mut cur = &raw[c + 1..];
        let mut text = String::new();
        let mut words = Vec::new();
        while let Some(open) = cur.find('(') {
            let word = &cur[..open];
            text.push_str(word);
            cur = &cur[open + 1..];
            let Some(close) = cur.find(')') else {
                text.push('(');
                text.push_str(cur);
                cur = "";
                break;
            };
            let mut nums = cur[..close].split(',');
            let (Some(a), Some(d)) = (nums.next(), nums.next()) else {
                cur = &cur[close + 1..];
                continue;
            };
            let (Ok(a), Ok(d)) = (a.parse::<u64>(), d.parse::<u64>()) else {
                cur = &cur[close + 1..];
                continue;
            };
            words.push(json!({"start_ms":a,"end_ms":a+d,"text":word}));
            cur = &cur[close + 1..];
        }
        text.push_str(cur);
        out.push(LyricsV1Line {
            start_ms: Some(st),
            end_ms: Some(st + dur),
            text: unescape_xml(&text),
            translation: None,
            romaji: None,
            is_bg: false,
            is_duet: false,
            words: if words.is_empty() {
                None
            } else {
                Some(Value::Array(words))
            },
        });
    }
    out
}
