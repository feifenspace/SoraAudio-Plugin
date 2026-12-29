mod cache;
mod config;
mod ipc;
mod matcher;
mod parser;
mod postprocess;
mod providers;
mod qrc_des;
mod types;

use config::Config;
use serde_json::{Value, json};
use std::io::{self, Read, Write};
use std::time::{Duration, Instant};
use types::{
    CandidatesSearchRequest, FetchCandidateRequest, LyricsCandidate, LyricsSearchRequest,
    LyricsSearchResult,
};

fn has_words(candidate: &LyricsCandidate) -> bool {
    candidate.lines.iter().any(|line| {
        line.words
            .as_ref()
            .and_then(Value::as_array)
            .is_some_and(|words| {
                words.iter().any(|word| {
                    word.get("start_ms")
                        .and_then(Value::as_u64)
                        .is_some_and(|start| {
                            word.get("end_ms")
                                .and_then(Value::as_u64)
                                .is_some_and(|end| end > start)
                        })
                })
            })
    })
}

fn source_rank(candidate: &LyricsCandidate, sources: &[String]) -> usize {
    let source = candidate
        .lyric_id
        .strip_prefix("amll:")
        .and_then(|id| id.split(':').next())
        .unwrap_or(&candidate.source_name);
    sources
        .iter()
        .position(|item| item == source)
        .unwrap_or(sources.len())
}

fn candidate_rank(
    candidate: &LyricsCandidate,
    settings: &Config,
    sources: &[String],
) -> (usize, usize, usize) {
    let word_timed = has_words(candidate);
    let format = if settings.prefer_word_timed && !word_timed {
        "lrc"
    } else {
        candidate.format.as_str()
    };
    (
        settings.format_rank(format),
        usize::from(settings.prefer_word_timed && !word_timed),
        source_rank(candidate, sources),
    )
}

fn sort_candidates(candidates: &mut [LyricsCandidate], settings: &Config, sources: &[String]) {
    candidates.sort_by(|left, right| {
        candidate_rank(left, settings, sources)
            .cmp(&candidate_rank(right, settings, sources))
            .then_with(|| right.has_translation.cmp(&left.has_translation))
    });
}

fn sort_manual_candidates(
    candidates: &mut [LyricsCandidate],
    settings: &Config,
    sources: &[String],
) {
    candidates.sort_by(|left, right| {
        right
            .synced
            .cmp(&left.synced)
            .then_with(|| {
                candidate_rank(left, settings, sources)
                    .cmp(&candidate_rank(right, settings, sources))
            })
            .then_with(|| right.has_translation.cmp(&left.has_translation))
    });
}

fn collect_provider_results(
    rx: &std::sync::mpsc::Receiver<(usize, Vec<LyricsCandidate>)>,
    total_workers: usize,
    deadline: Instant,
    grace: Duration,
) -> Vec<LyricsCandidate> {
    let mut candidates = Vec::new();
    let mut completed_workers = 0;
    let mut grace_deadline = None;
    while completed_workers < total_workers {
        let stop_at = grace_deadline.map_or(deadline, |at: Instant| at.min(deadline));
        let remaining = stop_at.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        match rx.recv_timeout(remaining) {
            Ok((_source_index, mut local)) => {
                completed_workers += 1;
                let has_valid_candidate = local.iter().any(|candidate| !candidate.lines.is_empty());
                candidates.append(&mut local);
                if has_valid_candidate && grace_deadline.is_none() {
                    grace_deadline = Some(Instant::now() + grace);
                }
            }
            Err(_) => break,
        }
    }
    candidates
}

fn request_preference(request: &LyricsSearchRequest) -> Option<&str> {
    request
        .preferred_languages
        .iter()
        .find_map(|value| value.strip_prefix("__pref:"))
}

fn append_ttml_alternative(
    candidates: &mut Vec<LyricsCandidate>,
    platform_track_ids: &[String],
    source: &str,
    settings: &Config,
    timeout_ms: u64,
) {
    if !settings.enable_online_ttml || !matches!(source, "netease" | "qqmusic") {
        return;
    }
    for id in platform_track_ids {
        if let Some(ttml) =
            providers::amll::fetch_by_id(source, id, &settings.amll_db_server, timeout_ms)
        {
            candidates.push(ttml);
            break;
        }
    }
}

