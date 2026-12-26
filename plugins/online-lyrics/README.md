# SoraAudio Online Lyrics

Online Lyrics is an external Rust plugin that searches NetEase Cloud Music, QQ Music, Kugou, and LRCLIB. It parses LRC, YRC, QRC, KRC, and TTML into the common LyricsCandidate model and returns timestamped lines, translations, romanization, background markers, and word timing when available.

The implementation is maintained in this repository. It uses ureq with Rustls for HTTPS and adds no OpenSSL dependency.

## Settings

SoraAudio reads each settings_schema entry from manifest.toml and renders the controls under **Settings → Plugins → Online Lyrics → Configure**. Settings are applied through plugin.configure; changing a value does not require restarting the plugin.

| Key | Control | Default | Behavior |
| --- | --- | --- | --- |
| source_preference | select | auto | auto uses source_order; qqmusic, kugou, or netease moves that enabled provider first; local_only sends no online requests. |
| source_order | string | netease,qqmusic,kugou,lrclib | Comma-separated provider request order. Supported names: netease, qqmusic, kugou, lrclib. Removing a name disables it. An empty value disables every provider. |
| format_order | string | ttml,yrc,qrc,krc,lrc | Comma-separated format preference. Supported names: ttml, yrc, qrc, krc, lrc. Invalid names are ignored; an empty or unusable value restores the default order. |
| prefer_word_timed | boolean | true | Gives real word timestamps preference. A candidate without word timing is ranked as line-timed LRC for selection. |
| enable_online_ttml | boolean | true | Tries AMLL TTML DB by matched NetEase or QQ Music song ID. A miss or request error falls back to provider lyrics. |
| amll_db_server | string | https://api.amll.dev/v1/lyrics/get?{query} | AMLL URL template; see the placeholder reference below. |
| detect_background_lyrics | boolean | true | Marks a line wrapped entirely in (...) or （...） as background vocals. Existing TTML background markers remain intact. |
| auto_generate_word_by_word | boolean | false | Estimates word timestamps for rows with line timing but no word array. CJK is split by character; other text is split into words. |
| clean_unintentional_overlaps | boolean | true | Trims a main vocal row when it overlaps the next main row by at most 750 ms. Nearby background row boundaries are aligned with their main row. Duet and background overlaps are kept. |
| normalize_spaces | boolean | true | Trims line edges, collapses repeated whitespace, and removes accidental spaces between adjacent CJK characters. English word separators are retained in lines and word fragments. |
| enable_cache | boolean | true | Enables a bounded in-memory result cache. |
| request_timeout_ms | number | 4500 | Request timeout in milliseconds. The schema bounds it to 1000–15000 in 500 ms steps. |

The AMLL URL template supports:

| Placeholder | Expands to |
| --- | --- |
| {query} | ncmMusicId=<encoded-id> for NetEase or qqMusicId=<encoded-id> for QQ Music |
| {id} | Percent-encoded platform song ID |
| {platform} | netease or qqmusic |
| %s | Percent-encoded platform song ID, for existing mirror templates |
| %p | ncm-lyrics or qq-lyrics, for existing mirror path templates |

For example, the default URL uses the official API. A community mirror can use an address such as https://mirror.example/%p/%s. Only HTTP and HTTPS URLs are accepted.

## Search and selection

The configured provider list controls which sources are contacted and their request order. A selected source_preference or request-level provider hint can move an enabled source to the front; neither can re-enable a provider removed from source_order.

Each provider uses format_order when it has multiple lyric formats. The aggregator then ranks returned candidates by format, real word timing when requested, and configured source order. For NetEase and QQ Music, a matched platform ID also triggers the AMLL lookup when enabled. QQ Music IDs are tried in mirror-key order using both mid and the numeric song ID. A usable TTML candidate joins the same format ranking as provider results.

local_only and an empty provider order return without network requests. Candidate search and explicit candidate fetch also respect provider removal. Cache entries include all output-affecting settings, including source and format order, AMLL enablement and template, post-processing options, inline translation, and timeout. A hot-reloaded setting change therefore does not reuse a result produced under the old settings.

## Post-processing pipeline

src/postprocess.rs keeps transformations independent from network providers and parsers. apply runs the enabled passes in this order:

1. detect_background_lyrics sets is_bg only for a complete, non-empty parenthesized row. It never clears an existing source marker.
2. normalize_spaces trims and compresses row text, translation, romanization, and word fragments. It removes spaces between adjacent CJK characters and retains a single separator between English word fragments.
3. auto_generate_word_by_word leaves non-empty source word arrays alone. It uses a valid row end or the next timestamp in the same background/main group. CJK code points become single tokens; contiguous non-CJK alphanumeric text becomes a word token, with punctuation kept beside its token. Token duration is proportional to visible token length and the final token ends exactly at the row boundary.
4. When clean_unintentional_overlaps is enabled, rows are stably time-sorted, close background boundaries are aligned to a nearby overlapping main row, and a main row is shortened only for an overlap of at most 750 ms. Rows marked is_bg or is_duet are not shortened.

New transformations should operate on LyricsV1Line and keep source timing and flags where they already carry useful information. Add a focused unit test in postprocess.rs for each behavior, then call it from apply so every provider follows the same pipeline.

## RPC and source development

The plugin speaks JSON-RPC 2.0 over the Core Content-Length IPC framing:

- lyrics.search resolves the configured providers and returns ranked items.
- lyrics.search_candidates lists human-selectable song matches for an enabled provider.
- lyrics.fetch_candidate fetches the selected platform ID and applies the same post-processing and AMLL enhancement rules.

Relevant files:

- src/config.rs: defaults, validation, provider and format order, cache fingerprint material.
- src/providers/: provider search and format parsing adapters; providers::client creates the shared Rustls HTTP agent.
- src/providers/amll.rs: AMLL URL expansion, response extraction, and TTML parsing for known platform IDs.
- src/parser.rs: LRC, YRC, QRC, KRC, and TTML conversion.
- src/postprocess.rs: background detection, overlap cleanup, spacing, and estimated word timing.
- src/matcher.rs: metadata candidate scoring and common candidate construction.
- src/cache.rs: bounded cache with request and output-configuration fingerprinting.
- src/main.rs: RPC dispatch and source/format candidate routing.

For a new source, add candidate search and fetch functions in a provider module, register it in providers/mod.rs, add its name to config.rs validation, and expose it through source_order documentation and schema descriptions. Handle missing fields and unsuccessful responses as an empty result so another enabled source can run. Keep provider attribution and format names in the common model.

## Build, test, and package

    cargo test --manifest-path plugins/online-lyrics/Cargo.toml
    ./scripts/package-plugin.sh online-lyrics
    ldd plugins/online-lyrics/target/release/soraaudio-online-lyrics

The package script creates a Linux archive and SHA-256 sidecar under dist/. Check the release executable with ldd; it should not list libssl or libcrypto.
