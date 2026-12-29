//! Minimal HTTP/1.1 SOAP 1.1 client for UPnP AVTransport and ConnectionManager.

use crate::ssdp::{extract_tag, xml_escape};
use std::io::{self, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

const HTTP_TIMEOUT: Duration = Duration::from_secs(3);

pub fn split_http_url(url: &str) -> io::Result<(&str, &str)> {
    let rest = url.strip_prefix("http://").ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidInput, "only http:// URLs supported")
    })?;
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    Ok((host, path))
}

fn connect_host(host_port: &str) -> io::Result<TcpStream> {
    let target = if host_port.contains(':') {
        host_port.to_owned()
    } else {
        format!("{host_port}:80")
    };
    let address = target.to_socket_addrs()?.next().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::AddrNotAvailable,
            "host resolved to no addresses",
        )
    })?;
    let stream = TcpStream::connect_timeout(&address, HTTP_TIMEOUT)?;
    let _ = stream.set_read_timeout(Some(HTTP_TIMEOUT));
    let _ = stream.set_write_timeout(Some(HTTP_TIMEOUT));
    Ok(stream)
}

/// Checks whether the HTTP endpoint advertised by an SSDP device is reachable.
pub fn probe_url(url: &str, timeout: Duration) -> bool {
    let Ok((host, path)) = split_http_url(url) else {
        return false;
    };
    let target = if host.contains(':') {
        host.to_owned()
    } else {
        format!("{host}:80")
    };
    let Ok(addresses) = target.to_socket_addrs() else {
        return false;
    };
    for address in addresses {
        let Ok(mut stream) = TcpStream::connect_timeout(&address, timeout) else {
            continue;
        };
        if stream.set_read_timeout(Some(timeout)).is_err()
            || stream.set_write_timeout(Some(timeout)).is_err()
        {
            continue;
        }
        let request = format!("GET /{path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n");
        if stream.write_all(request.as_bytes()).is_err() {
            continue;
        }
        if let Ok((headers, _)) = read_http_response(&mut stream) {
            let status = headers.lines().next().unwrap_or("");
            if status.split_whitespace().nth(1) == Some("200") {
                return true;
            }
        }
    }
    false
}

fn content_length(headers: &str) -> Option<usize> {
    headers.lines().find_map(|line| {
        let (name, value) = line.split_once(':')?;
        if name.trim().eq_ignore_ascii_case("content-length") {
            value.trim().parse::<usize>().ok()
        } else {
            None
        }
    })
}

fn read_http_response(stream: &mut TcpStream) -> io::Result<(String, String)> {
    let mut raw = Vec::new();
    let mut chunk = [0u8; 4096];
    let header_end = loop {
        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos;
        }
        if raw.len() > 64 * 1024 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "HTTP response headers exceed 64 KiB",
            ));
        }
        let n = stream.read(&mut chunk)?;
        if n == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "EOF before HTTP headers completed",
            ));
        }
        raw.extend_from_slice(&chunk[..n]);
    };

    let headers = String::from_utf8_lossy(&raw[..header_end]).into_owned();
    let mut body = raw[header_end + 4..].to_vec();

    if let Some(expected) = content_length(&headers) {
        while body.len() < expected {
            let n = stream.read(&mut chunk)?;
            if n == 0 {
                break;
            }
            body.extend_from_slice(&chunk[..n]);
        }
        body.truncate(expected);
        return Ok((headers, String::from_utf8_lossy(&body).into_owned()));
    }

    if is_chunked(&headers) {
        while !body.starts_with(b"0\r\n\r\n") && !body.windows(7).any(|w| w == b"\r\n0\r\n\r\n") {
            let n = stream.read(&mut chunk)?;
            if n == 0 {
                break;
            }
            body.extend_from_slice(&chunk[..n]);
        }
        let decoded = decode_chunked_body(&String::from_utf8_lossy(&body));
        return Ok((headers, decoded));
    }

    let _ = stream.read_to_end(&mut body);
    Ok((headers, String::from_utf8_lossy(&body).into_owned()))
}

