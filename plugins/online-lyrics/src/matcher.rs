use crate::{
    parser,
    types::{LyricsCandidate, LyricsSearchRequest},
};
use std::collections::HashSet;

pub fn to_simplified(s: &str) -> String {
    fast2s::convert(s)
}

pub fn normalize(s: &str) -> String {
    let lower = to_simplified(s).to_lowercase();
    let mut out = String::new();
    let mut paren: usize = 0;
    for c in lower.chars() {
        if matches!(c, '(' | '[' | '（' | '【') {
            paren += 1;
            continue;
        }
        if matches!(c, ')' | ']' | '）' | '】') {
            paren = paren.saturating_sub(1);
            continue;
        }
        if paren > 0 {
            continue;
        }
        if c.is_alphanumeric() || c.is_whitespace() {
            out.push(c)
        } else {
            out.push(' ')
        }
    }
    let mut v = out.split_whitespace().collect::<Vec<_>>().join(" ");
    for cut in [" feat ", " featuring "] {
        if let Some(i) = v.find(cut) {
            v.truncate(i)
        }
    }
    v
}
fn is_cjk(c: char) -> bool {
    matches!(
        c as u32,
        0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0x3040..=0x30FF | 0xAC00..=0xD7AF
    )
}

fn tokens(s: &str) -> HashSet<String> {
    let norm = normalize(s);
    let mut set = HashSet::new();
    for word in norm.split_whitespace() {
        if word.chars().any(is_cjk) {
            let chars: Vec<char> = word.chars().collect();
            for ch in &chars {
                set.insert(ch.to_string());
            }
            for win in chars.windows(2) {
                set.insert(win.iter().collect());
            }
        } else {
            set.insert(word.to_owned());
        }
    }
    set
}
fn normalize_artist(s: &str) -> String {
    let lower = to_simplified(s).to_lowercase();
    let mut out = String::new();
    for c in lower.chars() {
        if c.is_alphanumeric() || c.is_whitespace() {
            out.push(c)
        } else {
            out.push(' ')
        }
    }
    let mut v = out.split_whitespace().collect::<Vec<_>>().join(" ");
    for cut in [" feat ", " featuring "] {
        if let Some(i) = v.find(cut) {
            v.truncate(i)
        }
    }
    v
}

fn artist_tokens(s: &str) -> HashSet<String> {
    let norm = normalize_artist(s);
    let mut set = HashSet::new();
    for word in norm.split_whitespace() {
        if word.chars().any(is_cjk) {
            let chars: Vec<char> = word.chars().collect();
            for ch in &chars {
                set.insert(ch.to_string());
            }
            for win in chars.windows(2) {
                set.insert(win.iter().collect());
            }
        } else {
            set.insert(word.to_owned());
        }
    }
    set
}

fn has_cjk_token(set: &HashSet<String>) -> bool {
    set.iter().any(|t| t.chars().any(is_cjk))
}

fn has_latin_token(set: &HashSet<String>) -> bool {
    set.iter().any(|t| t.chars().any(|c| c.is_ascii_alphabetic()))
}

