use crate::types::LyricsV1Line;
use serde_json::{Value, json};

const MAX_TRIMMED_OVERLAP_MS: u64 = 750;
const BACKGROUND_SYNC_START_TOLERANCE_MS: u64 = 250;
const BACKGROUND_SYNC_END_TOLERANCE_MS: u64 = 400;

/// Apply configured cleanup in a stable order to lines parsed from any provider.
pub fn apply(
    lines: &mut Vec<LyricsV1Line>,
    detect_background: bool,
    clean_overlaps: bool,
    normalize: bool,
    generate_words: bool,
) {
    if clean_overlaps {
        lines.sort_by_key(|line| line.start_ms.unwrap_or(u64::MAX));
    }
    if detect_background {
        detect_background_lyrics(lines);
    }
    if normalize {
        normalize_spaces(lines);
    }
    if generate_words {
        auto_generate_word_by_word(lines);
    }
    if clean_overlaps {
        sync_main_and_background_lines(lines);
        clean_unintentional_overlaps(lines);
    }
}

/// Mark a complete parenthesized line as background without changing source-provided flags.
pub fn detect_background_lyrics(lines: &mut [LyricsV1Line]) {
    for line in lines {
        if line.is_bg {
            continue;
        }
        let text = line.text.trim();
        let Some(inner) = text
            .strip_prefix('(')
            .and_then(|value| value.strip_suffix(')'))
            .or_else(|| {
                text.strip_prefix('（')
                    .and_then(|value| value.strip_suffix('）'))
            })
        else {
            continue;
        };
        if !inner.trim().is_empty() {
            line.is_bg = true;
        }
    }
}

/// Trim small adjacent main-vocal overlaps while preserving duet and background concurrency.
pub fn clean_unintentional_overlaps(lines: &mut [LyricsV1Line]) {
    for i in 0..lines.len().saturating_sub(1) {
        let (left, right) = lines.split_at_mut(i + 1);
        let current = &mut left[i];
        let next = &right[0];
        if current.is_bg || next.is_bg || current.is_duet || next.is_duet {
            continue;
        }
        let (Some(current_start), Some(current_end), Some(next_start)) =
            (current.start_ms, current.end_ms, next.start_ms)
        else {
            continue;
        };
        if next_start <= current_start || current_end <= next_start {
            continue;
        }
        if current_end - next_start <= MAX_TRIMMED_OVERLAP_MS {
            current.end_ms = Some(next_start);
        }
    }
}

/// Align background row boundaries with a nearby overlapping main vocal row.
pub fn sync_main_and_background_lines(lines: &mut [LyricsV1Line]) {
    let main_rows: Vec<(usize, u64, u64)> = lines
        .iter()
        .enumerate()
        .filter_map(|(index, line)| {
            (!line.is_bg)
                .then_some(
                    line.start_ms
                        .zip(line.end_ms)
                        .map(|(start, end)| (index, start, end)),
                )
                .flatten()
        })
        .collect();

    for line in lines.iter_mut().filter(|line| line.is_bg) {
        let (Some(start), Some(end)) = (line.start_ms, line.end_ms) else {
            continue;
        };
        let closest = main_rows
            .iter()
            .filter(|(_, main_start, main_end)| start <= *main_end && end >= *main_start)
            .filter(|(_, main_start, main_end)| {
                start.abs_diff(*main_start) <= BACKGROUND_SYNC_START_TOLERANCE_MS
                    && end.abs_diff(*main_end) <= BACKGROUND_SYNC_END_TOLERANCE_MS
            })
            .min_by_key(|(_, main_start, _)| start.abs_diff(*main_start));
        if let Some((_, main_start, main_end)) = closest {
            line.start_ms = Some(*main_start);
            line.end_ms = Some(*main_end);
        }
    }
}

/// Normalize whitespace while retaining English separators and line breaks.
pub fn normalize_spaces(lines: &mut [LyricsV1Line]) {
    for line in lines {
        line.text = normalize_text(&line.text);
        if let Some(text) = line.translation.as_mut() {
            *text = normalize_text(text);
        }
        if let Some(text) = line.romaji.as_mut() {
            *text = normalize_text(text);
        }
        if let Some(words) = line.words.as_mut().and_then(Value::as_array_mut) {
            normalize_word_texts(words, &line.text);
        }
    }
}

