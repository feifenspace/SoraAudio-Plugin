//! Minimal HTTP/1.1 SOAP 1.1 client for UPnP AVTransport and ConnectionManager.

use crate::ssdp::{extract_tag, xml_escape};
use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::time::Duration;

const HTTP_TIMEOUT: Duration = Duration::from_secs(3);

pub fn split_http_url(url: &str) -> io::Result<(&str, &str)> {
    let rest = url
        .strip_prefix("http://")
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "only http:// URLs supported"))?;
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    Ok((host, path))
}

fn connect_host(host_port: &str) -> io::Result<TcpStream> {
    let target = if host_port.contains(':') {
        host_port.to_owned()
    } else {
        format!("{host_port}:80")
    };
    let stream = TcpStream::connect(target)?;
    let _ = stream.set_read_timeout(Some(HTTP_TIMEOUT));
    let _ = stream.set_write_timeout(Some(HTTP_TIMEOUT));
    Ok(stream)
}

pub fn http_get(url: &str) -> io::Result<String> {
    let (host, path) = split_http_url(url)?;
    let mut stream = connect_host(host)?;
    write!(
        stream,
        "GET /{path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n"
    )?;
    let mut response = String::new();
    stream.read_to_string(&mut response)?;
    Ok(response
        .split_once("\r\n\r\n")
        .map(|(_, body)| body.to_owned())
        .unwrap_or_default())
}

pub fn soap_envelope(service: &str, action: &str, inner_xml: &str) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\
<s:Envelope xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\" s:encodingStyle=\"http://schemas.xmlsoap.org/soap/encoding/\">\
<s:Body><u:{action} xmlns:u=\"{service}\">{inner_xml}</u:{action}></s:Body></s:Envelope>"
    )
}

pub fn soap_post(control_url: &str, service: &str, action: &str, inner_xml: &str) -> io::Result<String> {
    let (host, path) = split_http_url(control_url)?;
    let body = soap_envelope(service, action, inner_xml);
    let mut stream = connect_host(host)?;
    write!(
        stream,
        "POST /{path} HTTP/1.1\r\nHost: {host}\r\nContent-Type: text/xml; charset=\"utf-8\"\r\nSOAPACTION: \"{service}#{action}\"\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )?;
    let mut response = String::new();
    stream.read_to_string(&mut response)?;
    Ok(response
        .split_once("\r\n\r\n")
        .map(|(_, body)| body.to_owned())
        .unwrap_or_default())
}

pub fn didl_lite(title: &str, artist: &str, stream_url: &str) -> String {
    format!(
        "<DIDL-Lite xmlns=\"urn:schemas-upnp-org:metadata-1-0/DIDL-Lite/\" \
xmlns:dc=\"http://purl.org/dc/elements/1.1/\" \
xmlns:upnp=\"urn:schemas-upnp-org:metadata-1-0/upnp/\">\
<item id=\"0\" parentID=\"-1\" restricted=\"1\">\
<dc:title>{}</dc:title><dc:creator>{}</dc:creator>\
<upnp:class>object.item.audioItem.musicTrack</upnp:class>\
<res protocolInfo=\"http-get:*:audio/wav:DLNA.ORG_OP=01;DLNA.ORG_CI=0\">{}</res>\
</item></DIDL-Lite>",
        xml_escape(title),
        xml_escape(artist),
        xml_escape(stream_url)
    )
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

pub fn parse_protocol_sinks(xml: &str) -> Vec<String> {
    extract_tag(xml, "Sink")
        .split(',')
        .map(str::trim)
        .filter(|item| !item.is_empty())
        .map(str::to_owned)
        .collect()
}

#[allow(dead_code)]
pub fn set_av_transport_uri(
    control_url: &str,
    stream_url: &str,
    title: &str,
    artist: &str,
) -> io::Result<String> {
    let metadata = xml_escape(&didl_lite(title, artist, stream_url));
    let inner = format!(
        "<InstanceID>0</InstanceID><CurrentURI>{}</CurrentURI><CurrentURIMetaData>{metadata}</CurrentURIMetaData>",
        xml_escape(stream_url)
    );
    soap_post(
        control_url,
        "urn:schemas-upnp-org:service:AVTransport:1",
        "SetAVTransportURI",
        &inner,
    )
}

pub fn transport_action(control_url: &str, action: &str, extra_xml: &str) -> io::Result<String> {
    let inner = format!("<InstanceID>0</InstanceID>{extra_xml}");
    soap_post(
        control_url,
        "urn:schemas-upnp-org:service:AVTransport:1",
        action,
        &inner,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::thread;

    #[test]
    fn parses_hms_time_strings() {
        assert_eq!(parse_hms_to_ms("00:01:02"), Some(62_000));
        assert_eq!(parse_hms_to_ms("01:00:00.5"), Some(3_600_500));
        assert_eq!(parse_hms_to_ms("invalid"), None);
    }

    #[test]
    fn builds_escaped_didl_lite_and_parses_sinks() {
        let meta = didl_lite("A & B", "C < D", "http://127.0.0.1:9000/audio.wav?x=1&y=2");
        assert!(meta.contains("A &amp; B"));
        assert!(meta.contains("C &lt; D"));
        assert!(meta.contains("x=1&amp;y=2"));
        let sinks = parse_protocol_sinks(
            "<Sink>http-get:*:audio/wav:*, http-get:*:audio/flac:*</Sink>",
        );
        assert_eq!(sinks.len(), 2);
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
            let response = "<GetPositionInfoResponse><RelTime>00:00:12</RelTime></GetPositionInfoResponse>";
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
        assert!(received.contains("SOAPACTION: \"urn:schemas-upnp-org:service:AVTransport:1#GetPositionInfo\""));
        assert_eq!(parse_hms_to_ms(&extract_tag(&body, "RelTime")), Some(12_000));
    }
}
