mod cache;
mod ipc;
mod matcher;
mod parser;
mod providers;
mod qrc_des;
mod types;
use serde_json::{Value, json};
use std::io::{self, Read, Write};
use types::{
    CandidatesSearchRequest, FetchCandidateRequest, LyricsSearchRequest, LyricsSearchResult,
};

fn sort_manual_candidates(candidates: &mut [types::LyricsCandidate]) {
    candidates.sort_by_key(|candidate| {
        (
            !candidate.synced,
            !has_words(candidate),
            !candidate.has_translation,
        )
    });
}
fn has_words(candidate: &types::LyricsCandidate) -> bool {
    !candidate.lines.is_empty()
        && candidate.lines.iter().any(|line| {
            line.words
                .as_ref()
                .is_some_and(|w| !w.as_array().is_some_and(Vec::is_empty))
        })
}

#[derive(Clone)]
struct Config {
    sources: Vec<String>,
    inline_translation: bool,
    amll_mirror: Option<String>,
    timeout_ms: u64,
    source_preference: String,
    prefer_word_timed: bool,
    enable_cache: bool,
}
impl Default for Config {
    fn default() -> Self {
        Self {
            sources: vec![
                "netease".into(),
                "kugou".into(),
                "qqmusic".into(),
                "lrclib".into(),
                "amll".into(),
            ],
            inline_translation: false,
            amll_mirror: None,
            timeout_ms: 4000,
            source_preference: "auto".into(),
            prefer_word_timed: true,
            enable_cache: true,
        }
    }
}
fn config(v: &Value) -> Config {
    let mut c = Config::default();
    if let Some(x) = v.get("sources").and_then(Value::as_array) {
        c.sources = x
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect()
    }
    c.inline_translation = v
        .get("inline_translation")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    c.amll_mirror = v
        .get("amll_mirror")
        .and_then(Value::as_str)
        .map(str::to_owned);
    c.timeout_ms = v
        .get("timeout_ms")
        .and_then(Value::as_u64)
        .unwrap_or(4000)
        .min(4000);
    c.source_preference = v.get("source_preference").and_then(Value::as_str).unwrap_or("auto").to_owned();
    c.prefer_word_timed = v.get("prefer_word_timed").and_then(Value::as_bool).unwrap_or(true);
    c.enable_cache = v.get("enable_cache").and_then(Value::as_bool).unwrap_or(true);
    c
}
fn search(r: &LyricsSearchRequest, c: &Config) -> LyricsSearchResult {
    if c.source_preference == "local_only" { return LyricsSearchResult { items: Vec::new() }; }
    let sources = preferred_sources(&c.sources, r, &c.source_preference);
    let manual = r.track_id.starts_with("manual:");
    if !manual {
        if c.enable_cache && let Some(v) = cache::get(r) {
            return LyricsSearchResult { items: v };
        }
    }
    let mut got = if manual {
        let (tx, rx) = std::sync::mpsc::channel();
        let total = sources.len();
        for source in &sources {
            let tx = tx.clone();
            let source = source.clone();
            let req = r.clone();
            let timeout_ms = c.timeout_ms.min(3000);
            let mirror = c.amll_mirror.clone();
            std::thread::spawn(move || {
                let res = providers::fetch(&source, &req, timeout_ms, mirror.as_deref())
                    .ok()
                    .flatten();
                let _ = tx.send(res);
            });
        }
        drop(tx);
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(4500);
        let mut results = Vec::new();
        for _ in 0..total {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            if remaining.is_zero() {
                break;
            }
            match rx.recv_timeout(remaining) {
                Ok(Some(candidate)) => results.push(candidate),
                Ok(None) => {}
                Err(_) => break,
            }
        }
        results
    } else {
        let mut candidates = Vec::new();
        let preferred = r
            .preferred_languages
            .iter()
            .any(|x| x.starts_with("__pref:"));
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(4500);
        for source in &sources {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            if remaining.is_zero() {
                break;
            }
            let timeout = c.timeout_ms.min(remaining.as_millis() as u64).max(1);
            if let Ok(Some(candidate)) =
                providers::fetch(source, r, timeout, c.amll_mirror.as_deref())
            {
                candidates.push(candidate);
                if candidates.last().is_some_and(|candidate| {
                    candidate.synced
                        && (preferred || !c.prefer_word_timed || has_words(candidate))
                }) {
                    break;
                }
            }
        }
        candidates
    };
    for candidate in &mut got {
        if c.inline_translation {
            for line in &mut candidate.lines {
                if let Some(translation) = line.translation.take() {
                    line.text.push('\n');
                    line.text.push_str(&translation);
                }
            }
        }
    }
    if c.prefer_word_timed { sort_manual_candidates(&mut got); }
    if c.enable_cache && !manual && !got.is_empty() {
        cache::put(r, got.clone());
    }
    LyricsSearchResult { items: got }
}
fn preferred_sources(sources: &[String], r: &LyricsSearchRequest, c_pref: &str) -> Vec<String> {
    let preferred = r
        .preferred_languages
        .iter()
        .find_map(|x| x.strip_prefix("__pref:"))
        .or_else(|| (c_pref != "auto" && c_pref != "local_only").then_some(c_pref));
    let mut out = Vec::new();
    if let Some(p) = preferred {
        if sources.iter().any(|s| s == p) {
            out.push(p.to_owned());
        }
    }
    for s in sources {
        if !out.contains(s) {
            out.push(s.clone());
        }
    }
    out
}
fn dispatch(msg: &Value, c: &mut Config) -> Option<Value> {
    let id = msg.get("id").cloned();
    let method = msg.get("method")?.as_str()?;
    let params = &msg["params"];
    match method{"host.ping"=>Some(json!({"jsonrpc":"2.0","method":"plugin.pong"})),"plugin.configure"=>{*c=config(params);id.map(|id|json!({"jsonrpc":"2.0","id":id,"result":{"ok":true}}))},"lyrics.search"=>{let req:LyricsSearchRequest=serde_json::from_value(params.clone()).ok()?;let result=search(&req,c);id.map(|id|json!({"jsonrpc":"2.0","id":id,"result":result}))},"lyrics.search_candidates"=>{let req:CandidatesSearchRequest=serde_json::from_value(params.clone()).ok()?;let items=providers::candidate_search(&req,c.timeout_ms);id.map(|id|json!({"jsonrpc":"2.0","id":id,"result":{"items":items}}))},"lyrics.fetch_candidate"=>{let req:FetchCandidateRequest=serde_json::from_value(params.clone()).ok()?;let mut item=providers::fetch_candidate(&req,c.timeout_ms).ok().flatten();if c.inline_translation{if let Some(candidate)=item.as_mut(){for line in &mut candidate.lines{if let Some(translation)=line.translation.take(){line.text.push('\n');line.text.push_str(&translation);}}}}id.map(|id|json!({"jsonrpc":"2.0","id":id,"result":{"item":item}}))},_=>id.map(|id|json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":"Method not found"}}))}
}
fn run<R: Read, W: Write>(r: &mut R, w: &mut W) -> io::Result<()> {
    let token = std::env::var("SORA_SESSION_TOKEN").unwrap_or_default();
    ipc::write_message(w, &ipc::hello(&token))?;
    let _accepted = ipc::read_message(r)?;
    let ready = ipc::read_message(r)?.unwrap_or(Value::Null);
    let mut c = config(&ready["params"]["config"]);
    while let Some(msg) = ipc::read_message(r)? {
        if let Some(out) = dispatch(&msg, &mut c) {
            ipc::write_message(w, &out)?;
        }
    }
    Ok(())
}
#[cfg(unix)]
fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|x| x == "--version") {
        println!("{}", env!("CARGO_PKG_VERSION"));
        return;
    }
    if args.iter().any(|x| x == "--self-check") {
        println!("online-lyrics self-check ok");
        return;
    }
    let endpoint = std::env::var("SORA_IPC_ENDPOINT").unwrap_or_default();
    if let Some(path) = endpoint.strip_prefix("unix://") {
        match std::os::unix::net::UnixStream::connect(path) {
            Ok(mut s) => {
                if let Ok(mut writer) = s.try_clone() {
                    let _ = run(&mut s, &mut writer);
                }
            }
            Err(e) => eprintln!("IPC connect failed: {e}"),
        }
    } else {
        let stdin = io::stdin();
        let stdout = io::stdout();
        let _ = run(&mut stdin.lock(), &mut stdout.lock());
    }
}
#[cfg(not(unix))]
fn main() {
    if std::env::args().any(|x| x == "--version") {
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
    #[test]
    fn preference_moves_provider_to_front() {
        let sources = vec!["netease".into(), "kugou".into(), "qqmusic".into()];
        for (p, first) in [
            ("__pref:kugou", "kugou"),
            ("__pref:qqmusic", "qqmusic"),
            ("__pref:netease", "netease"),
        ] {
            let r = LyricsSearchRequest {
                track_id: "x".into(),
                title: "x".into(),
                artists: vec![],
                album: None,
                duration_ms: None,
                isrc: None,
                preferred_languages: vec![p.into()],
            };
            assert_eq!(preferred_sources(&sources, &r, "auto")[0], first);
        }
    }
    #[test]
    fn configured_preference_is_used_without_request_override() {
        let sources = vec!["netease".into(), "kugou".into()];
        let r = LyricsSearchRequest { track_id: "x".into(), title: "x".into(), artists: vec![], album: None, duration_ms: None, isrc: None, preferred_languages: vec![] };
        assert_eq!(preferred_sources(&sources, &r, "kugou")[0], "kugou");
        let configured = config(&json!({"enable_cache":false,"prefer_word_timed":false,"source_preference":"local_only"}));
        assert!(!configured.enable_cache);
        assert!(!configured.prefer_word_timed);
        assert!(search(&r, &configured).items.is_empty());
    }
    #[test]
    fn lyrics_search_rpc_roundtrip() {
        let req = LyricsSearchRequest {
            track_id: "z".into(),
            title: "zz".into(),
            artists: vec![],
            album: None,
            duration_ms: None,
            isrc: None,
            preferred_languages: vec![],
        };
        let msg = json!({"jsonrpc":"2.0","id":8,"method":"lyrics.search","params":req});
        let out = dispatch(
            &msg,
            &mut Config {
                sources: vec![],
                ..Config::default()
            },
        )
        .unwrap();
        assert_eq!(out["id"], 8);
        assert!(out["result"]["items"].is_array());
    }

    #[test]
    fn lyrics_search_candidates_rpc_roundtrip() {
        let msg = json!({"jsonrpc":"2.0","id":9,"method":"lyrics.search_candidates","params":{"platform":"unsupported","keyword":"song"}});
        let out = dispatch(&msg, &mut Config::default()).unwrap();
        assert_eq!(out["id"], 9);
        assert!(out["result"]["items"].is_array());
        assert_eq!(out["result"]["items"].as_array().unwrap().len(), 0);
    }

    #[test]
    fn lyrics_fetch_candidate_rpc_roundtrip() {
        let msg = json!({"jsonrpc":"2.0","id":10,"method":"lyrics.fetch_candidate","params":{"platform":"unsupported","id":"x"}});
        let out = dispatch(&msg, &mut Config::default()).unwrap();
        assert_eq!(out["id"], 10);
        assert!(out["result"]["item"].is_null());
    }

    #[test]
    fn manual_search_bypasses_cache_and_sorts_quality() {
        use types::{LyricsCandidate, LyricsV1Line};
        let req = LyricsSearchRequest {
            track_id: "manual:渡口".into(),
            title: "渡口".into(),
            artists: vec![],
            album: None,
            duration_ms: None,
            isrc: None,
            preferred_languages: vec![],
        };
        let cached = LyricsCandidate {
            lyric_id: "cached:old".into(),
            format: "lrc".into(),
            synced: false,
            language: None,
            has_translation: false,
            source_name: "cached".into(),
            attribution: None,
            license_note: None,
            lines: vec![],
        };
        cache::put(&req, vec![cached]);
        let result = search(
            &req,
            &Config {
                sources: vec![],
                ..Config::default()
            },
        );
        assert!(
            result.items.is_empty(),
            "manual search must ignore cached results"
        );

        let line = |words: bool, translation: Option<&str>| LyricsV1Line {
            start_ms: Some(0),
            end_ms: Some(1000),
            text: "line".into(),
            translation: translation.map(str::to_owned),
            romaji: None,
            is_bg: false,
            is_duet: false,
            words: words.then(|| json!([{"start_ms":0,"end_ms":500,"text":"line"}])),
        };
        let mut candidates = vec![
            LyricsCandidate {
                lyric_id: "plain".into(),
                format: "plain".into(),
                synced: false,
                language: None,
                has_translation: false,
                source_name: "x".into(),
                attribution: None,
                license_note: None,
                lines: vec![line(false, None)],
            },
            LyricsCandidate {
                lyric_id: "translated".into(),
                format: "lrc".into(),
                synced: true,
                language: None,
                has_translation: true,
                source_name: "x".into(),
                attribution: None,
                license_note: None,
                lines: vec![line(false, Some("translation"))],
            },
            LyricsCandidate {
                lyric_id: "worded".into(),
                format: "yrc".into(),
                synced: true,
                language: None,
                has_translation: false,
                source_name: "x".into(),
                attribution: None,
                license_note: None,
                lines: vec![line(true, None)],
            },
            LyricsCandidate {
                lyric_id: "best".into(),
                format: "yrc".into(),
                synced: true,
                language: None,
                has_translation: true,
                source_name: "x".into(),
                attribution: None,
                license_note: None,
                lines: vec![line(true, Some("translation"))],
            },
        ];
        sort_manual_candidates(&mut candidates);
        assert_eq!(
            candidates
                .iter()
                .map(|candidate| candidate.lyric_id.as_str())
                .collect::<Vec<_>>(),
            vec!["best", "worded", "translated", "plain"]
        );
    }
    #[test]
    fn auto_quality_order_prefers_word_timing_over_plain_lrc() {
        use types::{LyricsCandidate, LyricsV1Line};
        let candidate = |source: &str, words: bool| LyricsCandidate {
            lyric_id: source.into(),
            format: "lrc".into(),
            synced: true,
            language: None,
            has_translation: false,
            source_name: source.into(),
            attribution: None,
            license_note: None,
            lines: vec![LyricsV1Line {
                start_ms: Some(0),
                end_ms: Some(1000),
                text: "line".into(),
                translation: None,
                romaji: None,
                is_bg: false,
                is_duet: false,
                words: words.then(|| json!([{"start_ms":0,"end_ms":1000,"text":"line"}])),
            }],
        };
        let mut candidates = vec![candidate("plain-lrc", false), candidate("word-qrc", true)];
        sort_manual_candidates(&mut candidates);
        assert_eq!(candidates[0].source_name, "word-qrc");
        assert!(has_words(&candidates[0]));
    }
}
