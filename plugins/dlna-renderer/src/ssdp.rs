//! Minimal SSDP discovery and UPnP device description XML parsing.

use std::net::UdpSocket;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Device {
    pub location: String,
    pub friendly_name: String,
    pub manufacturer: String,
    pub model: String,
    pub udn: String,
    pub avtransport: String,
    pub connection_manager: String,
    pub avtransport_service_type: String,
    pub connection_manager_service_type: String,
    pub sink_mime_types: Vec<String>,
}

pub fn xml_escape(input: &str) -> String {
    input
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

pub fn xml_unescape(input: &str) -> String {
    input
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

pub fn extract_tag(xml: &str, name: &str) -> String {
    let open = format!("<{name}>");
    let close = format!("</{name}>");
    xml.split(&open)
        .nth(1)
        .and_then(|rest| rest.split(&close).next())
        .map(|value| xml_unescape(value.trim()))
        .unwrap_or_default()
}

pub fn resolve_url(base: &str, relative: &str) -> String {
    if relative.is_empty() {
        return String::new();
    }
    if relative.starts_with("http://") || relative.starts_with("https://") {
        return relative.to_owned();
    }
    let Some((scheme, rest)) = base.split_once("://") else {
        return relative.to_owned();
    };
    let origin_end = rest.find('/').unwrap_or(rest.len());
    let origin = format!("{scheme}://{}", &rest[..origin_end]);
    if relative.starts_with('/') {
        return format!("{origin}{relative}");
    }
    let dir = base.rfind('/').map(|idx| &base[..=idx]).unwrap_or(base);
    format!("{dir}{relative}")
}

pub fn parse_description(xml: &str, location: &str) -> Device {
    let url_base = extract_tag(xml, "URLBase");
    let base = if url_base.is_empty() {
        location
    } else {
        url_base.as_str()
    };
    let mut device = Device {
        location: location.to_owned(),
        friendly_name: extract_tag(xml, "friendlyName"),
        manufacturer: extract_tag(xml, "manufacturer"),
        model: extract_tag(xml, "modelName"),
        udn: extract_tag(xml, "UDN"),
        ..Default::default()
    };
    for segment in xml.split("<service>").skip(1) {
        let body = segment.split("</service>").next().unwrap_or("");
        let service_type = extract_tag(body, "serviceType");
        let control_url = extract_tag(body, "controlURL");
        if service_type.contains(":service:AVTransport:") {
            device.avtransport = resolve_url(base, &control_url);
            device.avtransport_service_type = service_type.clone();
        }
        if service_type.contains(":service:ConnectionManager:") {
            device.connection_manager = resolve_url(base, &control_url);
            device.connection_manager_service_type = service_type;
        }
    }
    if device.avtransport_service_type.is_empty() {
        device.avtransport_service_type = "urn:schemas-upnp-org:service:AVTransport:1".to_owned();
    }
    if device.connection_manager_service_type.is_empty() {
        device.connection_manager_service_type =
            "urn:schemas-upnp-org:service:ConnectionManager:1".to_owned();
    }
    device
}

pub fn discover(timeout: Duration) -> Vec<Device> {
    let Ok(socket) = UdpSocket::bind("0.0.0.0:0") else {
        return Vec::new();
    };
    let _ = socket.set_read_timeout(Some(Duration::from_millis(250)));

    for target in [
        "urn:schemas-upnp-org:device:MediaRenderer:1",
        "urn:schemas-upnp-org:device:MediaRenderer:2",
        "urn:schemas-upnp-org:device:MediaRenderer:3",
        "urn:schemas-upnp-org:service:AVTransport:1",
    ] {
        let packet = format!(
            "M-SEARCH * HTTP/1.1\r\nHOST: 239.255.255.250:1900\r\nMAN: \"ssdp:discover\"\r\nMX: 2\r\nST: {target}\r\n\r\n"
        );
        let _ = socket.send_to(packet.as_bytes(), "239.255.255.250:1900");
    }

    let mut devices = Vec::new();
    let started = Instant::now();
    let mut buffer = [0u8; 8192];
    while started.elapsed() < timeout {
        if let Ok((len, _)) = socket.recv_from(&mut buffer) {
            let text = String::from_utf8_lossy(&buffer[..len]);
            let location = text
                .lines()
                .find(|line| line.to_ascii_lowercase().starts_with("location:"))
                .map(|line| line[9..].trim().to_owned());
            if let Some(location) = location {
                if !devices.iter().any(|d: &Device| d.location == location) {
                    if let Ok(xml) = crate::soap::http_get(&location) {
                        let mut device = parse_description(&xml, &location);
                        if !device.udn.is_empty() && !device.avtransport.is_empty() {
                            if !device.connection_manager.is_empty() {
                                device.sink_mime_types = crate::soap::get_protocol_info(
                                    &device.connection_manager,
                                    &device.connection_manager_service_type,
                                )
                                .map(|sinks| crate::soap::extract_sink_mime_types(&sinks))
                                .unwrap_or_default();
                            }
                            devices.push(device);
                        }
                    }
                }
            }
        }
    }
    devices
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_device_description_and_resolves_relative_urls() {
        let xml = concat!(
            "<root><URLBase>http://192.168.1.20:8080/upnp/</URLBase>",
            "<device><friendlyName>Living Room &amp; DAC</friendlyName>",
            "<manufacturer>Sora</manufacturer><modelName>Renderer</modelName>",
            "<UDN>uuid:abc-123</UDN><serviceList>",
            "<service><serviceType>urn:schemas-upnp-org:service:AVTransport:1</serviceType>",
            "<controlURL>/ctl/av</controlURL></service>",
            "<service><serviceType>urn:schemas-upnp-org:service:ConnectionManager:1</serviceType>",
            "<controlURL>ctl/cm</controlURL></service>",
            "</serviceList></device></root>"
        );
        let device = parse_description(xml, "http://192.168.1.20:8080/desc.xml");
        assert_eq!(device.friendly_name, "Living Room & DAC");
        assert_eq!(device.udn, "uuid:abc-123");
        assert_eq!(device.avtransport, "http://192.168.1.20:8080/ctl/av");
        assert_eq!(
            device.connection_manager,
            "http://192.168.1.20:8080/upnp/ctl/cm"
        );
    }

    #[test]
    fn parses_avtransport_v3_hqplayer_description() {
        let xml = concat!(
            "<root><device><friendlyName>hermes:SignalystHQPlayer6</friendlyName>",
            "<manufacturer>Signalyst</manufacturer><modelName>HQPlayerEmbedded</modelName>",
            "<UDN>uuid:8d1697aa-dd68-9262-d379-d9dd662f4357</UDN><serviceList>",
            "<service><serviceType>urn:schemas-upnp-org:service:AVTransport:3</serviceType>",
            "<controlURL>/control/av-transport</controlURL></service>",
            "<service><serviceType>urn:schemas-upnp-org:service:ConnectionManager:3</serviceType>",
            "<controlURL>/control/connection-manager</controlURL></service>",
            "</serviceList></device></root>"
        );
        let device = parse_description(xml, "http://192.168.31.31:8019/root.xml");
        assert_eq!(device.friendly_name, "hermes:SignalystHQPlayer6");
        assert_eq!(
            device.avtransport,
            "http://192.168.31.31:8019/control/av-transport"
        );
        assert_eq!(
            device.connection_manager,
            "http://192.168.31.31:8019/control/connection-manager"
        );
        assert_eq!(
            device.avtransport_service_type,
            "urn:schemas-upnp-org:service:AVTransport:3"
        );
        assert_eq!(
            device.connection_manager_service_type,
            "urn:schemas-upnp-org:service:ConnectionManager:3"
        );
    }

    #[test]
    fn escapes_xml_special_characters() {
        assert_eq!(xml_escape("<a&b\"'>"), "&lt;a&amp;b&quot;&apos;&gt;");
    }
}