pub fn score(
    req: &LyricsSearchRequest,
    title: &str,
    artists: &[String],
    album: Option<&str>,
    duration: Option<u64>,
) -> f64 {
    let a = tokens(&req.title);
    let b = tokens(title);
    let title_score = if a.is_empty() {
        0.0
    } else {
        2.0 * a.intersection(&b).count() as f64 / (a.len() + b.len()) as f64
    };
    let ra: HashSet<String> = req.artists.iter().flat_map(|x| artist_tokens(x)).collect();
    let ca: HashSet<String> = artists.iter().flat_map(|x| artist_tokens(x)).collect();
    let artist = if ra.is_empty() {
        0.0
    } else {
        ra.intersection(&ca).count() as f64 / ra.len() as f64
    };
    let mut result = title_score * 0.65 + artist * 0.35;
    // Penalize explicit same-script artist disagreements (e.g., "周杰伦" vs "晴天",
    // or "Taylor Swift" vs "Ed Sheeran") so title-only fallbacks don't falsely match.
    // Do NOT penalize pure cross-script aliases (e.g., "Faye Wong" vs "王菲",
    // "Leslie Cheung" vs "张国荣"), which are common in Hi-Fi CD rips and rely on
    // exact title + duration matching.
    let same_script_disagreement = (has_cjk_token(&ra) && has_cjk_token(&ca))
        || (has_latin_token(&ra) && has_latin_token(&ca));
    if !ra.is_empty() && !ca.is_empty() && ra.is_disjoint(&ca) && same_script_disagreement {
        result -= 0.8;
    }
    if req
        .album
        .as_deref()
        .zip(album)
        .is_some_and(|(x, y)| normalize(x) == normalize(y))
    {
        result += 0.08;
    }
    if let (Some(x), Some(y)) = (req.duration_ms, duration) {
        let d = x.abs_diff(y);
        if d > 15_000 {
            return 0.0;
        }
        if d <= 3_000 {
            result += 0.2
        } else {
            result += 0.2 * (1.0 - (d - 3_000) as f64 / 12_000.0)
        }
    }
    result
}
#[allow(dead_code)]
pub fn pick_best_candidate<'a>(
    req: &LyricsSearchRequest,
    candidates: &'a [(
        String,
        Vec<String>,
        Option<String>,
        Option<u64>,
        LyricsCandidate,
    )],
) -> Option<&'a LyricsCandidate> {
    candidates
        .iter()
        .max_by(|a, b| {
            score(req, &a.0, &a.1, a.2.as_deref(), a.3).total_cmp(&score(
                req,
                &b.0,
                &b.1,
                b.2.as_deref(),
                b.3,
            ))
        })
        .map(|x| &x.4)
}
#[allow(dead_code)]
pub fn consistency(
    a: &[crate::types::LyricsV1Line],
    b: &[crate::types::LyricsV1Line],
) -> (f64, Option<i64>) {
    if a.is_empty() || b.is_empty() {
        return (0.0, None);
    }
    let count_overlap = a.len().min(b.len()) as f64 / a.len().max(b.len()) as f64;
    let ta: String = a
        .iter()
        .map(|x| normalize(&x.text))
        .collect::<Vec<_>>()
        .join(" ");
    let tb: String = b
        .iter()
        .map(|x| normalize(&x.text))
        .collect::<Vec<_>>()
        .join(" ");
    let overlap = if ta.is_empty() {
        0.0
    } else {
        ta.split_whitespace().filter(|w| tb.contains(*w)).count() as f64
            / ta.split_whitespace().count() as f64
    };
    let shifts: Vec<i64> = a
        .iter()
        .zip(b)
        .filter_map(|(x, y)| Some(y.start_ms? as i64 - x.start_ms? as i64))
        .collect();
    let shift = if shifts.is_empty() {
        None
    } else {
        let mut s = shifts;
        s.sort();
        Some(s[s.len() / 2])
    };
    (
        count_overlap * 0.4 + overlap * 0.6,
        shift.filter(|x| x.abs() <= 10_000),
    )
}
pub fn parse_candidate(
    req: &LyricsSearchRequest,
    source: &str,
    format: &str,
    text: &str,
) -> Option<LyricsCandidate> {
    let lines = match format {
        "ttml" => parser::parse_ttml(text),
        "yrc" => parser::parse_yrc(text),
        "plain" => text
            .lines()
            .filter(|line| !line.trim().is_empty())
            .map(|line| crate::types::LyricsV1Line {
                start_ms: None,
                end_ms: None,
                text: line.trim().to_owned(),
                translation: None,
                romaji: None,
                is_bg: false,
                is_duet: false,
                words: None,
            })
            .collect(),
        _ => parser::parse_lrc(text, 0),
    };
    if lines.is_empty() {
        return None;
    }
    Some(LyricsCandidate {
        lyric_id: format!("{source}:{}", req.track_id),
        format: format.into(),
        synced: lines.iter().any(|l| l.start_ms.is_some()),
        language: None,
        has_translation: lines.iter().any(|l| l.translation.is_some()),
        source_name: source.into(),
        attribution: None,
        license_note: None,
        lines,
        platform_track_ids: Vec::new(),
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn normalization_and_duration() {
        assert_eq!(normalize("Song (Live) feat. Guest!"), "song");
        let r = LyricsSearchRequest {
            track_id: "x".into(),
            title: "song".into(),
            artists: vec!["one".into()],
            album: None,
            duration_ms: Some(100_000),
            isrc: None,
            preferred_languages: vec![],
        };
        assert!(
            score(&r, "song", &["one".into()], None, Some(101_000))
                > score(&r, "song", &["one".into()], None, Some(120_000))
        );
        assert_eq!(score(&r, "song", &["one".into()], None, Some(120_000)), 0.0);
    }
    #[test]
    fn traditional_and_simplified_titles_with_cross_script_artist_still_match() {
        assert_eq!(normalize("胡思亂想"), normalize("胡思乱想"));
        assert_eq!(normalize("但願人長久"), normalize("但愿人长久"));
        let req = LyricsSearchRequest {
            track_id: "t1".into(),
            title: "胡思亂想".into(),
            artists: vec!["Faye Wong".into()],
            album: Some("Hu Si Luan Xiang".into()),
            duration_ms: Some(235_000),
            isrc: None,
            preferred_languages: vec![],
        };
        let sc = score(
            &req,
            "胡思乱想",
            &["王菲".into()],
            Some("胡思乱想"),
            Some(235_000),
        );
        assert!(
            sc >= 0.80,
            "cross-script artist alias with exact title+duration should match, got {sc}"
        );
        let sc_alias = score(
            &req,
            "胡思乱想",
            &["王菲 (Faye Wong)".into()],
            Some("胡思乱想"),
            Some(235_000),
        );
        assert!(
            sc_alias > sc,
            "parenthesized English artist alias should boost score: {sc_alias} vs {sc}"
        );
    }

    #[test]
    fn rejects_title_and_duration_match_with_a_completely_different_same_script_artist() {
        let req = LyricsSearchRequest {
            track_id: "wrong-artist".into(),
            title: "晴天".into(),
            artists: vec!["周杰伦".into()],
            album: None,
            duration_ms: Some(269_000),
            isrc: None,
            preferred_languages: vec![],
        };
        let sc = score(&req, "晴天", &["晴天".into()], None, Some(269_000));
        assert!(sc < 0.35, "wrong-artist fallback scored {sc}");

        let latin_req = LyricsSearchRequest {
            track_id: "wrong-latin".into(),
            title: "Hello".into(),
            artists: vec!["Adele".into()],
            album: None,
            duration_ms: Some(295_000),
            isrc: None,
            preferred_languages: vec![],
        };
        let latin_sc = score(&latin_req, "Hello", &["Lionel Richie".into()], None, Some(295_000));
        assert!(latin_sc < 0.35, "wrong Latin artist fallback scored {latin_sc}");
    }

    #[test]
    fn plain_candidate_has_untimed_lines() {
        let req = LyricsSearchRequest {
            track_id: "p".into(),
            title: "p".into(),
            artists: vec![],
            album: None,
            duration_ms: None,
            isrc: None,
            preferred_languages: vec![],
        };
        let candidate = parse_candidate(&req, "lrclib", "plain", "first\nsecond").unwrap();
        assert!(!candidate.synced);
        assert_eq!(candidate.lines.len(), 2);
    }
}