pub fn http_get(url: &str) -> io::Result<String> {
    let (host, path) = split_http_url(url)?;
    let mut stream = connect_host(host)?;
    write!(
        stream,
        "GET /{path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n"
    )?;
    let (_headers, body) = read_http_response(&mut stream)?;
    Ok(body)
}

fn is_chunked(headers: &str) -> bool {
    headers.lines().any(|line| {
        line.to_ascii_lowercase().starts_with("transfer-encoding:")
            && line.to_ascii_lowercase().contains("chunked")
    })
}

pub fn decode_chunked_body(raw: &str) -> String {
    let mut rest = raw;
    let mut decoded = Vec::new();
    loop {
        let Some((size, remaining)) = rest.split_once("\r\n") else {
            break;
        };
        let size = size.split(';').next().unwrap_or("").trim();
        let Ok(size) = usize::from_str_radix(size, 16) else {
            break;
        };
        if size == 0 {
            break;
        }
        if remaining.len() < size || remaining.as_bytes().get(size..size + 2) != Some(b"\r\n") {
            break;
        }
        decoded.extend_from_slice(&remaining.as_bytes()[..size]);
        rest = &remaining[size + 2..];
    }
    String::from_utf8_lossy(&decoded).into_owned()
}

pub fn negotiate_mime_type(requested: &str, supported: &[String]) -> String {
    if let Some(found) = supported
        .iter()
        .find(|mime| mime.eq_ignore_ascii_case(requested))
    {
        return found.clone();
    }
    let alias = match requested.to_ascii_lowercase().as_str() {
        "audio/wav" => "audio/x-wav",
        "audio/x-wav" => "audio/wav",
        "audio/flac" => "audio/x-flac",
        "audio/x-flac" => "audio/flac",
        "audio/dsf" => "audio/x-dsf",
        "audio/x-dsf" => "audio/dsf",
        "audio/dff" => "audio/x-dff",
        "audio/x-dff" => "audio/dff",
        "audio/aiff" => "audio/x-aiff",
        "audio/x-aiff" => "audio/aiff",
        "audio/alac" => "audio/x-alac",
        "audio/x-alac" => "audio/alac",
        "audio/mp4" => "audio/m4a",
        "audio/m4a" => "audio/mp4",
        _ => return requested.to_owned(),
    };
    supported
        .iter()
        .find(|mime| mime.eq_ignore_ascii_case(alias))
        .cloned()
        .unwrap_or_else(|| requested.to_owned())
}

pub fn soap_envelope(service: &str, action: &str, inner_xml: &str) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\
<s:Envelope xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\" s:encodingStyle=\"http://schemas.xmlsoap.org/soap/encoding/\">\
<s:Body><u:{action} xmlns:u=\"{service}\">{inner_xml}</u:{action}></s:Body></s:Envelope>"
    )
}

