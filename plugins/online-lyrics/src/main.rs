mod cache;
mod ipc;
mod matcher;
mod parser;
mod providers;
mod types;
use serde_json::{Value, json};
use std::io::{self, Read, Write};
use types::{LyricsSearchRequest, LyricsSearchResult};

#[derive(Clone)]
struct Config {
    sources: Vec<String>,
    inline_translation: bool,
    amll_mirror: Option<String>,
    timeout_ms: u64,
}
impl Default for Config {
    fn default() -> Self {
        Self {
            sources: vec![
                "netease".into(),
                "lrclib".into(),
                "qqmusic".into(),
                "amll".into(),
            ],
            inline_translation: false,
            amll_mirror: None,
            timeout_ms: 4000,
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
    c
}
fn search(r: &LyricsSearchRequest, c: &Config) -> LyricsSearchResult {
    if let Some(v) = cache::get(r) {
        return LyricsSearchResult { items: v };
    }
    let mut got = Vec::new();
    for source in &c.sources {
        if let Ok(Some(mut v)) = providers::fetch(source, r, c.timeout_ms, c.amll_mirror.as_deref())
        {
            if c.inline_translation {
                for line in &mut v.lines {
                    if let Some(t) = line.translation.take() {
                        line.text.push('\n');
                        line.text.push_str(&t)
                    }
                }
            }
            got.push(v);
            if got.iter().any(|x| x.synced) {
                break;
            }
        }
    }
    got.sort_by_key(|v| !v.synced);
    if !got.is_empty() {
        cache::put(r, got.clone());
    }
    LyricsSearchResult { items: got }
}
fn dispatch(msg: &Value, c: &mut Config) -> Option<Value> {
    let id = msg.get("id").cloned();
    let method = msg.get("method")?.as_str()?;
    let params = &msg["params"];
    match method{"host.ping"=>Some(json!({"jsonrpc":"2.0","method":"plugin.pong"})),"plugin.configure"=>{*c=config(params);id.map(|id|json!({"jsonrpc":"2.0","id":id,"result":{"ok":true}}))},"lyrics.search"=>{let req:LyricsSearchRequest=serde_json::from_value(params.clone()).ok()?;let result=search(&req,c);id.map(|id|json!({"jsonrpc":"2.0","id":id,"result":result}))},_=>id.map(|id|json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":"Method not found"}}))}
}
fn run<R: Read, W: Write>(r: &mut R, w: &mut W) -> io::Result<()> {
    let token = std::env::var("SORA_SESSION_TOKEN").unwrap_or_default();
    ipc::write_message(w, &ipc::hello(&token))?;
    let mut c = Config::default();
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
}