fn normalize_word_texts(words: &mut [Value], line_text: &str) {
    let parts: Vec<(String, bool, bool)> = words
        .iter()
        .map(|word| {
            let raw = word.get("text").and_then(Value::as_str).unwrap_or("");
            (
                normalize_text(raw),
                raw.chars().next().is_some_and(char::is_whitespace),
                raw.chars().last().is_some_and(char::is_whitespace),
            )
        })
        .collect();
    for (index, word) in words.iter_mut().enumerate() {
        let Some(target) = word.get_mut("text") else {
            continue;
        };
        let core = parts[index].0.trim();
        if core.is_empty() {
            *target = Value::String(String::new());
            continue;
        }
        let previous_has_space = index > 0 && parts[index - 1].2;
        let previous_core = index
            .checked_sub(1)
            .map(|previous| parts[previous].0.trim())
            .unwrap_or("");
        let inferred_boundary = index > 0
            && !previous_has_space
            && !parts[index].1
            && line_text.contains(&format!("{previous_core} {core}"));
        let has_boundary = index > 0 && (previous_has_space || parts[index].1 || inferred_boundary);
        let previous_end = index
            .checked_sub(1)
            .and_then(|previous| parts[previous].0.trim().chars().last());
        let current_start = core.chars().next();
        let cjk_boundary = previous_end
            .zip(current_start)
            .is_some_and(|(left, right)| is_cjk(left) && is_cjk(right));
        let prefix = if has_boundary && !cjk_boundary {
            " "
        } else {
            ""
        };
        *target = Value::String(format!("{prefix}{core}"));
    }
}

/// Generate estimated timestamps for wordless rows using CJK characters and other word tokens.
pub fn auto_generate_word_by_word(lines: &mut [LyricsV1Line]) {
    for index in 0..lines.len() {
        if lines[index]
            .words
            .as_ref()
            .and_then(Value::as_array)
            .is_some_and(|words| !words.is_empty())
        {
            continue;
        }
        let Some(start) = lines[index].start_ms else {
            continue;
        };
        let end = lines[index].end_ms.filter(|end| *end > start).or_else(|| {
            lines[index + 1..]
                .iter()
                .filter(|line| line.is_bg == lines[index].is_bg)
                .find_map(|line| line.start_ms.filter(|end| *end > start))
        });
        let Some(end) = end else { continue };
        let tokens = tokenize(&lines[index].text);
        if tokens.is_empty() {
            continue;
        }
        let total_weight: u64 = tokens.iter().map(|token| token.weight).sum();
        if total_weight == 0 {
            continue;
        }
        let duration = end - start;
        let mut used_weight = 0u64;
        let mut previous = start;
        let mut words = Vec::with_capacity(tokens.len());
        for (token_index, token) in tokens.iter().enumerate() {
            used_weight += token.weight;
            let boundary = if token_index + 1 == tokens.len() {
                end
            } else {
                start
                    + ((u128::from(duration) * u128::from(used_weight)) / u128::from(total_weight))
                        as u64
            };
            words.push(json!({
                "start_ms": previous,
                "end_ms": boundary.max(previous),
                "text": token.text,
            }));
            previous = boundary.max(previous);
        }
        lines[index].words = Some(Value::Array(words));
    }
}

#[derive(Debug)]
struct Token {
    text: String,
    weight: u64,
}