fn apply_postprocess(candidate: &mut LyricsCandidate, settings: &Config) {
    postprocess::apply(
        &mut candidate.lines,
        settings.detect_background_lyrics,
        settings.clean_unintentional_overlaps,
        settings.normalize_spaces,
        settings.auto_generate_word_by_word,
    );
}

fn inline_translation(candidate: &mut LyricsCandidate) {
    for line in &mut candidate.lines {
        if let Some(translation) = line.translation.take() {
            line.text.push('\n');
            line.text.push_str(&translation);
        }
    }
}

fn search(request: &LyricsSearchRequest, settings: &Config) -> LyricsSearchResult {
    if settings.source_preference == "local_only" {
        return LyricsSearchResult { items: Vec::new() };
    }
    let is_manual = request.track_id.starts_with("manual:");
    let force_refresh = request
        .preferred_languages
        .iter()
        .any(|language| language == "__refresh");
    let items = cache::get_or_compute(
        request,
        settings,
        is_manual || force_refresh,
        !is_manual,
        || search_uncached(request, settings, is_manual),
    );
    LyricsSearchResult { items }
}

fn search_uncached(
    request: &LyricsSearchRequest,
    settings: &Config,
    is_manual: bool,
) -> Vec<LyricsCandidate> {
    let sources = settings.ordered_sources(request_preference(request));
    if sources.is_empty() {
        return Vec::new();
    }
    // Providers start together. Once a valid lyric candidate arrives, allow
    // a short window for a preferred or word-timed result, then return without
    // waiting for unrelated slow providers.
    const HIT_GRACE: Duration = Duration::from_millis(300);
    let total_ms = settings.request_timeout_ms.clamp(1_000, 2_500);
    let provider_timeout_ms = settings.request_timeout_ms.clamp(300, 700);
    let deadline = Instant::now() + Duration::from_millis(total_ms);
    let (tx, rx) = std::sync::mpsc::channel::<(usize, Vec<LyricsCandidate>)>();
    let total_workers = sources.len();
    for (source_index, source) in sources.iter().enumerate() {
        let tx = tx.clone();
        let source = source.clone();
        let request = request.clone();
        let settings = settings.clone();
        std::thread::spawn(move || {
            let mut local = Vec::new();
            let remaining_ms = deadline
                .saturating_duration_since(Instant::now())
                .as_millis() as u64;
            if remaining_ms > 0 {
                let timeout_ms = provider_timeout_ms.min(remaining_ms).max(1);
                if let Ok(Some(result)) =
                    providers::fetch(&source, &request, timeout_ms, &settings.format_order)
                {
                    let mut primary = result
                        .candidate
                        .filter(|candidate| !candidate.lines.is_empty());
                    if !primary.as_ref().is_some_and(has_words) {
                        let ttml_budget = deadline
                            .saturating_duration_since(Instant::now())
                            .as_millis() as u64;
                        if ttml_budget >= 50 {
                            append_ttml_alternative(
                                &mut local,
                                &result.platform_track_ids,
                                &source,
                                &settings,
                                ttml_budget.min(200),
                            );
                        }
                    }
                    if let Some(candidate) = primary.take() {
                        local.push(candidate);
                    }
                }
            }
            let _ = tx.send((source_index, local));
        });
    }
    drop(tx);
    let mut candidates = collect_provider_results(&rx, total_workers, deadline, HIT_GRACE);

    for candidate in &mut candidates {
        apply_postprocess(candidate, settings);
        if settings.inline_translation {
            inline_translation(candidate);
        }
    }
    if is_manual {
        sort_manual_candidates(&mut candidates, settings, &sources);
    } else {
        sort_candidates(&mut candidates, settings, &sources);
    }
    candidates
}

fn fetch_candidate(request: &FetchCandidateRequest, settings: &Config) -> Option<LyricsCandidate> {
    if settings.source_preference == "local_only"
        || !settings
            .source_order
            .iter()
            .any(|source| source == &request.platform)
    {
        return None;
    }
    let mut candidates =
        providers::fetch_candidate(request, settings.request_timeout_ms, &settings.format_order)
            .ok()
            .flatten()
            .into_iter()
            .collect::<Vec<_>>();
    if settings.enable_online_ttml && matches!(request.platform.as_str(), "netease" | "qqmusic") {
        let mut ids = Vec::new();
        if request.platform == "qqmusic"
            && let Some(mid) = request.mid.as_ref().filter(|mid| !mid.is_empty())
        {
            ids.push(mid.clone());
        }
        if !request.id.is_empty() && !ids.contains(&request.id) {
            ids.push(request.id.clone());
        }
        append_ttml_alternative(
            &mut candidates,
            &ids,
            &request.platform,
            settings,
            settings.request_timeout_ms,
        );
    }
    for candidate in &mut candidates {
        apply_postprocess(candidate, settings);
        if settings.inline_translation {
            inline_translation(candidate);
        }
    }
    let sources = settings.ordered_sources(None);
    sort_candidates(&mut candidates, settings, &sources);
    candidates.into_iter().next()
}

