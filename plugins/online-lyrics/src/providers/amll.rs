use crate::{
    matcher,
    types::{LyricsCandidate, LyricsSearchRequest},
};
pub fn search(
    r: &LyricsSearchRequest,
    timeout: u64,
    mirror: Option<&str>,
) -> Result<Option<LyricsCandidate>, String> {
    let c = super::client(timeout);
    let url = mirror.unwrap_or("https://api.amll.dev/v1/lyrics");
    let Ok(resp) = c
        .get(url)
        .query("title", &r.title)
        .query("artist", &r.artists.join(" "))
        .call()
    else {
        return Ok(None);
    };
    let Ok(v) = resp.into_json::<serde_json::Value>() else {
        return Ok(None);
    };
    let rows = v
        .get("data")
        .and_then(|x| x.as_array())
        .or_else(|| v.as_array());
    let Some(rows) = rows else { return Ok(None) };
    let Some(row) = rows.first() else {
        return Ok(None);
    };
    let Some(text) = row
        .get("ttml")
        .or_else(|| row.get("lyric"))
        .and_then(|x| x.as_str())
    else {
        return Ok(None);
    };
    Ok(matcher::parse_candidate(r, "amll", "ttml", text))
}