fn tokenize(input: &str) -> Vec<Token> {
    let chars: Vec<char> = input.chars().collect();
    let mut tokens: Vec<Token> = Vec::new();
    let mut pending_space = String::new();
    let mut cursor = 0;

    while cursor < chars.len() {
        let current = chars[cursor];
        if current.is_whitespace() {
            pending_space.push(current);
            cursor += 1;
            continue;
        }

        if is_cjk(current) {
            let mut text = std::mem::take(&mut pending_space);
            if tokens
                .last()
                .is_some_and(|token| token.text.chars().any(is_cjk))
            {
                text.clear();
            }
            text.push(current);
            tokens.push(Token { text, weight: 1 });
            cursor += 1;
            continue;
        }

        if current.is_alphanumeric() {
            let mut text = std::mem::take(&mut pending_space);
            let mut weight = 0u64;
            while cursor < chars.len() {
                let character = chars[cursor];
                if character.is_alphanumeric() && !is_cjk(character) {
                    text.push(character);
                    weight += 1;
                    cursor += 1;
                } else if matches!(character, '\'' | '’')
                    && cursor > 0
                    && cursor + 1 < chars.len()
                    && chars[cursor - 1].is_alphanumeric()
                    && chars[cursor + 1].is_alphanumeric()
                    && !is_cjk(chars[cursor + 1])
                {
                    text.push(character);
                    cursor += 1;
                } else {
                    break;
                }
            }
            tokens.push(Token {
                text,
                weight: weight.max(1),
            });
            continue;
        }

        let _ = std::mem::take(&mut pending_space);
        if let Some(previous) = tokens.last_mut() {
            previous.text.push(current);
            previous.weight += 1;
        } else {
            tokens.push(Token {
                text: current.to_string(),
                weight: 1,
            });
        }
        cursor += 1;
    }
    tokens
}

fn normalize_text(input: &str) -> String {
    input
        .split('\n')
        .map(normalize_segment)
        .collect::<Vec<_>>()
        .join("\n")
}

fn normalize_segment(input: &str) -> String {
    let mut collapsed = String::new();
    let mut was_space = false;
    for character in input.trim().chars() {
        if character.is_whitespace() {
            if !was_space {
                collapsed.push(' ');
            }
            was_space = true;
        } else {
            collapsed.push(character);
            was_space = false;
        }
    }

    let chars: Vec<char> = collapsed.chars().collect();
    let mut output = String::new();
    for (index, character) in chars.iter().copied().enumerate() {
        if character == ' '
            && index > 0
            && index + 1 < chars.len()
            && is_cjk(chars[index - 1])
            && is_cjk(chars[index + 1])
        {
            continue;
        }
        output.push(character);
    }
    output
}

