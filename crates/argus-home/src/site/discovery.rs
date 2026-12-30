use super::{App, Bytes, Fault, Json, Result, State, camera, parse};
use roxmltree::{Document, ParsingOptions};
use serde::Serialize;
use serde_json::{Value, json};
use simple_dns::{CLASS, OPCODE, Packet, PacketFlag, RCODE, rdata::RData};
use std::{
    io::{self, Read},
    net::{Ipv4Addr, SocketAddr, SocketAddrV4},
    time::{Duration, Instant},
};
use tokio::net::UdpSocket;

const UNAVAILABLE: Fault = Fault("discovery_unavailable");
const MAX_RESULTS: usize = 24;
const SERVICE: &str = "_rtsp._tcp.local";
const SOAP: &str = "http://www.w3.org/2003/05/soap-envelope";
const ADDRESS: &str = "http://schemas.xmlsoap.org/ws/2004/08/addressing";
const WSD: &str = "http://schemas.xmlsoap.org/ws/2005/04/discovery";
const CAMERA: &str = "http://www.onvif.org/ver10/network/wsdl";
const DEVICE: &str = "http://www.onvif.org/ver10/device/wsdl";
const STREAMING: &str = "onvif://www.onvif.org/Profile/Streaming";

#[derive(Debug, Serialize)]
struct Candidate {
    name: Option<String>,
    address: Ipv4Addr,
    port: Option<u16>,
    path: Option<String>,
}

fn label(raw: &str) -> Option<String> {
    let text = camera::name(raw).ok()?;
    (text
        .chars()
        .all(|c| c.is_alphanumeric() || " _()-.".contains(c))
        && text.split_whitespace().all(|word| word.len() <= 32))
    .then(|| text.to_owned())
}

fn published_path(raw: &[u8]) -> Option<String> {
    let path = std::str::from_utf8(raw).ok()?;
    (path.starts_with('/')
        && path.len() <= 96
        && !path.contains("//")
        && path
            .split('/')
            .all(|part| !matches!(part, "." | "..") && part.len() <= 24)
        && path
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"/._-".contains(&c)))
    .then(|| path.to_owned())
}

fn rtsp(data: &[u8], sender: Ipv4Addr, id: u16) -> Vec<Candidate> {
    if data.len() < 12
        || data[4..12]
            .as_chunks::<2>()
            .0
            .iter()
            .any(|p| p[0] != 0 || p[1] > 64)
    {
        return Vec::new();
    }
    let Ok(packet) = Packet::parse(data) else {
        return Vec::new();
    };
    if packet.id() != id
        || !packet.has_flags(PacketFlag::RESPONSE)
        || packet.has_flags(PacketFlag::TRUNCATION)
        || packet.opcode() != OPCODE::StandardQuery
        || packet.rcode() != RCODE::NoError
    {
        return Vec::new();
    }
    let records = || {
        packet
            .answers
            .iter()
            .chain(&packet.additional_records)
            .filter(|r| r.class == CLASS::IN && r.ttl > 0)
    };
    let mut found = Vec::new();
    for record in records() {
        let RData::PTR(instance) = &record.rdata else {
            continue;
        };
        if !record.name.to_string().eq_ignore_ascii_case(SERVICE)
            || !instance.0.is_subdomain_of(&record.name)
            || instance.0.get_labels().len() != 4
        {
            continue;
        }
        let service = records().find_map(|r| match &r.rdata {
            RData::SRV(s) if r.name == instance.0 && s.port != 0 => Some(s),
            _ => None,
        });
        let Some(service) = service else { continue };
        if !records().any(|r| {
            r.name == service.target
                && matches!(&r.rdata, RData::A(a) if Ipv4Addr::from(a.address) == sender)
        }) {
            continue;
        }
        let path = records().find_map(|r| match &r.rdata {
            RData::TXT(fields) if r.name == instance.0 => fields
                .iter_raw()
                .find(|(k, _)| k.eq_ignore_ascii_case(b"path"))
                .and_then(|(_, v)| v.and_then(published_path)),
            _ => None,
        });
        let name = instance
            .0
            .as_bytes()
            .next()
            .and_then(|n| label(std::str::from_utf8(n).ok()?));
        found.push(Candidate {
            name,
            address: sender,
            port: Some(service.port),
            path,
        });
        if found.len() == MAX_RESULTS {
            break;
        }
    }
    found
}