fn dispatch(message: &Value, settings: &mut Config) -> Option<Value> {
    let id = message.get("id").cloned();
    let method = message.get("method")?.as_str()?;
    let params = &message["params"];
    match method {
        "host.ping" => Some(json!({"jsonrpc":"2.0","method":"plugin.pong"})),
        "plugin.configure" => {
            *settings = Config::from_value(params);
            id.map(|id| json!({"jsonrpc":"2.0","id":id,"result":{"ok":true}}))
        }
        "lyrics.search" => {
            let request: LyricsSearchRequest = serde_json::from_value(params.clone()).ok()?;
            let result = search(&request, settings);
            id.map(|id| json!({"jsonrpc":"2.0","id":id,"result":result}))
        }
        "lyrics.search_candidates" => {
            let request: CandidatesSearchRequest = serde_json::from_value(params.clone()).ok()?;
            let allowed = settings.source_preference != "local_only"
                && settings
                    .source_order
                    .iter()
                    .any(|source| source == &request.platform);
            let items = if allowed {
                providers::candidate_search(&request, settings.request_timeout_ms)
            } else {
                Vec::new()
            };
            id.map(|id| json!({"jsonrpc":"2.0","id":id,"result":{"items":items}}))
        }
        "lyrics.fetch_candidate" => {
            let request: FetchCandidateRequest = serde_json::from_value(params.clone()).ok()?;
            let item = fetch_candidate(&request, settings);
            id.map(|id| json!({"jsonrpc":"2.0","id":id,"result":{"item":item}}))
        }
        _ => id.map(|id| {
            json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":"Method not found"}})
        }),
    }
}

fn run<R: Read, W: Write>(reader: &mut R, writer: &mut W) -> io::Result<()> {
    let token = std::env::var("SORA_SESSION_TOKEN").unwrap_or_default();
    ipc::write_message(writer, &ipc::hello(&token))?;
    let _accepted = ipc::read_message(reader)?;
    let ready = ipc::read_message(reader)?.unwrap_or(Value::Null);
    let mut settings = Config::from_value(&ready["params"]["config"]);
    while let Some(message) = ipc::read_message(reader)? {
        if let Some(response) = dispatch(&message, &mut settings) {
            ipc::write_message(writer, &response)?;
        }
    }
    Ok(())
}

#[cfg(unix)]
fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|arg| arg == "--version") {
        println!("{}", env!("CARGO_PKG_VERSION"));
        return;
    }
    if args.iter().any(|arg| arg == "--self-check") {
        println!("online-lyrics self-check ok");
        return;
    }
    let endpoint = std::env::var("SORA_IPC_ENDPOINT").unwrap_or_default();
    if let Some(path) = endpoint.strip_prefix("unix://") {
        match std::os::unix::net::UnixStream::connect(path) {
            Ok(mut stream) => {
                if let Ok(mut writer) = stream.try_clone() {
                    let _ = run(&mut stream, &mut writer);
                }
            }
            Err(error) => eprintln!("IPC connect failed: {error}"),
        }
    } else {
        let stdin = io::stdin();
        let stdout = io::stdout();
        let _ = run(&mut stdin.lock(), &mut stdout.lock());
    }
}