pub fn soap_post(
    control_url: &str,
    service: &str,
    action: &str,
    inner_xml: &str,
) -> io::Result<String> {
    let (host, path) = split_http_url(control_url)?;
    let body = soap_envelope(service, action, inner_xml);
    let mut stream = connect_host(host)?;
    write!(
        stream,
        "POST /{path} HTTP/1.1\r\nHost: {host}\r\nContent-Type: text/xml; charset=\"utf-8\"\r\nSOAPACTION: \"{service}#{action}\"\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )?;
    let (headers, response_body) = read_http_response(&mut stream)?;
    let status = headers.lines().next().unwrap_or("");
    if !status.contains(" 200") && !status.contains(" 201") {
        let code = extract_tag(&response_body, "errorCode");
        return Err(io::Error::other(if code.is_empty() {
            format!("UPnP HTTP failure {status}: {response_body}")
        } else {
            format!(
                "UPnP error {code}: {}",
                extract_tag(&response_body, "errorDescription")
            )
        }));
    }
    Ok(response_body)
}

#[cfg(test)]
pub fn didl_lite_with_size(
    title: &str,
    artist: &str,
    stream_url: &str,
    mime_type: &str,
    file_size_bytes: Option<u64>,
) -> String {
    didl_lite_full(
        title,
        artist,
        "",
        stream_url,
        mime_type,
        file_size_bytes,
        None,
    )
}

pub fn didl_lite_full(
    title: &str,
    artist: &str,
    album: &str,
    stream_url: &str,
    mime_type: &str,
    file_size_bytes: Option<u64>,
    duration_ms: Option<u64>,
) -> String {
    let size_attr = file_size_bytes
        .map(|size| format!(" size=\"{size}\""))
        .unwrap_or_default();
    let duration_attr = duration_ms
        .filter(|duration| *duration > 0)
        .map(|duration| format!(" duration=\"{}\"", format_ms_to_hms(duration)))
        .unwrap_or_default();
    let album_element = if album.is_empty() {
        String::new()
    } else {
        format!("<upnp:album>{}</upnp:album>", xml_escape(album))
    };
    format!(
        "<DIDL-Lite xmlns=\"urn:schemas-upnp-org:metadata-1-0/DIDL-Lite/\" xmlns:dc=\"http://purl.org/dc/elements/1.1/\" xmlns:upnp=\"urn:schemas-upnp-org:metadata-1-0/upnp/\"><item id=\"0\" parentID=\"-1\" restricted=\"1\"><dc:title>{}</dc:title><dc:creator>{}</dc:creator>{album_element}<upnp:class>object.item.audioItem.musicTrack</upnp:class><res{size_attr}{duration_attr} protocolInfo=\"http-get:*:{}:DLNA.ORG_OP=01;DLNA.ORG_CI=0;DLNA.ORG_FLAGS=01700000000000000000000000000000\">{}</res></item></DIDL-Lite>",
        xml_escape(title),
        xml_escape(artist),
        xml_escape(mime_type),
        xml_escape(stream_url)
    )
}

#[cfg(test)]
pub fn didl_lite(title: &str, artist: &str, stream_url: &str, mime_type: &str) -> String {
    didl_lite_with_size(title, artist, stream_url, mime_type, None)
}

pub fn parse_hms_to_ms(value: &str) -> Option<u64> {
    let mut parts = value.trim().split(':');
    let hours: u64 = parts.next()?.parse().ok()?;
    let minutes: u64 = parts.next()?.parse().ok()?;
    let seconds: f64 = parts.next()?.parse().ok()?;
    if parts.next().is_some() || !seconds.is_finite() || seconds < 0.0 {
        return None;
    }
    Some(((hours * 3600 + minutes * 60) as f64 * 1000.0 + seconds * 1000.0).round() as u64)
}

pub fn format_ms_to_hms(ms: u64) -> String {
    let total_seconds = ms / 1000;
    let milliseconds = ms % 1000;
    format!(
        "{:02}:{:02}:{:02}.{:03}",
        total_seconds / 3600,
        (total_seconds / 60) % 60,
        total_seconds % 60,
        milliseconds
    )
}

#[cfg(test)]
pub fn set_av_transport_uri(
    control_url: &str,
    stream_url: &str,
    title: &str,
    artist: &str,
    mime_type: &str,
) -> io::Result<String> {
    set_av_transport_uri_with_service(
        control_url,
        "urn:schemas-upnp-org:service:AVTransport:1",
        stream_url,
        title,
        artist,
        mime_type,
    )
}

#[cfg(test)]
pub fn set_av_transport_uri_with_service(
    control_url: &str,
    service_type: &str,
    stream_url: &str,
    title: &str,
    artist: &str,
    mime_type: &str,
) -> io::Result<String> {
    set_av_transport_uri_with_service_and_size(
        control_url,
        service_type,
        stream_url,
        title,
        artist,
        mime_type,
        None,
    )
}

#[cfg(test)]
pub fn set_av_transport_uri_with_service_and_size(
    control_url: &str,
    service_type: &str,
    stream_url: &str,
    title: &str,
    artist: &str,
    mime_type: &str,
    file_size_bytes: Option<u64>,
) -> io::Result<String> {
    set_av_transport_uri_full(
        control_url,
        service_type,
        stream_url,
        title,
        artist,
        "",
        mime_type,
        file_size_bytes,
        None,
    )
}

pub fn set_av_transport_uri_full(
    control_url: &str,
    service_type: &str,
    stream_url: &str,
    title: &str,
    artist: &str,
    album: &str,
    mime_type: &str,
    file_size_bytes: Option<u64>,
    duration_ms: Option<u64>,
) -> io::Result<String> {
    let metadata = xml_escape(&didl_lite_full(
        title,
        artist,
        album,
        stream_url,
        mime_type,
        file_size_bytes,
        duration_ms,
    ));
    let inner = format!(
        "<InstanceID>0</InstanceID><CurrentURI>{}</CurrentURI><CurrentURIMetaData>{metadata}</CurrentURIMetaData>",
        xml_escape(stream_url)
    );
    soap_post(control_url, service_type, "SetAVTransportURI", &inner)
}

pub fn set_next_av_transport_uri(
    control_url: &str,
    urn: &str,
    next_uri: &str,
    next_uri_metadata: &str,
) -> io::Result<String> {
    let inner = set_next_av_transport_uri_body(next_uri, next_uri_metadata);
    soap_post(control_url, urn, "SetNextAVTransportURI", &inner)
}

pub fn set_next_av_transport_uri_body(next_uri: &str, next_uri_metadata: &str) -> String {
    format!(
        "<InstanceID>0</InstanceID><NextURI>{}</NextURI><NextURIMetaData>{}</NextURIMetaData>",
        xml_escape(next_uri),
        xml_escape(next_uri_metadata)
    )
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PositionInfo {
    pub rel_time_ms: Option<u64>,
    pub track_duration_ms: Option<u64>,
    pub track_uri: Option<String>,
}

pub fn parse_position_info(xml: &str) -> PositionInfo {
    let track = extract_tag(xml, "TrackURI");
    PositionInfo {
        rel_time_ms: parse_hms_to_ms(&extract_tag(xml, "RelTime")),
        track_duration_ms: parse_hms_to_ms(&extract_tag(xml, "TrackDuration")),
        track_uri: (!track.is_empty()).then_some(track),
    }
}

pub fn get_position_info_with_service(
    control_url: &str,
    service_type: &str,
) -> io::Result<PositionInfo> {
    let response = transport_action_with_service(control_url, service_type, "GetPositionInfo", "")?;
    Ok(parse_position_info(&response))
}

#[cfg(test)]
pub fn play(control_url: &str) -> io::Result<String> {
    transport_action(control_url, "Play", "<Speed>1</Speed>")
}
pub fn play_with_service(control_url: &str, service_type: &str) -> io::Result<String> {
    transport_action_with_service(control_url, service_type, "Play", "<Speed>1</Speed>")
}
#[cfg(test)]
pub fn pause(control_url: &str) -> io::Result<String> {
    transport_action(control_url, "Pause", "")
}
pub fn pause_with_service(control_url: &str, service_type: &str) -> io::Result<String> {
    transport_action_with_service(control_url, service_type, "Pause", "")
}
#[cfg(test)]
pub fn stop(control_url: &str) -> io::Result<String> {
    transport_action(control_url, "Stop", "")
}
pub fn stop_with_service(control_url: &str, service_type: &str) -> io::Result<String> {
    transport_action_with_service(control_url, service_type, "Stop", "")
}
#[cfg(test)]
pub fn seek(control_url: &str, target_ms: u64) -> io::Result<String> {
    seek_with_service(
        control_url,
        "urn:schemas-upnp-org:service:AVTransport:1",
        target_ms,
    )
}
pub fn seek_with_service(
    control_url: &str,
    service_type: &str,
    target_ms: u64,
) -> io::Result<String> {
    transport_action_with_service(
        control_url,
        service_type,
        "Seek",
        &format!(
            "<Unit>REL_TIME</Unit><Target>{}</Target>",
            format_ms_to_hms(target_ms)
        ),
    )
}

#[cfg(test)]
pub fn get_position_info_ms(control_url: &str) -> io::Result<Option<u64>> {
    let response = transport_action(control_url, "GetPositionInfo", "")?;
    Ok(parse_hms_to_ms(&extract_tag(&response, "RelTime")))
}

pub fn get_transport_state_with_service(
    control_url: &str,
    service_type: &str,
) -> io::Result<Option<String>> {
    let response =
        transport_action_with_service(control_url, service_type, "GetTransportInfo", "")?;
    let state = extract_tag(&response, "CurrentTransportState");
    Ok((!state.is_empty()).then_some(state))
}

pub fn get_protocol_info(control_url: &str, service_type: &str) -> io::Result<Vec<String>> {
    let response = soap_post(control_url, service_type, "GetProtocolInfo", "")?;
    Ok(parse_protocol_sinks(&response))
}

pub fn extract_sink_mime_types(sinks: &[String]) -> Vec<String> {
    let mut mime_types = Vec::new();
    for sink in sinks {
        let fields = sink.split(':').collect::<Vec<_>>();
        if fields.len() < 4 || !fields[0].eq_ignore_ascii_case("http-get") {
            continue;
        }
        let mime_type = fields[2].trim();
        if mime_type.to_ascii_lowercase().starts_with("audio/")
            && !mime_types.iter().any(|existing| existing == mime_type)
        {
            mime_types.push(mime_type.to_owned());
        }
    }
    mime_types
}

pub fn parse_protocol_sinks(xml: &str) -> Vec<String> {
    extract_tag(xml, "Sink")
        .split(',')
        .map(str::trim)
        .filter(|item| !item.is_empty())
        .map(str::to_owned)
        .collect()
}

#[cfg(test)]
pub fn transport_action(control_url: &str, action: &str, extra_xml: &str) -> io::Result<String> {
    transport_action_with_service(
        control_url,
        "urn:schemas-upnp-org:service:AVTransport:1",
        action,
        extra_xml,
    )
}

pub fn transport_action_with_service(
    control_url: &str,
    service_type: &str,
    action: &str,
    extra_xml: &str,
) -> io::Result<String> {
    let inner = format!("<InstanceID>0</InstanceID>{extra_xml}");
    soap_post(control_url, service_type, action, &inner)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn negotiates_mime_aliases_exact_matches_and_fallbacks() {
        assert_eq!(
            negotiate_mime_type("audio/wav", &["audio/x-wav".into()]),
            "audio/x-wav"
        );
        assert_eq!(
            negotiate_mime_type("audio/flac", &["audio/x-flac".into()]),
            "audio/x-flac"
        );
        assert_eq!(
            negotiate_mime_type("AUDIO/FLAC", &["audio/flac".into()]),
            "audio/flac"
        );
        assert_eq!(
            negotiate_mime_type("audio/ogg", &["audio/flac".into()]),
            "audio/ogg"
        );
    }

    #[test]
    fn decodes_chunked_xml_across_tag_boundaries() {
        let raw = "8\r\n<root><t\r\n12\r\nag>ok</tag></root>\r\n0\r\n\r\n";
        assert_eq!(decode_chunked_body(&raw), "<root><tag>ok</tag></root>");
        assert_eq!(extract_tag(&decode_chunked_body(&raw), "tag"), "ok");
    }

    #[test]
    fn soap_post_returns_immediately_on_keep_alive_content_length() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut req = [0u8; 2048];
            let _ = stream.read(&mut req);
            let body = "<CurrentTransportState>PLAYING</CurrentTransportState>";
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: text/xml\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
            let _ = stream.flush();
            // Simulate HQPlayer keeping the TCP socket open after Content-Length
            thread::sleep(Duration::from_secs(5));
        });
        let started = std::time::Instant::now();
        let body = soap_post(
            &format!("http://{addr}/control/av-transport"),
            "urn:schemas-upnp-org:service:AVTransport:3",
            "GetTransportInfo",
            "<InstanceID>0</InstanceID>",
        )
        .unwrap();
        assert_eq!(extract_tag(&body, "CurrentTransportState"), "PLAYING");
        assert!(started.elapsed() < Duration::from_secs(2));
        drop(server);
    }
    use std::io::BufRead;
    use std::net::TcpListener;
    use std::thread;

    #[test]
    fn builds_next_uri_soap_body_for_set_and_clear() {
        let set = set_next_av_transport_uri_body("http://host/a?x=1&y=2", "<DIDL><x/></DIDL>");
        assert!(set.contains("<InstanceID>0</InstanceID>"));
        assert!(set.contains("<NextURI>http://host/a?x=1&amp;y=2</NextURI>"));
        assert!(set.contains("&lt;DIDL&gt;&lt;x/&gt;&lt;/DIDL&gt;"));
        assert!(
            set_next_av_transport_uri_body("", "")
                .contains("<NextURI></NextURI><NextURIMetaData></NextURIMetaData>")
        );
    }

    #[test]
    fn parses_position_track_uri_and_unescapes_entities() {
        let info = parse_position_info(
            "<GetPositionInfoResponse><TrackDuration>00:03:01.234</TrackDuration><RelTime>00:00:12</RelTime><TrackURI>http://host/a?x=1&amp;y=2</TrackURI></GetPositionInfoResponse>",
        );
        assert_eq!(info.rel_time_ms, Some(12_000));
        assert_eq!(info.track_duration_ms, Some(181_234));
        assert_eq!(info.track_uri.as_deref(), Some("http://host/a?x=1&y=2"));
    }

    #[test]
    fn parses_hms_time_strings() {
        assert_eq!(parse_hms_to_ms("00:01:02"), Some(62_000));
        assert_eq!(parse_hms_to_ms("01:00:00.5"), Some(3_600_500));
        assert_eq!(parse_hms_to_ms("invalid"), None);
    }

    #[test]
    fn formats_milliseconds_as_hms() {
        for milliseconds in [0, 1_234, 62_000, 3_600_500, 86_400_000] {
            assert_eq!(
                parse_hms_to_ms(&format_ms_to_hms(milliseconds)),
                Some(milliseconds)
            );
        }
        assert_eq!(format_ms_to_hms(3_661_234), "01:01:01.234");
    }

    #[test]
    fn builds_escaped_didl_lite_and_parses_sinks() {
        let meta = didl_lite(
            "A & B",
            "C < D",
            "http://127.0.0.1:9000/audio.wav?x=1&y=2",
            "audio/wav",
        );
        assert!(meta.contains("A &amp; B"));
        assert!(meta.contains("C &lt; D"));
        assert!(meta.contains("x=1&amp;y=2"));
        let sinks =
            parse_protocol_sinks("<Sink>http-get:*:audio/wav:*, http-get:*:audio/flac:*</Sink>");
        assert_eq!(sinks.len(), 2);
    }

    #[test]
    fn extracts_unique_audio_mime_types_from_http_get_sinks() {
        let sinks = vec![
            "http-get:*:audio/flac:*".to_owned(),
            "http-get:*:audio/wav:DLNA.ORG_OP=01".to_owned(),
            "http-get:*:audio/flac:DLNA.ORG_CI=0".to_owned(),
            "rtsp-rtp-udp:*:audio/dsf:*".to_owned(),
            "http-get:*:video/mp4:*".to_owned(),
            "http-get:*:image/jpeg:*".to_owned(),
        ];
        assert_eq!(
            extract_sink_mime_types(&sinks),
            vec!["audio/flac", "audio/wav"]
        );
    }

    #[test]
    fn didl_lite_uses_requested_audio_mime_type() {
        let flac = didl_lite("Title", "Artist", "http://host/file", "audio/flac");
        let dsf = didl_lite("Title", "Artist", "http://host/file", "audio/x-dsf");
        assert!(flac.contains(
            "protocolInfo=\"http-get:*:audio/flac:DLNA.ORG_OP=01;DLNA.ORG_CI=0;DLNA.ORG_FLAGS=01700000000000000000000000000000\""
        ));
        assert!(dsf.contains(
            "protocolInfo=\"http-get:*:audio/x-dsf:DLNA.ORG_OP=01;DLNA.ORG_CI=0;DLNA.ORG_FLAGS=01700000000000000000000000000000\""
        ));
        let sized = didl_lite_with_size(
            "T",
            "A",
            "http://host/track_01.wav",
            "audio/wav",
            Some(441044),
        );
        assert!(sized.contains("size=\"441044\""));
    }

    #[test]
    fn full_didl_includes_album_duration_size_and_flags() {
        let didl = didl_lite_full(
            "Title",
            "Artist",
            "A & <B>",
            "http://host/track",
            "audio/wav",
            Some(1234),
            Some(248_000),
        );
        assert!(didl.contains("<upnp:album>A &amp; &lt;B&gt;</upnp:album>"));
        assert!(didl.contains("duration=\"00:04:08.000\""));
        assert!(didl.contains("size=\"1234\""));
        assert!(didl.contains("DLNA.ORG_FLAGS=01700000000000000000000000000000"));
    }

    #[test]
    fn didl_duration_preserves_milliseconds_and_omits_unknown_or_zero() {
        let with_subsecond = didl_lite_full(
            "Title", "Artist", "", "http://host/track", "audio/wav", None, Some(1_234),
        );
        assert!(with_subsecond.contains("duration=\"00:00:01.234\""));

        for duration in [None, Some(0)] {
            let without_duration = didl_lite_full(
                "Title", "Artist", "", "http://host/track", "audio/wav", None, duration,
            );
            assert!(!without_duration.contains("duration="));
        }
    }

    #[test]
    fn avtransport_three_uses_service_for_transport_actions() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = thread::spawn(move || {
            let mut actions = Vec::new();
            for _ in 0..5 {
                let (mut socket, _) = listener.accept().unwrap();
                let mut reader = std::io::BufReader::new(socket.try_clone().unwrap());
                let mut headers = String::new();
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    if line == "\r\n" || line.is_empty() {
                        break;
                    }
                    headers.push_str(&line);
                }
                actions.push(
                    headers
                        .lines()
                        .find(|line| line.to_ascii_lowercase().starts_with("soapaction:"))
                        .unwrap()
                        .to_owned(),
                );
                let content_length = headers
                    .lines()
                    .find_map(|line| {
                        line.to_ascii_lowercase()
                            .strip_prefix("content-length:")
                            .and_then(|value| value.trim().parse::<usize>().ok())
                    })
                    .unwrap_or(0);
                let mut request_body = vec![0; content_length];
                reader.read_exact(&mut request_body).unwrap();
                let response =
                    "<Response><CurrentTransportState>PLAYING</CurrentTransportState></Response>";
                write!(
                    socket,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}",
                    response.len()
                )
                .unwrap();
            }
            actions
        });
        let url = format!("http://127.0.0.1:{port}/ctl");
        let service = "urn:schemas-upnp-org:service:AVTransport:3";
        play_with_service(&url, service).unwrap();
        pause_with_service(&url, service).unwrap();
        seek_with_service(&url, service, 1000).unwrap();
        stop_with_service(&url, service).unwrap();
        assert_eq!(
            get_transport_state_with_service(&url, service)
                .unwrap()
                .as_deref(),
            Some("PLAYING")
        );
        let actions = server.join().unwrap();
        for (header, action) in
            actions
                .iter()
                .zip(["Play", "Pause", "Seek", "Stop", "GetTransportInfo"])
        {
            assert_eq!(header, &format!("SOAPACTION: \"{service}#{action}\""));
        }
    }

    #[test]
    fn get_protocol_info_uses_connection_manager_service_and_parses_sink() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let mut reader = std::io::BufReader::new(socket.try_clone().unwrap());
            let mut headers = String::new();
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line == "\r\n" || line.is_empty() {
                    break;
                }
                headers.push_str(&line);
            }
            let content_length = headers
                .lines()
                .find_map(|line| {
                    line.to_ascii_lowercase()
                        .strip_prefix("content-length:")
                        .and_then(|value| value.trim().parse::<usize>().ok())
                })
                .unwrap_or(0);
            let mut request_body = vec![0; content_length];
            reader.read_exact(&mut request_body).unwrap();
            let response = "<GetProtocolInfoResponse><Source></Source><Sink>http-get:*:audio/flac:*,http-get:*:audio/x-dsf:*</Sink></GetProtocolInfoResponse>";
            write!(
                socket,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}",
                response.len()
            )
            .unwrap();
            headers
        });
        let service = "urn:schemas-upnp-org:service:ConnectionManager:3";
        let sinks = get_protocol_info(&format!("http://127.0.0.1:{port}/ctl"), service).unwrap();
        let headers = server.join().unwrap();
        assert!(headers.contains(&format!("SOAPACTION: \"{service}#GetProtocolInfo\"")));
        assert_eq!(
            extract_sink_mime_types(&sinks),
            vec!["audio/flac", "audio/x-dsf"]
        );
    }

    #[test]
    fn sends_soap_post_to_mock_server() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let mut request = String::new();
            let mut buf = [0u8; 4096];
            while !request.contains("\r\n\r\n") {
                let len = socket.read(&mut buf).unwrap();
                if len == 0 {
                    break;
                }
                request.push_str(&String::from_utf8_lossy(&buf[..len]));
            }
            let response =
                "<GetPositionInfoResponse><RelTime>00:00:12</RelTime></GetPositionInfoResponse>";
            let _ = write!(
                socket,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}",
                response.len()
            );
            let _ = socket.flush();
            let _ = socket.shutdown(std::net::Shutdown::Write);
            let mut drain = [0u8; 64];
            let _ = socket.read(&mut drain);
            request
        });
        let body = transport_action(
            &format!("http://127.0.0.1:{port}/ctl"),
            "GetPositionInfo",
            "",
        )
        .unwrap();
        let received = server.join().unwrap();
        assert!(received.contains(
            "SOAPACTION: \"urn:schemas-upnp-org:service:AVTransport:1#GetPositionInfo\""
        ));
        assert_eq!(
            parse_hms_to_ms(&extract_tag(&body, "RelTime")),
            Some(12_000)
        );
    }

    #[test]
    fn mock_avtransport_accepts_full_action_sequence_and_headers() {
        use std::io::BufRead;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = thread::spawn(move || {
            let expected = [
                "SetAVTransportURI",
                "Play",
                "Seek",
                "Pause",
                "GetPositionInfo",
                "Stop",
            ];
            let mut actions = Vec::new();
            for _ in expected {
                let (mut socket, _) = listener.accept().unwrap();
                let mut reader = std::io::BufReader::new(socket.try_clone().unwrap());
                let mut headers = String::new();
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    if line == "\r\n" || line.is_empty() {
                        break;
                    }
                    headers.push_str(&line);
                }
                let action = headers
                    .lines()
                    .find(|line| line.to_ascii_lowercase().starts_with("soapaction:"))
                    .unwrap()
                    .to_owned();
                actions.push(action);
                let content_length = headers
                    .lines()
                    .find_map(|line| {
                        line.to_ascii_lowercase()
                            .strip_prefix("content-length:")
                            .and_then(|value| value.trim().parse::<usize>().ok())
                    })
                    .unwrap_or(0);
                let mut request_body = vec![0; content_length];
                reader.read_exact(&mut request_body).unwrap();
                let response = "<GetPositionInfoResponse><RelTime>00:00:12</RelTime></GetPositionInfoResponse>";
                write!(
                    socket,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}",
                    response.len()
                )
                .unwrap();
            }
            actions
        });

        let url = format!("http://127.0.0.1:{port}/ctl");
        set_av_transport_uri(
            &url,
            "http://127.0.0.1/audio.wav",
            "Title",
            "Artist",
            "audio/wav",
        )
        .unwrap();
        play(&url).unwrap();
        seek(&url, 12_000).unwrap();
        pause(&url).unwrap();
        assert_eq!(get_position_info_ms(&url).unwrap(), Some(12_000));
        stop(&url).unwrap();

        let actions = server.join().unwrap();
        let expected = [
            "SetAVTransportURI",
            "Play",
            "Seek",
            "Pause",
            "GetPositionInfo",
            "Stop",
        ];
        for (header, action) in actions.iter().zip(expected) {
            assert_eq!(
                header,
                &format!("SOAPACTION: \"urn:schemas-upnp-org:service:AVTransport:1#{action}\"")
            );
        }
    }
}
