use crate::types::LyricsCandidate;

/// Fetch AMLL TTML for a known NCM or QM song identifier using the configured URL template.
pub fn fetch_by_id(
    platform: &str,
    id: &str,
    template: &str,
    timeout_ms: u64,
) -> Option<LyricsCandidate> {
    let url = build_url(template, platform, id)?;
    let response = super::call_with_rebuild_bounded(timeout_ms, |client| client.get(&url)).ok()?;
    let body = response.into_string().ok()?;
    let ttml = extract_ttml(&body)?;
    let lines = crate::parser::parse_ttml(&ttml);
    if lines.is_empty() {
        return None;
    }
    Some(LyricsCandidate {
        lyric_id: format!("amll:{platform}:{id}"),
        format: "ttml".into(),
        synced: lines.iter().any(|line| line.start_ms.is_some()),
        language: None,
        has_translation: lines.iter().any(|line| line.translation.is_some()),
        source_name: "amll".into(),
        attribution: Some("AMLL TTML DB".into()),
        license_note: None,
        lines,
        platform_track_ids: vec![id.to_owned()],
    })
}

/// Expand official query placeholders and community mirror path placeholders safely.
pub fn build_url(template: &str, platform: &str, id: &str) -> Option<String> {
    let query_key = match platform {
        "netease" => "ncmMusicId",
        "qqmusic" => "qqMusicId",
        _ => return None,
    };
    let id = percent_encode(id);
    let path = if platform == "netease" {
        "ncm-lyrics"
    } else {
        "qq-lyrics"
    };
    let query = format!("{query_key}={id}");
    let url = template
        .replace("{query}", &query)
        .replace("{platform}", platform)
        .replace("{id}", &id)
        .replace("%p", path)
        .replace("%s", &id);
    (url.starts_with("https://") || url.starts_with("http://")).then_some(url)
}

fn extract_ttml(body: &str) -> Option<String> {
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(body) {
        return value
            .pointer("/data/lyrics")
            .or_else(|| value.pointer("/data/ttml"))
            .or_else(|| value.pointer("/lyrics"))
            .or_else(|| value.pointer("/ttml"))
            .and_then(serde_json::Value::as_str)
            .filter(|text| !text.trim().is_empty())
            .map(str::to_owned);
    }
    body.trim()
        .starts_with('<')
        .then(|| body.to_owned())
        .filter(|text| !text.trim().is_empty())
}

fn percent_encode(value: &str) -> String {
    let mut encoded = String::new();
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            encoded.push(byte as char);
        } else {
            encoded.push('%');
            encoded.push_str(&format!("{byte:02X}"));
        }
    }
    encoded
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::DEFAULT_AMLL_DB_SERVER;

    #[test]
    fn official_url_uses_platform_specific_id_parameter() {
        assert_eq!(
            build_url(DEFAULT_AMLL_DB_SERVER, "netease", "123 4").as_deref(),
            Some("https://api.amll.dev/v1/lyrics/get?ncmMusicId=123%204")
        );
        assert_eq!(
            build_url(DEFAULT_AMLL_DB_SERVER, "qqmusic", "ab/c").as_deref(),
            Some("https://api.amll.dev/v1/lyrics/get?qqMusicId=ab%2Fc")
        );
    }

    #[test]
    fn community_mirror_supports_platform_and_id_placeholders() {
        assert_eq!(
            build_url(
                "https://mirror.invalid/{platform}/{id}.ttml",
                "netease",
                "42"
            )
            .as_deref(),
            Some("https://mirror.invalid/netease/42.ttml")
        );
        assert_eq!(
            build_url("https://mirror.invalid/%p/%s", "qqmusic", "m/id").as_deref(),
            Some("https://mirror.invalid/qq-lyrics/m%2Fid")
        );
        assert!(build_url("ftp://mirror/{id}", "netease", "42").is_none());
    }

    #[test]
    fn official_and_mirror_bodies_are_supported() {
        let official = r#"{"data":{"lyrics":"<tt><p begin=\"1s\" end=\"2s\">line</p></tt>"}}"#;
        assert!(extract_ttml(official).unwrap().contains("<p"));
        assert!(extract_ttml("<tt><p begin=\"1s\">line</p></tt>").is_some());
        assert!(extract_ttml("{\"data\":{}}").is_none());
    }
}
