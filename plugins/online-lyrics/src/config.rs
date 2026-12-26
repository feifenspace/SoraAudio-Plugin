use serde_json::{Value, json};

pub const DEFAULT_SOURCE_ORDER: &[&str] = &["netease", "qqmusic", "kugou", "lrclib"];
pub const DEFAULT_FORMAT_ORDER: &[&str] = &["ttml", "yrc", "qrc", "krc", "lrc"];
pub const DEFAULT_AMLL_DB_SERVER: &str = "https://api.amll.dev/v1/lyrics/get?{query}";

const VALID_SOURCES: &[&str] = &["netease", "qqmusic", "kugou", "lrclib"];
const VALID_FORMATS: &[&str] = &["ttml", "yrc", "qrc", "krc", "lrc"];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    pub source_preference: String,
    pub source_order: Vec<String>,
    pub format_order: Vec<String>,
    pub prefer_word_timed: bool,
    pub enable_online_ttml: bool,
    pub amll_db_server: String,
    pub detect_background_lyrics: bool,
    pub auto_generate_word_by_word: bool,
    pub clean_unintentional_overlaps: bool,
    pub normalize_spaces: bool,
    pub enable_cache: bool,
    pub request_timeout_ms: u64,
    pub inline_translation: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            source_preference: "auto".into(),
            source_order: DEFAULT_SOURCE_ORDER.iter().map(|s| (*s).into()).collect(),
            format_order: DEFAULT_FORMAT_ORDER.iter().map(|s| (*s).into()).collect(),
            prefer_word_timed: true,
            enable_online_ttml: true,
            amll_db_server: DEFAULT_AMLL_DB_SERVER.into(),
            detect_background_lyrics: true,
            auto_generate_word_by_word: false,
            clean_unintentional_overlaps: true,
            normalize_spaces: true,
            enable_cache: true,
            request_timeout_ms: 4500,
            inline_translation: false,
        }
    }
}

impl Config {
    /// Read supported settings and safely replace absent or invalid values with defaults.
    pub fn from_value(value: &Value) -> Self {
        let defaults = Self::default();
        let source_preference = value
            .get("source_preference")
            .and_then(Value::as_str)
            .filter(|s| matches!(*s, "auto" | "qqmusic" | "kugou" | "netease" | "local_only"))
            .unwrap_or(&defaults.source_preference)
            .to_owned();

        let source_order = if let Some(input) = value.get("source_order").and_then(Value::as_str) {
            if input.trim().is_empty() {
                Vec::new()
            } else {
                let parsed = parse_order(input, VALID_SOURCES);
                if parsed.is_empty() {
                    defaults.source_order.clone()
                } else {
                    parsed
                }
            }
        } else if let Some(items) = value.get("sources").and_then(Value::as_array) {
            let parsed = parse_order(
                &items
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(","),
                VALID_SOURCES,
            );
            if parsed.is_empty() {
                defaults.source_order.clone()
            } else {
                parsed
            }
        } else {
            defaults.source_order.clone()
        };

        let requested_formats = value
            .get("format_order")
            .and_then(Value::as_str)
            .map(|s| parse_order(s, VALID_FORMATS));
        let format_order = requested_formats
            .filter(|formats| !formats.is_empty())
            .unwrap_or_else(|| defaults.format_order.clone());
        let amll_db_server = value
            .get("amll_db_server")
            .and_then(Value::as_str)
            .or_else(|| value.get("amll_mirror").and_then(Value::as_str))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&defaults.amll_db_server)
            .to_owned();
        let timeout = value
            .get("request_timeout_ms")
            .or_else(|| value.get("timeout_ms"))
            .and_then(Value::as_u64)
            .unwrap_or(defaults.request_timeout_ms)
            .clamp(1000, 15_000);