fn onvif(data: &[u8], sender: Ipv4Addr, request_id: &str) -> Option<Candidate> {
    let doc = Document::parse_with_options(
        std::str::from_utf8(data).ok()?,
        ParsingOptions {
            nodes_limit: 256,
            allow_dtd: false,
            ..ParsingOptions::default()
        },
    )
    .ok()?;
    let root = doc.root_element();
    if !root.has_tag_name((SOAP, "Envelope")) {
        return None;
    }
    let header = root.children().find(|n| n.has_tag_name((SOAP, "Header")))?;
    let related = header
        .children()
        .find(|n| n.has_tag_name((ADDRESS, "RelatesTo")))?;
    if related.text()?.trim() != request_id {
        return None;
    }
    let body = root.children().find(|n| n.has_tag_name((SOAP, "Body")))?;
    let matches = body
        .children()
        .find(|n| n.has_tag_name((WSD, "ProbeMatches")))?;
    let item = matches
        .children()
        .find(|n| n.has_tag_name((WSD, "ProbeMatch")))?;
    let types = item.children().find(|n| n.has_tag_name((WSD, "Types")))?;
    let scopes = item
        .children()
        .find(|n| n.has_tag_name((WSD, "Scopes")))
        .and_then(|n| n.text())
        .unwrap_or_default();
    let is_camera = types.text()?.split_whitespace().any(|name| {
        let (prefix, kind) = name
            .split_once(':')
            .map_or((None, name), |(p, k)| (Some(p), k));
        match (kind, types.lookup_namespace_uri(prefix)) {
            ("NetworkVideoTransmitter", Some(CAMERA)) => true,
            ("Device", Some(DEVICE)) => scopes.split_whitespace().any(|value| value == STREAMING),
            _ => false,
        }
    });
    let values = item
        .children()
        .find(|n| n.has_tag_name((WSD, "XAddrs")))?
        .text()?;
    if !is_camera
        || !values.split_whitespace().any(|value| {
            url::Url::parse(value).is_ok_and(|url| {
                matches!(url.scheme(), "http" | "https")
                    && url.username().is_empty()
                    && url.password().is_none()
                    && url.host() == Some(url::Host::Ipv4(sender))
            })
        })
    {
        return None;
    }
    let name = scopes.split_whitespace().find_map(|scope| {
        let value = scope.strip_prefix("onvif://www.onvif.org/name/")?;
        label(
            &percent_encoding::percent_decode_str(value)
                .decode_utf8()
                .ok()?,
        )
    });
    Some(Candidate {
        name,
        address: sender,
        port: None,
        path: None,
    })
}

enum Browse {
    Rtsp(u16),
    Onvif(String),
}

impl Browse {
    fn request(&self) -> (SocketAddrV4, Vec<u8>) {
        match self {
            Self::Rtsp(id) => {
                let mut query = id.to_be_bytes().to_vec();
                query.extend_from_slice(b"\x00\x00\x00\x01\x00\x00\x00\x00\x00\x00\x05_rtsp\x04_tcp\x05local\x00\x00\x0c\x00\x01");
                (
                    SocketAddrV4::new(Ipv4Addr::new(224, 0, 0, 251), 5353),
                    query,
                )
            }
            Self::Onvif(id) => {
                let query = format!(
                    r#"<s:Envelope xmlns:s="{SOAP}" xmlns:a="{ADDRESS}" xmlns:d="{WSD}"><s:Header><a:Action>{WSD}/Probe</a:Action><a:MessageID>{id}</a:MessageID><a:To>urn:schemas-xmlsoap-org:ws:2005:04:discovery</a:To></s:Header><s:Body><d:Probe><d:Scopes>{STREAMING}</d:Scopes></d:Probe></s:Body></s:Envelope>"#
                );
                (
                    SocketAddrV4::new(Ipv4Addr::new(239, 255, 255, 250), 3702),
                    query.into_bytes(),
                )
            }
        }
    }

    async fn discover(self) -> io::Result<Vec<Candidate>> {
        let (group, query) = self.request();
        let route = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).await?;
        route.connect(group).await?;
        let SocketAddr::V4(local) = route.local_addr()? else {
            return Err(io::ErrorKind::AddrNotAvailable.into());
        };
        if !local.ip().is_private() {
            return Err(io::ErrorKind::AddrNotAvailable.into());
        }
        let socket = UdpSocket::bind((*local.ip(), 0)).await?;
        socket.set_multicast_ttl_v4(1)?;
        socket.set_multicast_loop_v4(false)?;
        socket.send_to(&query, group).await?;
        self.responses(&socket, Duration::from_secs(3)).await
    }

    async fn responses(
        &self,
        socket: &UdpSocket,
        duration: Duration,
    ) -> io::Result<Vec<Candidate>> {
        let mut found = Vec::new();
        let mut data = [0_u8; 8193];
        let stop = tokio::time::Instant::now() + duration;
        for _ in 0..96 {
            let Ok(result) = tokio::time::timeout_at(stop, socket.recv_from(&mut data)).await
            else {
                break;
            };
            let (size, remote) = result?;
            let SocketAddr::V4(from) = remote else {
                continue;
            };
            if size == data.len() || !camera::private(remote.ip(), false) {
                continue;
            }
            let input = &data[..size];
            match self {
                Self::Rtsp(id) if from.port() == 5353 => found.extend(rtsp(input, *from.ip(), *id)),
                Self::Onvif(id) => found.extend(onvif(input, *from.ip(), id)),
                Self::Rtsp(_) => {}
            }
            if found.len() >= MAX_RESULTS {
                break;
            }
        }
        Ok(found)
    }
}