#[cfg(not(unix))]
fn main() {
    if std::env::args().any(|arg| arg == "--version") {
        println!("{}", env!("CARGO_PKG_VERSION"));
        return;
    }
    let stdin = io::stdin();
    let stdout = io::stdout();
    let _ = run(&mut stdin.lock(), &mut stdout.lock());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn candidate(lyric_id: &str, format: &str, source: &str, word_timed: bool) -> LyricsCandidate {
        LyricsCandidate {
            lyric_id: lyric_id.into(),
            format: format.into(),
            synced: true,
            language: None,
            has_translation: false,
            source_name: source.into(),
            attribution: None,
            license_note: None,
            lines: vec![types::LyricsV1Line {
                start_ms: Some(0),
                end_ms: Some(1000),
                text: "line".into(),
                translation: None,
                romaji: None,
                is_bg: false,
                is_duet: false,
                words: word_timed.then(|| {
                    json!([{
                        "start_ms": 0,
                        "end_ms": 1000,
                        "text": "line"
                    }])
                }),
            }],
            platform_track_ids: Vec::new(),
        }
    }

    #[test]
    fn provider_routing_and_format_priority_follow_configuration() {
        let mut settings = Config::from_value(&json!({
            "source_order": "qqmusic,netease",
            "format_order": "qrc,yrc,lrc"
        }));
        assert_eq!(settings.ordered_sources(None), ["qqmusic", "netease"]);
        let mut items = vec![
            candidate("netease:1", "yrc", "netease", true),
            candidate("qqmusic:2", "qrc", "qqmusic", true),
        ];
        sort_candidates(&mut items, &settings, &settings.source_order);
        assert_eq!(items[0].format, "qrc");

        settings.format_order = vec!["yrc".into(), "qrc".into()];
        sort_candidates(&mut items, &settings, &settings.source_order);
        assert_eq!(items[0].format, "yrc");
    }

    #[test]
    fn selected_source_preference_also_breaks_equal_format_ties() {
        let settings = Config::from_value(&json!({
            "source_preference": "qqmusic",
            "source_order": "netease,qqmusic",
            "format_order": "lrc"
        }));
        let mut items = vec![
            candidate("netease:1", "lrc", "netease", false),
            candidate("qqmusic:2", "lrc", "qqmusic", false),
        ];
        let effective_order = settings.ordered_sources(None);
        sort_candidates(&mut items, &settings, &effective_order);
        assert_eq!(items[0].source_name, "qqmusic");
    }

    #[test]
    fn word_timed_preference_demotes_non_word_timed_higher_format() {
        let settings = Config::default();
        let mut items = vec![
            candidate("ttml-no-words", "ttml", "amll", false),
            candidate("yrc-words", "yrc", "netease", true),
        ];
        sort_candidates(&mut items, &settings, &settings.source_order);
        assert_eq!(items[0].lyric_id, "yrc-words");
    }

    #[test]
    fn local_only_and_removed_provider_disable_network_routes() {
        let mut settings = Config::from_value(&json!({"source_order":"netease"}));
        let candidate_request = CandidatesSearchRequest {
            platform: "qqmusic".into(),
            keyword: "song".into(),
            duration_ms: None,
        };
        let message = json!({"jsonrpc":"2.0","id":9,"method":"lyrics.search_candidates","params":candidate_request});
        let response = dispatch(&message, &mut settings).unwrap();
        assert_eq!(response["result"]["items"].as_array().unwrap().len(), 0);
        settings.source_preference = "local_only".into();
        assert!(
            search(
                &LyricsSearchRequest {
                    track_id: "local-only-test".into(),
                    title: "song".into(),
                    artists: vec![],
                    album: None,
                    duration_ms: None,
                    isrc: None,
                    preferred_languages: vec![],
                },
                &settings
            )
            .items
            .is_empty()
        );
    }

    #[test]
    fn configure_hot_reloads_settings() {
        let mut settings = Config::default();
        let response = dispatch(
            &json!({
                "jsonrpc":"2.0",
                "id":1,
                "method":"plugin.configure",
                "params":{
                    "source_order":"lrclib",
                    "normalize_spaces":false,
                    "request_timeout_ms":5000
                }
            }),
            &mut settings,
        )
        .unwrap();
        assert_eq!(response["result"]["ok"], true);
        assert_eq!(settings.source_order, ["lrclib"]);
        assert!(!settings.normalize_spaces);
        assert_eq!(settings.request_timeout_ms, 5000);
    }

    #[test]
    fn lyrics_search_rpc_roundtrip() {
        let request = LyricsSearchRequest {
            track_id: "rpc-search-test".into(),
            title: "song".into(),
            artists: vec![],
            album: None,
            duration_ms: None,
            isrc: None,
            preferred_languages: vec![],
        };
        let message = json!({"jsonrpc":"2.0","id":8,"method":"lyrics.search","params":request});
        let mut settings = Config::from_value(&json!({"source_order":""}));
        let output = dispatch(&message, &mut settings).unwrap();
        assert_eq!(output["id"], 8);
        assert!(output["result"]["items"].is_array());
        assert!(output["result"]["items"].as_array().unwrap().is_empty());
    }

    #[test]
    fn lyrics_fetch_candidate_rpc_roundtrip() {
        let message = json!({
            "jsonrpc":"2.0",
            "id":10,
            "method":"lyrics.fetch_candidate",
            "params":{"platform":"unsupported","id":"x"}
        });
        let mut settings = Config::default();
        let output = dispatch(&message, &mut settings).unwrap();
        assert_eq!(output["id"], 10);
        assert!(output["result"]["item"].is_null());
    }

    #[test]
    fn word_timed_candidates_are_ranked_ahead_in_manual_choices() {
        let settings = Config::default();
        let mut items = vec![
            candidate("lrc", "lrc", "lrclib", false),
            candidate("yrc", "yrc", "netease", true),
        ];
        sort_manual_candidates(&mut items, &settings, &settings.source_order);
        assert_eq!(items[0].lyric_id, "yrc");
    }

    #[test]
    fn synced_hit_returns_after_grace_without_waiting_for_slow_providers() {
        let (tx, rx) = std::sync::mpsc::channel();
        tx.send((0, vec![candidate("fast", "lrc", "qqmusic", false)]))
            .unwrap();
        let slow_tx = tx.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(500));
            let _ = slow_tx.send((1, Vec::new()));
        });
        drop(tx);

        let started = Instant::now();
        let found = collect_provider_results(
            &rx,
            2,
            started + Duration::from_secs(2),
            Duration::from_millis(40),
        );
        assert_eq!(found.len(), 1);
        assert!(started.elapsed() < Duration::from_millis(250));
    }

    #[test]
    #[ignore = "live provider timing probe"]
    fn live_provider_timing_probe_for_requested_tracks() {
        let settings = Config::default();
        for (title, artist) in [("晴天", "周杰伦"), ("明月夜", "张国荣")] {
            let request = LyricsSearchRequest {
                track_id: format!("live:{title}"),
                title: title.into(),
                artists: vec![artist.into()],
                album: None,
                duration_ms: None,
                isrc: None,
                preferred_languages: Vec::new(),
            };
            for source in ["qqmusic", "kugou", "netease"] {
                let search_started = Instant::now();
                let search_candidates =
                    providers::search_candidates(source, &format!("{title} {artist}"), None, 500);
                let search_ms = search_started.elapsed().as_millis();
                let started = Instant::now();
                let matched = providers::fetch(source, &request, 900, &settings.format_order)
                    .ok()
                    .flatten()
                    .and_then(|result| result.candidate)
                    .is_some_and(|candidate| !candidate.lines.is_empty());
                if !matched {
                    for candidate in search_candidates.iter().take(3) {
                        eprintln!(
                            "  candidate title={} artists={:?} duration_ms={:?} score={:.3}",
                            candidate.title,
                            candidate.artists,
                            candidate.duration_ms,
                            matcher::score(
                                &request,
                                &candidate.title,
                                &candidate.artists,
                                candidate.album.as_deref(),
                                candidate.duration_ms,
                            )
                        );
                    }
                    if source == "netease" {
                        let title_only = providers::search_candidates(source, title, None, 500);
                        eprintln!("  title-only candidate count={}", title_only.len());
                        for candidate in title_only.iter().take(5) {
                            eprintln!(
                                "  title-only title={} artists={:?} score={:.3}",
                                candidate.title,
                                candidate.artists,
                                matcher::score(
                                    &request,
                                    &candidate.title,
                                    &candidate.artists,
                                    candidate.album.as_deref(),
                                    candidate.duration_ms,
                                )
                            );
                        }
                        let alternate = providers::search_candidates(
                            source,
                            &format!("{artist} {title}"),
                            None,
                            500,
                        );
                        eprintln!("  artist-first candidate count={}", alternate.len());
                        for candidate in alternate.iter().take(5) {
                            eprintln!(
                                "  artist-first title={} artists={:?} duration_ms={:?} score={:.3}",
                                candidate.title,
                                candidate.artists,
                                candidate.duration_ms,
                                matcher::score(
                                    &request,
                                    &candidate.title,
                                    &candidate.artists,
                                    candidate.album.as_deref(),
                                    candidate.duration_ms,
                                )
                            );
                        }
                    }
                }
                eprintln!(
                    "live lyric probe title={title} source={source} candidates={} search_ms={search_ms} matched={matched} fetch_wall_ms={}",
                    search_candidates.len(),
                    started.elapsed().as_millis()
                );
            }
        }
    }
}