        Self {
            source_preference,
            source_order,
            format_order,
            prefer_word_timed: bool_value(value, "prefer_word_timed", defaults.prefer_word_timed),
            enable_online_ttml: bool_value(
                value,
                "enable_online_ttml",
                defaults.enable_online_ttml,
            ),
            amll_db_server,
            detect_background_lyrics: bool_value(
                value,
                "detect_background_lyrics",
                defaults.detect_background_lyrics,
            ),
            auto_generate_word_by_word: bool_value(
                value,
                "auto_generate_word_by_word",
                defaults.auto_generate_word_by_word,
            ),
            clean_unintentional_overlaps: bool_value(
                value,
                "clean_unintentional_overlaps",
                defaults.clean_unintentional_overlaps,
            ),
            normalize_spaces: bool_value(value, "normalize_spaces", defaults.normalize_spaces),
            enable_cache: bool_value(value, "enable_cache", defaults.enable_cache),
            request_timeout_ms: timeout,
            inline_translation: bool_value(
                value,
                "inline_translation",
                defaults.inline_translation,
            ),
        }
    }

    /// Rank known formats by configured order; an unknown format sorts after known formats.
    pub fn format_rank(&self, format: &str) -> usize {
        self.format_order
            .iter()
            .position(|item| item == format)
            .unwrap_or(self.format_order.len())
    }

    /// Return enabled providers in configured order, applying the optional preferred source.
    pub fn ordered_sources(&self, request_preference: Option<&str>) -> Vec<String> {
        let preferred = request_preference.or_else(|| {
            (self.source_preference != "auto").then_some(self.source_preference.as_str())
        });
        let mut sources = Vec::with_capacity(self.source_order.len());
        if let Some(preferred) = preferred
            && self.source_order.iter().any(|source| source == preferred)
        {
            sources.push(preferred.to_owned());
        }
        for source in &self.source_order {
            if !sources.contains(source) {
                sources.push(source.clone());
            }
        }
        sources
    }

    /// Encode every output-affecting setting for cache isolation after hot reconfiguration.
    pub fn cache_key(&self) -> String {
        serde_json::to_string(&json!({
            "source_preference": self.source_preference,
            "source_order": self.source_order,
            "format_order": self.format_order,
            "prefer_word_timed": self.prefer_word_timed,
            "enable_online_ttml": self.enable_online_ttml,
            "amll_db_server": self.amll_db_server,
            "detect_background_lyrics": self.detect_background_lyrics,
            "auto_generate_word_by_word": self.auto_generate_word_by_word,
            "clean_unintentional_overlaps": self.clean_unintentional_overlaps,
            "normalize_spaces": self.normalize_spaces,
            "inline_translation": self.inline_translation,
            "request_timeout_ms": self.request_timeout_ms,
        }))
        .unwrap_or_default()
    }
}

fn bool_value(value: &Value, key: &str, default: bool) -> bool {
    value.get(key).and_then(Value::as_bool).unwrap_or(default)
}

fn parse_order(input: &str, allowed: &[&str]) -> Vec<String> {
    let mut result = Vec::new();
    for item in input
        .split(',')
        .map(|part| part.trim().to_ascii_lowercase())
    {
        if allowed.contains(&item.as_str()) && !result.contains(&item) {
            result.push(item);
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_provider_and_format_orders_and_allows_provider_removal() {
        let settings = Config::from_value(&json!({
            "source_order": " qqmusic, netease,not-a-provider,qqmusic ",
            "format_order": "lrc,ttml,broken,lrc"
        }));
        assert_eq!(settings.source_order, ["qqmusic", "netease"]);
        assert_eq!(settings.format_order, ["lrc", "ttml"]);
        assert_eq!(settings.ordered_sources(None), ["qqmusic", "netease"]);

        let disabled = Config::from_value(&json!({ "source_order": "" }));
        assert!(disabled.source_order.is_empty());
        let invalid = Config::from_value(&json!({ "source_order": "unknown-provider" }));
        assert_eq!(invalid.source_order, Config::default().source_order);
    }

    #[test]
    fn missing_and_invalid_values_fall_back_and_timeout_is_bounded() {
        let settings = Config::from_value(&json!({
            "source_preference": "unsupported",
            "request_timeout_ms": 99_000,
            "detect_background_lyrics": "yes"
        }));
        assert_eq!(settings.source_preference, "auto");
        assert_eq!(settings.request_timeout_ms, 15_000);
        assert!(settings.detect_background_lyrics);
        assert_eq!(Config::from_value(&Value::Null), Config::default());
    }

    #[test]
    fn request_preference_cannot_reenable_a_removed_provider() {
        let settings = Config::from_value(&json!({ "source_order": "netease,lrclib" }));
        assert_eq!(
            settings.ordered_sources(Some("qqmusic")),
            ["netease", "lrclib"]
        );
        assert_eq!(
            settings.ordered_sources(Some("lrclib")),
            ["lrclib", "netease"]
        );
    }
}