fn combine(mut feeds: Vec<Candidate>, cameras: Vec<Candidate>) -> Vec<Candidate> {
    for camera in cameras {
        if let Some(feed) = feeds.iter_mut().find(|f| f.address == camera.address) {
            if feed.name.is_none() {
                feed.name = camera.name;
            }
        } else {
            feeds.push(camera);
        }
    }
    feeds.sort_by(|a, b| (a.address, a.port, &a.path).cmp(&(b.address, b.port, &b.path)));
    feeds.dedup_by(|a, b| a.address == b.address && a.port == b.port && a.path == b.path);
    feeds.truncate(MAX_RESULTS);
    feeds
}

pub(super) async fn find(State(s): State<App>, body: Bytes) -> Result<Json<Value>> {
    if parse::<Value>(&body)? != json!({}) {
        return Err(Fault("input"));
    }
    if s.access.laboratory() {
        return Err(UNAVAILABLE);
    }
    let _permit = s.setup.try_acquire().map_err(|_| Fault("busy"))?;
    {
        let mut last = s.last_discovery.lock().map_err(|_| UNAVAILABLE)?;
        if last.is_some_and(|at| at.elapsed() < Duration::from_secs(10)) {
            return Err(Fault("discovery_wait"));
        }
        *last = Some(Instant::now());
    }
    let mut nonce = [0_u8; 18];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut nonce))
        .map_err(|_| UNAVAILABLE)?;
    let id = u16::from_be_bytes([nonce[0], nonce[1]]);
    nonce[8] = nonce[8] & 15 | 64;
    nonce[10] = nonce[10] & 63 | 128;
    let mut urn = String::from("urn:uuid:");
    for (i, byte) in nonce[2..].iter().enumerate() {
        use std::fmt::Write;
        if matches!(i, 4 | 6 | 8 | 10) {
            urn.push('-');
        }
        write!(urn, "{byte:02x}").map_err(|_| UNAVAILABLE)?;
    }
    let (feeds, cameras) = tokio::join!(Browse::Rtsp(id).discover(), Browse::Onvif(urn).discover());
    if feeds.is_err() && cameras.is_err() {
        return Err(UNAVAILABLE);
    }
    Ok(Json(json!({
        "partial": feeds.is_err() || cameras.is_err(),
        "cameras": combine(feeds.unwrap_or_default(),cameras.unwrap_or_default())
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    const IP: Ipv4Addr = Ipv4Addr::new(192, 168, 9, 21);
    const MATCH: &str = r#"<env:Envelope xmlns:env="http://www.w3.org/2003/05/soap-envelope"
        xmlns:wsa="http://schemas.xmlsoap.org/ws/2004/08/addressing"
        xmlns:d="http://schemas.xmlsoap.org/ws/2005/04/discovery"
        xmlns:cam="http://www.onvif.org/ver10/network/wsdl"
        xmlns:dev="http://www.onvif.org/ver10/device/wsdl">
        <env:Header><wsa:RelatesTo>urn:uuid:test</wsa:RelatesTo></env:Header>
        <env:Body><d:ProbeMatches><d:ProbeMatch>
        <d:Types>cam:NetworkVideoTransmitter</d:Types>
        <d:Scopes>onvif://www.onvif.org/Profile/Streaming onvif://www.onvif.org/name/Back%20yard</d:Scopes>
        <d:XAddrs>http://192.168.9.21/onvif/device_service</d:XAddrs>
        </d:ProbeMatch></d:ProbeMatches></env:Body></env:Envelope>"#;

    fn advertisement() -> Vec<u8> {
        let mut data = b"\x12\x34\x84\x00\x00\x00\x00\x01\x00\x00\x00\x03".to_vec();
        data.extend_from_slice(b"\x05_rtsp\x04_tcp\x05local\x00\x00\x0c\x00\x01\x00\x00\x00\x3c\x00\x08\x05Porch\xc0\x0c");
        data.extend_from_slice(b"\xc0\x28\x00\x21\x00\x01\x00\x00\x00\x3c\x00\x0d\x00\x00\x00\x00\x21\x6a\x04unit\xc0\x17");
        data.extend_from_slice(b"\xc0\x28\x00\x10\x00\x01\x00\x00\x00\x3c\x00\x0b\x0apath=/live");
        data.extend_from_slice(
            b"\x04unit\xc0\x17\x00\x01\x00\x01\x00\x00\x00\x3c\x00\x04\xc0\xa8\x09\x15",
        );
        data
    }

    #[test]
    fn queries_ask_only_for_advertised_video() -> std::result::Result<(), Box<dyn std::error::Error>>
    {
        let (address, query) = Browse::Rtsp(49).request();
        assert_eq!(address.to_string(), "224.0.0.251:5353");
        let packet = Packet::parse(&query)?;
        assert_eq!(packet.id(), 49);
        assert!(!packet.has_flags(PacketFlag::RESPONSE));
        assert_eq!(packet.questions.len(), 1);
        let question = &packet.questions[0];
        assert_eq!(question.qname.to_string(), "_rtsp._tcp.local");
        assert_eq!(u16::from(question.qtype), 12);
        let (address, query) = Browse::Onvif("urn:uuid:test".into()).request();
        assert_eq!(address.to_string(), "239.255.255.250:3702");
        let doc = Document::parse(std::str::from_utf8(&query)?)?;
        let scope = doc.descendants().find(|n| n.has_tag_name((WSD, "Scopes")));
        assert_eq!(
            scope.and_then(|n| n.text()),
            Some("onvif://www.onvif.org/Profile/Streaming")
        );
        Ok(())
    }

    #[test]
    fn dns_uses_a_matching_live_service_and_sender() {
        let data = advertisement();
        let list = rtsp(&data, IP, 0x1234);
        assert_eq!(
            json!(list),
            json!([{"name":"Porch","address":"192.168.9.21","port":8554,"path":"/live"}])
        );
        assert!(rtsp(&data, IP, 1).is_empty());
        assert!(rtsp(&data, Ipv4Addr::LOCALHOST, 0x1234).is_empty());
        for end in 0..data.len() {
            assert!(rtsp(&data[..end], IP, 0x1234).is_empty());
        }
        let mut gone = data.clone();
        gone[37] = 0;
        assert!(rtsp(&gone, IP, 0x1234).is_empty());
        let mut other = data;
        other[14] = b'h';
        assert!(rtsp(&other, IP, 0x1234).is_empty());
        for path in [
            "//other/source",
            "/../clip",
            "/live?private=1",
            "/a@b",
            "/feed#marker",
            "rtsp://host",
            "/a%2Fb",
        ] {
            assert!(published_path(path.as_bytes()).is_none());
        }
    }

    #[test]
    fn onvif_never_treats_a_control_address_as_video() {
        let id = "urn:uuid:test";
        assert_eq!(
            json!(onvif(MATCH.as_bytes(), IP, id)),
            json!({"name":"Back yard","address":"192.168.9.21","port":null,"path":null})
        );
        let current = MATCH.replace("cam:NetworkVideoTransmitter", "dev:Device");
        assert!(onvif(current.as_bytes(), IP, id).is_some());
        assert!(onvif(current.replace("Streaming", "Other").as_bytes(), IP, id).is_none());
        assert!(onvif(MATCH.as_bytes(), IP, "urn:uuid:old").is_none());
        assert!(onvif(MATCH.as_bytes(), Ipv4Addr::LOCALHOST, id).is_none());
        for input in [
            MATCH.replace("cam:NetworkVideoTransmitter", "cam:Printer"),
            MATCH.replace("/network/wsdl", "/unknown/wsdl"),
            MATCH.replace("192.168.9.21", "camera.local"),
            format!("<!DOCTYPE env:Envelope [<!ENTITY name 'unknown'>]>{MATCH}"),
        ] {
            assert!(onvif(input.as_bytes(), IP, id).is_none());
        }
    }

    #[test]
    fn merges_duplicate_announcements_preserving_multiple_feeds() {
        let mut feeds = rtsp(&advertisement(), IP, 0x1234);
        feeds.extend(rtsp(&advertisement(), IP, 0x1234));
        feeds.push(Candidate {
            name: None,
            address: IP,
            port: Some(8554),
            path: Some("/second".to_owned()),
        });
        let cameras = onvif(MATCH.as_bytes(), IP, "urn:uuid:test")
            .into_iter()
            .collect();
        let merged = combine(feeds, cameras);
        assert_eq!(merged.len(), 2);
        assert_eq!(merged[0].path.as_deref(), Some("/live"));
        assert_eq!(merged[1].path.as_deref(), Some("/second"));
    }
}