fn is_cjk(character: char) -> bool {
    matches!(
        character as u32,
        0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xF900..=0xFAFF
            | 0x3040..=0x30FF
            | 0x31F0..=0x31FF
            | 0xAC00..=0xD7AF
            | 0x1100..=0x11FF
            | 0x3100..=0x312F
            | 0x31A0..=0x31BF
            | 0x20000..=0x3134F
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(start: u64, end: u64, text: &str) -> LyricsV1Line {
        LyricsV1Line {
            start_ms: Some(start),
            end_ms: Some(end),
            text: text.into(),
            translation: None,
            romaji: None,
            is_bg: false,
            is_duet: false,
            words: None,
        }
    }

    #[test]
    fn background_detection_requires_matching_full_line_wrappers() {
        let mut lines = vec![
            line(0, 1000, "  (backing vocals)  "),
            line(1000, 2000, "（和声）"),
            line(2000, 3000, "lead (aside)"),
            line(3000, 4000, "()"),
            line(4000, 5000, "already marked"),
        ];
        lines[4].is_bg = true;
        detect_background_lyrics(&mut lines);
        assert!(lines[0].is_bg && lines[1].is_bg && lines[4].is_bg);
        assert!(!lines[2].is_bg && !lines[3].is_bg);
        assert_eq!(lines[0].text, "  (backing vocals)  ");
    }

    #[test]
    fn trims_only_small_main_line_overlaps() {
        let mut lines = vec![line(0, 1400, "first"), line(1000, 2000, "second")];
        clean_unintentional_overlaps(&mut lines);
        assert_eq!(lines[0].end_ms, Some(1000));

        let mut duet = vec![line(0, 1400, "first"), line(1000, 2000, "second")];
        duet[1].is_duet = true;
        clean_unintentional_overlaps(&mut duet);
        assert_eq!(duet[0].end_ms, Some(1400));

        let mut background = vec![line(0, 1400, "first"), line(1000, 2000, "second")];
        background[1].is_bg = true;
        clean_unintentional_overlaps(&mut background);
        assert_eq!(background[0].end_ms, Some(1400));

        let mut long_overlap = vec![line(0, 3000, "first"), line(1000, 4000, "second")];
        clean_unintentional_overlaps(&mut long_overlap);
        assert_eq!(long_overlap[0].end_ms, Some(3000));
    }

    #[test]
    fn aligns_a_nearby_background_row_to_its_main_row() {
        let mut lines = vec![line(1000, 2000, "main"), line(1120, 2170, "ah")];
        lines[1].is_bg = true;
        sync_main_and_background_lines(&mut lines);
        assert_eq!(lines[1].start_ms, Some(1000));
        assert_eq!(lines[1].end_ms, Some(2000));
    }

    #[test]
    fn whitespace_cleanup_keeps_english_word_separators() {
        let mut lines = vec![line(0, 1000, "  你好   世界   Hello    world  ")];
        normalize_spaces(&mut lines);
        assert_eq!(lines[0].text, "你好世界 Hello world");
    }

    #[test]
    fn word_whitespace_cleanup_preserves_english_boundaries() {
        let mut timed = line(0, 1000, "Hello world");
        timed.words = Some(json!([
            {"start_ms":0,"end_ms":500,"text":"  Hello   "},
            {"start_ms":500,"end_ms":1000,"text":"  world "}
        ]));
        normalize_spaces(std::slice::from_mut(&mut timed));
        assert_eq!(
            timed.words.unwrap(),
            json!([
                {"start_ms":0,"end_ms":500,"text":"Hello"},
                {"start_ms":500,"end_ms":1000,"text":" world"}
            ])
        );
    }

    #[test]
    fn word_whitespace_cleanup_infers_spaces_from_the_full_line() {
        let mut timed = line(0, 1000, "Hello world");
        timed.words = Some(json!([
            {"start_ms":0,"end_ms":500,"text":"Hello"},
            {"start_ms":500,"end_ms":1000,"text":"world"}
        ]));
        normalize_spaces(std::slice::from_mut(&mut timed));
        assert_eq!(timed.words.unwrap()[1]["text"], " world");
    }

    #[test]
    fn generates_weighted_cjk_and_latin_word_timestamps() {
        let mut lines = vec![line(1000, 2000, "你好 world")];
        auto_generate_word_by_word(&mut lines);
        let words = lines[0].words.as_ref().unwrap().as_array().unwrap();
        assert_eq!(words.len(), 3);
        assert_eq!(words[0]["text"], "你");
        assert_eq!(words[1]["text"], "好");
        assert_eq!(words[2]["text"], " world");
        assert_eq!(words[0]["start_ms"], 1000);
        assert_eq!(words.last().unwrap()["end_ms"], 2000);
        for pair in words.windows(2) {
            assert!(pair[0]["end_ms"].as_u64() <= pair[1]["start_ms"].as_u64());
        }
    }

    #[test]
    fn derives_end_from_next_main_line_and_keeps_existing_words() {
        let mut first = line(1000, 1000, "Hello world");
        let mut second = line(3000, 4000, "next");
        second.words = Some(json!([{ "start_ms": 3000, "end_ms": 3500, "text": "next" }]));
        let mut lines = vec![first.clone(), second];
        auto_generate_word_by_word(&mut lines);
        assert_eq!(lines[0].words.as_ref().unwrap()[0]["start_ms"], 1000);
        assert_eq!(
            lines[0]
                .words
                .as_ref()
                .unwrap()
                .as_array()
                .unwrap()
                .last()
                .unwrap()["end_ms"],
            3000
        );
        first.words = Some(json!([{ "text": "existing", "start_ms": 1000, "end_ms": 2000 }]));
        let mut already_timed = vec![first.clone()];
        auto_generate_word_by_word(&mut already_timed);
        assert_eq!(already_timed[0].words, first.words);
    }
}
