use super::super::STREAM;
use super::{
    Fault, Result, UNAVAILABLE,
    peer::Peer,
    provider::{Channel, USER_AGENT, hedged, tls},
    random_id,
};
use crate::observe;
use futures::{SinkExt, StreamExt};
use hyper::header;
use serde_json::{Value, json};
use std::{
    net::{IpAddr, SocketAddr},
    time::{Duration, Instant},
};
use tokio::{net::UdpSocket, time::timeout};
use tokio_tungstenite::{
    WebSocketStream, client_async_with_config,
    tungstenite::{Message, client::IntoClientRequest, protocol::WebSocketConfig},
};
use zeroize::Zeroizing;

const HOST: &str = "api.prod.signalling.ring.devices.a2z.com";

const STUN_HOST: &str = "stun.kinesisvideo.us-east-1.amazonaws.com";
const COOKIE: u32 = 0x2112_a442;

fn binding_reply(packet: &[u8], request: &[u8; 20]) -> Option<SocketAddr> {
    let header = packet.get(..20)?;
    let mut attrs = &packet[20..];
    if header[..2] != [1, 1]
        || header[4..] != request[4..]
        || attrs.len() != usize::from(u16::from_be_bytes([header[2], header[3]]))
    {
        return None;
    }
    let mut mapped = None;
    while !attrs.is_empty() {
        let attr = attrs.get(..4)?;
        let len = usize::from(u16::from_be_bytes([attr[2], attr[3]]));
        let value = attrs.get(4..4 + len)?;
        if attr[..2] == [0, 0x20] {
            if mapped.is_some() || value.len() != 8 || value[1] != 1 {
                return None;
            }
            let port = u16::from_be_bytes([value[2], value[3]]) ^ 0x2112;
            let ip = u32::from_be_bytes(value[4..].try_into().ok()?) ^ COOKIE;
            mapped = Some(SocketAddr::from((ip.to_be_bytes(), port)));
        }
        attrs = attrs.get(4 + len.next_multiple_of(4)..)?;
    }
    mapped.filter(|addr| super::peer::endpoint(*addr))
}

async fn binding(socket: &UdpSocket, server: SocketAddr) -> Option<SocketAddr> {
    let mut request = [0u8; 20];
    request[1] = 1;
    request[4..8].copy_from_slice(&COOKIE.to_be_bytes());
    getrandom::getrandom(&mut request[8..]).ok()?;
    socket.send_to(&request, server).await.ok()?;
    let mut buf = [0u8; 1501];
    for _ in 0..8 {
        let (n, source) = socket.recv_from(&mut buf).await.ok()?;
        if source == server
            && n < buf.len()
            && let Some(addr) = binding_reply(&buf[..n], &request)
        {
            return Some(addr);
        }
    }
    None
}

async fn mapped_address(socket: &UdpSocket) -> Option<SocketAddr> {
    let server = tokio::net::lookup_host((STUN_HOST, 443))
        .await
        .ok()?
        .find(|addr| super::peer::endpoint(*addr))?;
    binding(socket, server).await
}

fn signal_error(code: &'static str) -> Fault {
    observe::incident("ring_signal", code, None);
    STREAM
}

#[derive(Default)]
struct Signals {
    ping: Option<Instant>,
    pong: Option<Instant>,
    same_session: Option<bool>,
    ended: Option<&'static str>,
    close_code: Option<u8>,
}

impl Signals {
    fn end(&mut self, category: &'static str) -> Fault {
        if !category.starts_with("close_") {
            self.close_code = None;
        }
        self.ended = Some(category);
        observe::incident("ring_end", category, None);
        Fault("ring_ended")
    }

    fn report(
        &self,
        peer: &Peer,
        elapsed: Duration,
        stream: Duration,
    ) -> Option<super::Termination> {
        let age = |t: Instant| observe::millis(t.elapsed());
        Some(super::Termination {
            category: self.ended?,
            close_code: self.close_code,
            at_ms: crate::library::now(),
            input_ms: observe::millis(elapsed),
            stream_ms: observe::millis(stream),
            same_session: self.same_session,
            talk_negotiated: peer.talk_negotiated(),
            since_ping_ms: self.ping.map(age),
            since_pong_ms: self.pong.map(age),
        })
    }
}

struct Dialog {
    id: String,
    camera: u64,
    session: Option<String>,
    answered: bool,
    active: bool,
    signals: Signals,
}

impl Dialog {
    fn matches_session(&self, prior: &Self) -> Option<bool> {
        if self.camera != prior.camera {
            return None;
        }
        Some(self.session.as_ref()? == prior.session.as_ref()?)
    }

    fn offer(&self, sdp: &str, sound: bool) -> Value {
        json!({"method":"live_view","dialog_id":self.id,"body":{
            "doorbot_id":self.camera,
            "type":"offer","sdp":sdp,"stream_options":{"audio_enabled":sound,"video_enabled":true}
        }})
    }

    fn options(&self, sound: bool) -> Value {
        let mut options = self.command("stream_options");
        options["body"]["audio_enabled"] = json!(sound);
        options["body"]["video_enabled"] = json!(true);
        options
    }

    fn speaker(&self, enabled: bool) -> Value {
        let mut message = self.command("camera_options");
        message["body"]["stealth_mode"] = json!(!enabled);
        message
    }

    fn command(&self, method: &str) -> Value {
        json!({"method":method,"dialog_id":self.id,"body":{"doorbot_id":self.camera,"session_id":self.session}})
    }

    fn receive(&mut self, message: Message, peer: &mut Peer) -> Result<Option<Value>> {
        match message {
            Message::Text(_) | Message::Binary(_) => {
                let value: Value = serde_json::from_slice(&message.into_data())
                    .map_err(|_| signal_error("json"))?;
                self.handle(&value, peer)
            }
            Message::Close(frame) => {
                let category = match frame.map(|f| u16::from(f.code)) {
                    Some(1000) => "ws_normal",
                    Some(1001) => "ws_going_away",
                    Some(1008) => "ws_policy",
                    Some(1011) => "ws_server_error",
                    Some(1012) => "ws_restart",
                    Some(1013) => "ws_try_later",
                    Some(_) => "ws_other",
                    None => "ws_unspecified",
                };
                Err(self.signals.end(category))
            }
            _ => Ok(None),
        }
    }

    fn handle(&mut self, message: &Value, peer: &mut Peer) -> Result<Option<Value>> {
        let method = message["method"]
            .as_str()
            .ok_or_else(|| signal_error("method"))?;
        let body = &message["body"];
        let same_camera = body.get("doorbot_id").is_none_or(|id| {
            id == self.camera
                || id.as_str().and_then(|v| v.parse::<u64>().ok()) == Some(self.camera)
        });
        if method == "pong" {
            if self.active
                && message.get("dialog_id").is_none_or(|v| v == &self.id)
                && self
                    .session
                    .as_deref()
                    .is_some_and(|s| body["session_id"] == s)
                && same_camera
            {
                self.signals.pong = Some(Instant::now());
            }
            return Ok(None);
        }
        if matches!(method, "notification" | "camera_started" | "stream_info") {
            return Ok(None);
        }
        if let Some(id) = message.get("dialog_id")
            && id != &self.id
        {
            return Err(signal_error(if id.is_null() || id == "" {
                "empty_dialog"
            } else {
                "other_dialog"
            }));
        }
        if !same_camera {
            return Err(signal_error("other_camera"));
        }
        if self
            .session
            .as_ref()
            .zip(body.get("session_id"))
            .is_some_and(|(a, b)| b != a)
        {
            return Err(signal_error("other_session"));
        }
        match method {
            "session_created" | "session_started" => {
                let value = &body["session_id"];
                if value.is_null() || value == "" {
                    return Ok(None);
                }
                let session = value.as_str().ok_or_else(|| signal_error("session_type"))?;
                if session.len() > 16 * 1024 {
                    return Err(signal_error("session_size"));
                }
                if self.session.is_none() {
                    self.session = Some(session.to_owned());
                }
            }
            "sdp" => {
                let sdp = body["sdp"]
                    .as_str()
                    .ok_or_else(|| signal_error("description"))?;
                observe::start("ring_answer").result(peer.answer(sdp))?;
                self.answered = true;
            }
            "ice" => {
                if let Some(line) = body["ice"].as_str() {
                    peer.candidate(line)?;
                }
            }
            "ping" if self.session.is_some() => return Ok(Some(self.command("pong"))),
            "close" => {
                let reason = &body["reason"];
                self.signals.close_code = reason["code"]
                    .as_u64()
                    .filter(|v| *v < 64)
                    .and_then(|v| u8::try_from(v).ok());
                let category = match reason["code"].as_u64() {
                    Some(0) => "close_normal",
                    Some(5) => "close_auth_or_session",
                    Some(6) if reason["text"] == "Timeout waiting for ping" => "close_ping_timeout",
                    Some(6) => "close_timeout",
                    Some(_) => "close_other",
                    None => "close_unspecified",
                };
                return Err(self.signals.end(category));
            }
            "error" => return Err(self.signals.end("provider_error")),
            _ => {}
        }
        if self.session.is_some() && self.answered && !self.active {
            self.active = true;
            return Ok(Some(self.command("activate_session")));
        }
        Ok(None)
    }
}

fn signal_request(ticket: &str) -> Result<hyper::Request<()>> {
    let mut address = url::Url::parse(&format!("wss://{HOST}/ws")).map_err(|_| UNAVAILABLE)?;
    address
        .query_pairs_mut()
        .append_pair("api_version", "4.0")
        .append_pair("auth_type", "ring_solutions")
        .append_pair("client_id", &format!("ring_site-{}", random_id()?))
        .append_pair("token", ticket);
    let mut request = address
        .as_str()
        .into_client_request()
        .map_err(|_| UNAVAILABLE)?;
    request.headers_mut().insert(
        header::USER_AGENT,
        header::HeaderValue::from_static(USER_AGENT),
    );
    Ok(request)
}

pub(super) struct Call {
    dialog: Dialog,
    sound: bool,
    speaking: bool,
    due: Instant,
    timestamp: u64,
    socket: WebSocketStream<Channel>,
    pub(super) udp: UdpSocket,
    pub(super) peer: Peer,
}

impl Call {
    pub(super) async fn channel() -> Result<Channel> {
        let connect = hedged("ring_signal_tls", |choice| tls(HOST, choice));
        observe::start("ring_signal_tls").result(connect.await)
    }

    pub(super) async fn open(
        channel: Channel,
        camera: u64,
        ticket: Zeroizing<String>,
        sound: bool,
        duplex: bool,
    ) -> Result<Self> {
        let IpAddr::V4(ip) = channel
            .get_ref()
            .0
            .local_addr()
            .map_err(|_| UNAVAILABLE)?
            .ip()
        else {
            return Err(UNAVAILABLE);
        };
        let udp = UdpSocket::bind(SocketAddr::from((ip, 0)))
            .await
            .map_err(|_| UNAVAILABLE)?;
        let request = signal_request(&ticket)?;
        let config = WebSocketConfig::default()
            .read_buffer_size(16384)
            .write_buffer_size(16384)
            .max_message_size(Some(256 * 1024))
            .max_frame_size(Some(256 * 1024));
        let upgrade = async {
            let stage = observe::start("ring_upgrade");
            stage.result(
                client_async_with_config(request, channel, Some(config))
                    .await
                    .map_err(|_| UNAVAILABLE),
            )
        };
        let (handshake, discovered) = tokio::join!(
            upgrade,
            timeout(Duration::from_millis(700), mapped_address(&udp))
        );
        let (socket, _) = handshake?;
        let (peer, sdp) = Peer::negotiate(
            udp.local_addr().map_err(|_| UNAVAILABLE)?,
            discovered.ok().flatten(),
            Instant::now(),
            duplex,
        )?;
        let dialog = Dialog {
            id: random_id()?,
            camera,
            session: None,
            answered: false,
            active: false,
            signals: Signals::default(),
        };
        let mut call = Self {
            dialog,
            sound,
            speaking: false,
            due: Instant::now(),
            timestamp: 0,
            socket,
            udp,
            peer,
        };
        observe::start("ring_offer").result(call.send(call.dialog.offer(&sdp, sound)).await)?;
        Ok(call)
    }

    async fn send(&mut self, value: Value) -> Result<()> {
        timeout(
            Duration::from_secs(3),
            self.socket.send(Message::text(value.to_string())),
        )
        .await
        .map_err(|_| Fault("timeout"))?
        .map_err(|_| STREAM)
    }

    async fn ping(&mut self) -> Result<()> {
        if self.dialog.active {
            self.send(self.dialog.command("ping")).await?;
            self.dialog.signals.ping = Some(Instant::now());
        }
        Ok(())
    }

    pub(super) async fn voice(
        &mut self,
        feed: &super::super::live::Feed,
        wake: Instant,
    ) -> Result<Instant> {
        let now = Instant::now();
        let active = {
            let mut speaker = feed.speaker()?;
            speaker.enable(self.dialog.active && self.peer.can_talk());
            speaker.active(now)
        };
        if active != self.speaking {
            self.send(self.dialog.speaker(active)).await?;
            self.speaking = active;
        }
        if !active {
            return Ok(wake.min(now + Duration::from_millis(40)));
        }
        let now = Instant::now();
        if now >= self.due {
            let packet = feed.speaker()?.packet(now);
            if let Some(data) = packet {
                self.peer.speak(now, self.timestamp, data)?;
                self.timestamp += 20;
            }
            self.due = if now.saturating_duration_since(self.due) > Duration::from_millis(25) {
                now + Duration::from_millis(20)
            } else {
                self.due + Duration::from_millis(20)
            };
        }
        Ok(wake.min(self.due))
    }

    pub(super) async fn advance(
        &mut self,
        wake: Instant,
        buf: &mut [u8],
        ping: &mut tokio::time::Interval,
    ) -> Result<()> {
        let message = tokio::select! {
            ()=tokio::time::sleep_until(wake.into())=>return self.peer.tick(Instant::now()),
            _=ping.tick()=>return self.ping().await,
            incoming=self.udp.recv_from(buf)=>{
                let (n,source)=incoming.map_err(|_|super::peer::failure("receive"))?;
                return self.peer.packet(Instant::now(),source,&buf[..n]);
            },
            incoming=self.socket.next()=>incoming.ok_or_else(||signal_error("end"))?.map_err(|_|signal_error("read"))?,
        };
        if let Some(reply) = self.dialog.receive(message, &mut self.peer)? {
            if reply["method"] == "activate_session" {
                observe::start("ring_activate").result(self.send(reply).await)?;
                self.send(self.dialog.options(self.sound)).await?;
            } else {
                observe::start("ring_pong").result(self.send(reply).await)?;
            }
        }
        Ok(())
    }

    pub(super) fn termination(
        &self,
        elapsed: Duration,
        stream: Duration,
    ) -> Option<super::Termination> {
        self.dialog.signals.report(&self.peer, elapsed, stream)
    }

    pub(super) fn note_handoff(&mut self, prior: &Self) {
        self.dialog.signals.same_session = self.dialog.matches_session(&prior.dialog);
    }

    pub(super) async fn close(&mut self) -> Result<()> {
        timeout(Duration::from_secs(2), self.socket.close(None))
            .await
            .map_err(|_| Fault("teardown"))?
            .map_err(|_| Fault("teardown"))
    }
}

#[cfg(test)]
pub(super) fn trickle(peer: &mut Peer, reply: &str) -> Result<()> {
    let mut dialog = Dialog {
        id: random_id()?,
        camera: 7,
        session: None,
        answered: false,
        active: false,
        signals: Signals::default(),
    };
    let mut sdp = String::new();
    let mut candidates = Vec::new();
    for line in reply.lines() {
        if let Some(value) = line.strip_prefix("a=candidate:") {
            candidates.push(value);
        } else {
            sdp.push_str(line);
            sdp.push_str("\r\n");
        }
    }
    let id = random_id()?;
    let created = json!({"method":"session_created","dialog_id":dialog.id,"body":{"session_id":id,"doorbot_id":7}});
    assert!(dialog.handle(&created, peer)?.is_none());
    let answer = json!({"method":"sdp","dialog_id":dialog.id,"body":{"session_id":id,"sdp":sdp,"type":"answer"}});
    let activate = dialog.handle(&answer, peer)?.ok_or(STREAM)?;
    assert_eq!(activate["method"], "activate_session");
    assert_eq!(activate["body"]["doorbot_id"], 7);
    assert_eq!(activate["body"]["session_id"], id);
    for candidate in candidates {
        let event = json!({"method":"ice","body":{"doorbot_id":7,"ice":format!("candidate:{candidate}"),"mlineindex":0}});
        assert!(dialog.handle(&event, peer)?.is_none());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn websocket_upgrade_identifies_argus() -> Result<()> {
        let request = signal_request(&random_id()?)?;
        assert_eq!(request.uri().host(), Some(HOST));
        assert_eq!(request.uri().path(), "/ws");
        assert_eq!(request.headers()["upgrade"], "websocket");
        assert!(
            request
                .headers()
                .get("user-agent")
                .and_then(|v| v.to_str().ok())
                .is_some_and(|v| v.starts_with("Argus-Home/")),
            "Live View requires a client identity on the WebSocket upgrade"
        );
        Ok(())
    }

    #[test]
    fn an_already_started_session_can_activate_and_answer_a_ping() -> Result<()> {
        let mut dialog = Dialog {
            id: random_id()?,
            camera: 23,
            session: None,
            answered: true,
            active: false,
            signals: Signals::default(),
        };
        let (mut peer, _) = Peer::offer(([192, 0, 2, 1], 51000).into(), None, Instant::now())?;
        let id = random_id()?;
        let mut event = json!({
            "method":"session_started","dialog_id":dialog.id,
            "body":{"session_id":id,"doorbot_id":23}
        });
        let response = dialog.handle(&event, &mut peer)?;
        assert!(
            response.is_some(),
            "A started session should activate the selected camera"
        );
        let activate = response.ok_or(STREAM)?;
        assert_eq!(activate["method"], "activate_session");
        assert_eq!(activate["body"]["session_id"], id);
        assert!(dialog.handle(&event, &mut peer)?.is_none());
        event["method"] = json!("ping");
        let pong = dialog.handle(&event, &mut peer)?.ok_or(STREAM)?;
        assert_eq!(pong["method"], "pong");
        assert_eq!(pong["body"]["session_id"], id);
        assert_eq!(pong["body"]["doorbot_id"], 23);
        event["body"]["session_id"] = json!(random_id()?);
        assert!(dialog.handle(&event, &mut peer).is_err());
        Ok(())
    }

    #[tokio::test]
    async fn only_matching_stun_responses_on_the_video_socket_can_supply_an_address() -> Result<()>
    {
        let local = UdpSocket::bind("127.0.0.1:0").await?;
        let server = UdpSocket::bind("127.0.0.1:0").await?;
        let other = UdpSocket::bind("127.0.0.1:0").await?;
        let remote = server.local_addr()?;
        let mock = async {
            let mut buffer = [0; 32];
            let (n, addr) = server.recv_from(&mut buffer).await?;
            assert_eq!(n, 20);
            assert_eq!(addr, local.local_addr()?);
            assert_eq!(buffer[..8], [0, 1, 0, 0, 0x21, 0x12, 0xa4, 0x42]);
            let mut reply = buffer[..20].to_vec();
            reply[0] = 1;
            reply[3] = 20;
            reply.extend_from_slice(&[
                0x80, 0x22, 0, 1, b'a', 0, 0, 0, 0, 0x20, 0, 8, 0, 1, 0xe2, 0x42, 0x20, 0x13, 0xa5,
                0x43,
            ]);
            let request = buffer[..20].try_into().map_err(|_| STREAM)?;
            for k in 0..reply.len() {
                assert_eq!(binding_reply(&reply[..k], &request), None);
            }
            let mut wrong = reply.clone();
            wrong[35] ^= 1;
            other.send_to(&wrong, addr).await?;
            wrong[8] ^= 1;
            server.send_to(&wrong, addr).await?;
            wrong[8] ^= 1;
            wrong[36] = 0x5e;
            assert_eq!(binding_reply(&wrong, &request), None);
            server.send_to(&wrong, addr).await?;
            server.send_to(&reply, addr).await?;
            Ok::<(), Fault>(())
        };
        let (mapping, sent) = timeout(Duration::from_secs(3), async {
            tokio::join!(binding(&local, remote), mock)
        })
        .await
        .map_err(|_| STREAM)?;
        sent?;
        assert_eq!(mapping, Some(SocketAddr::from(([1, 1, 1, 1], 50000))));
        Ok(())
    }

    #[test]
    fn session_notices_preserve_a_long_opaque_id_and_reject_changes() -> Result<()> {
        let mut dialog = Dialog {
            id: random_id()?,
            camera: 21,
            session: None,
            answered: true,
            active: false,
            signals: Signals::default(),
        };
        let (mut peer, _) = Peer::offer(([192, 0, 2, 1], 51000).into(), None, Instant::now())?;
        let prefix = "a".repeat(800);
        let id = format!("{prefix}b");
        let mut msg = json!({"method":"session_created","dialog_id":dialog.id,
                            "body":{"doorbot_id":21,"session_id":id}});
        let reply = dialog.handle(&msg, &mut peer);
        assert!(
            matches!(reply, Ok(Some(_))),
            "Session notice did not activate"
        );
        let activation = reply?.ok_or(STREAM)?;
        assert_eq!(activation["method"], "activate_session");
        assert_eq!(activation["body"]["session_id"], id);
        msg["method"] = json!("ping");
        assert_eq!(
            dialog.handle(&msg, &mut peer)?.ok_or(STREAM)?["body"]["session_id"],
            id
        );
        msg["body"]["session_id"] = json!(format!("{prefix}c"));
        assert!(dialog.handle(&msg, &mut peer).is_err());
        assert_eq!(dialog.session.as_deref(), Some(id.as_str()));
        Ok(())
    }

    #[test]
    fn session_notices_wait_for_a_usable_id_without_activating_early() -> Result<()> {
        let mut dialog = Dialog {
            id: random_id()?,
            camera: 24,
            session: None,
            answered: true,
            active: false,
            signals: Signals::default(),
        };
        let (mut peer, _) = Peer::offer(([192, 0, 2, 1], 51000).into(), None, Instant::now())?;
        let mut msg =
            json!({"method":"session_started","dialog_id":dialog.id,"body":{"doorbot_id":24}});
        for body in [
            json!({"doorbot_id":24}),
            json!({"doorbot_id":24,"session_id":null}),
            json!({"doorbot_id":24,"session_id":""}),
        ] {
            msg["body"] = body;
            assert_eq!(
                dialog.handle(&msg, &mut peer),
                Ok(None),
                "Session notice ended the call before identification"
            );
            assert!(!dialog.active && dialog.session.is_none());
        }
        for invalid in [json!(4), json!("x".repeat(16 * 1024 + 1))] {
            msg["body"]["session_id"] = invalid;
            assert!(dialog.handle(&msg, &mut peer).is_err());
            assert!(!dialog.active && dialog.session.is_none());
        }
        msg["method"] = json!("session_created");
        msg["body"]["session_id"] = json!(random_id()?);
        assert_eq!(
            dialog.handle(&msg, &mut peer)?.ok_or(STREAM)?["body"],
            msg["body"]
        );
        assert!(dialog.handle(&msg, &mut peer)?.is_none());
        Ok(())
    }

    #[test]
    fn unrelated_status_cannot_interrupt_or_change_a_call() -> Result<()> {
        let mut dialog = Dialog {
            id: random_id()?,
            camera: 27,
            session: None,
            answered: true,
            active: false,
            signals: Signals::default(),
        };
        let (mut peer, _) = Peer::offer(([192, 0, 2, 1], 51000).into(), None, Instant::now())?;
        let mut notice = json!({
            "method": "notification", "dialog_id": random_id()?,
            "body": {"doorbot_id": 28, "session_id": random_id()?}
        });
        for name in ["notification", "camera_started", "stream_info", "pong"] {
            notice["method"] = json!(name);
            assert_eq!(
                dialog.handle(&notice, &mut peer),
                Ok(None),
                "Unrelated status interrupted Live View"
            );
            assert!(dialog.session.is_none() && !dialog.active);
        }
        notice["method"] = json!("session_started");
        assert!(dialog.handle(&notice, &mut peer).is_err());
        assert!(dialog.session.is_none() && !dialog.active);
        let selected = json!({"method":"session_created","dialog_id":dialog.id,
                             "body":{"doorbot_id":27, "session_id":random_id()?}});
        let activate = dialog.handle(&selected, &mut peer)?.ok_or(STREAM)?;
        assert_eq!(activate["body"], selected["body"]);
        assert_eq!(activate["method"], "activate_session");
        Ok(())
    }

    #[test]
    fn incoming_reasons_survive_retry_classification() -> Result<()> {
        let mut dialog = Dialog {
            id: random_id()?,
            camera: 7,
            session: Some("chosen".into()),
            answered: true,
            active: true,
            signals: Signals::default(),
        };
        let (mut peer, _) = Peer::offer(([192, 0, 2, 1], 51000).into(), None, Instant::now())?;
        for (method, code, label) in [
            ("close", json!(6), "close_timeout"),
            ("close", json!(5), "close_auth_or_session"),
            ("close", json!(0), "close_normal"),
            ("close", json!(11), "close_other"),
            ("close", json!(111_222), "close_other"),
            ("close", json!(null), "close_unspecified"),
            ("error", json!(6), "provider_error"),
        ] {
            let body =
                json!({"session_id":"chosen","reason":{"code":code,"text":"private payload"}});
            let message = json!({"method":method,"body":body});
            assert_eq!(dialog.handle(&message, &mut peer), Err(Fault("ring_ended")));
            assert!(
                observe::saw_incident("ring_end", label),
                "missing category {label}"
            );
            assert_eq!(dialog.signals.ended, Some(label));
            let numeric = if method == "close" {
                code.as_u64().filter(|v| *v < 64)
            } else {
                None
            };
            assert_eq!(dialog.signals.close_code.map(u64::from), numeric);
            dialog.signals.ended = None;
        }
        Ok(())
    }

    #[test]
    fn only_comparable_handoffs_have_a_session_match() {
        let dialog = |camera, name: Option<&str>| Dialog {
            id: String::new(),
            camera,
            session: name.map(str::to_owned),
            answered: true,
            active: true,
            signals: Signals::default(),
        };
        let initial = dialog(3, Some("first"));
        assert_eq!(dialog(3, None).matches_session(&initial), None);
        assert_eq!(dialog(8, Some("first")).matches_session(&initial), None);
        assert_eq!(
            dialog(3, Some("first")).matches_session(&initial),
            Some(true)
        );
        assert_eq!(
            dialog(3, Some("next")).matches_session(&initial),
            Some(false)
        );
    }

    #[test]
    fn active_close_keeps_only_bounded_metadata_across_reconnects() -> Result<()> {
        use tokio_tungstenite::tungstenite::protocol::CloseFrame;
        let mut dialog = Dialog {
            id: random_id()?,
            camera: 3,
            session: Some("selected".into()),
            answered: true,
            active: true,
            signals: Signals::default(),
        };
        let (mut peer, _) = Peer::offer(([192, 0, 2, 1], 51000).into(), None, Instant::now())?;
        let feed = super::super::live::Feed::default();
        let wrong = json!({"method":"close", "body":{"session_id":"other","reason":{"code":6}}});
        assert_eq!(
            dialog.receive(Message::text(wrong.to_string()), &mut peer),
            Err(STREAM)
        );
        assert!(
            dialog
                .signals
                .report(&peer, Duration::ZERO, Duration::ZERO)
                .is_none()
        );
        for (id, camera, expected) in [
            ("other", "3", false),
            ("selected", "999999", false),
            ("selected", "3", true),
        ] {
            let pong = json!({"method":"pong", "body":{"session_id":id,"doorbot_id":camera}});
            assert_eq!(
                dialog.receive(Message::text(pong.to_string()), &mut peer),
                Ok(None)
            );
            assert_eq!(dialog.signals.pong.is_some(), expected);
        }
        dialog.signals.same_session = Some(true);
        let ping_end = json!({"method":"close","body":{"session_id":"selected","reason":{"code":6,"text":"Timeout waiting for ping"}}});
        let message = Message::binary(ping_end.to_string().into_bytes());
        assert_eq!(dialog.receive(message, &mut peer), Err(Fault("ring_ended")));
        assert_eq!(dialog.signals.ended, Some("close_ping_timeout"));
        for (raw, expected) in [
            (Some(1000), "ws_normal"),
            (Some(1012), "ws_restart"),
            (None, "ws_unspecified"),
            (Some(4321), "ws_other"),
        ] {
            let message = Message::Close(raw.map(|n: u16| CloseFrame {
                code: n.into(),
                reason: "untrusted".into(),
            }));
            assert_eq!(dialog.receive(message, &mut peer), Err(Fault("ring_ended")));
            let record = dialog
                .signals
                .report(&peer, Duration::from_secs(177), Duration::from_secs(719))
                .ok_or(STREAM)?;
            feed.note_end(record);
            feed.interrupt();
            let row = json!(feed.last_end());
            assert_eq!(row["category"], expected);
            assert_eq!(row["input_ms"], 177_000);
            assert_eq!(row["stream_ms"], 719_000);
            assert_eq!(row["same_session"], true);
            assert_eq!(row["talk_negotiated"], false);
            assert!(!row.to_string().contains("selected"));
            assert!(row["since_ping_ms"].is_null());
            assert!(row["since_pong_ms"].is_u64());
            assert!(!row.to_string().contains("untrusted"));
        }
        Ok(())
    }

    #[test]
    fn live_view_requests_both_camera_tracks() -> Result<()> {
        let dialog = Dialog {
            id: random_id()?,
            camera: 7,
            session: None,
            answered: false,
            active: false,
            signals: Signals::default(),
        };
        let (_, sdp) = Peer::offer(([192, 0, 2, 1], 51000).into(), None, Instant::now())?;
        assert_eq!(
            dialog.offer(&sdp, true)["body"]["stream_options"],
            json!({"audio_enabled":true,"video_enabled":true})
        );
        Ok(())
    }

    #[test]
    fn setup_preview_is_for_the_selected_video_only_and_activated_once() -> Result<()> {
        let mut dialog = Dialog {
            id: random_id()?,
            camera: 7,
            session: None,
            answered: true,
            active: false,
            signals: Signals::default(),
        };
        let (mut peer, sdp) = Peer::offer(([192, 0, 2, 1], 51000).into(), None, Instant::now())?;
        let offer = dialog.offer(&sdp, false);
        assert_eq!(
            offer["body"]["stream_options"],
            json!({"audio_enabled":false,"video_enabled":true})
        );
        assert_eq!(offer["body"]["doorbot_id"], 7);
        assert!(
            dialog
                .handle(&json!({"method":"ice","body":{"doorbot_id":9}}), &mut peer)
                .is_err()
        );
        assert!(
            dialog
                .handle(&json!({"method":"ice","dialog_id":random_id()?}), &mut peer)
                .is_err()
        );
        let id = random_id()?;
        let msg = json!({"method":"session_created","body":{"session_id":id}});
        let activate = dialog.handle(&msg, &mut peer)?.ok_or(STREAM)?;
        assert_eq!(activate["method"], "activate_session");
        assert_eq!(activate["body"]["session_id"], id);
        assert_eq!(activate["body"]["doorbot_id"], 7);
        assert_eq!(
            dialog.options(true)["body"],
            json!({
                "audio_enabled": true, "video_enabled": true, "session_id": id, "doorbot_id": 7
            })
        );
        assert_eq!(dialog.options(false)["body"]["audio_enabled"], false);
        let speaker = dialog.speaker(true);
        assert_eq!(speaker["method"], "camera_options");
        assert_eq!(
            speaker["body"],
            json!({"doorbot_id":7,"session_id":id,"stealth_mode":false})
        );
        assert_eq!(dialog.speaker(false)["body"]["stealth_mode"], true);
        assert!(dialog.handle(&msg, &mut peer)?.is_none());
        assert_eq!(
            dialog.handle(&json!({"method":"close"}), &mut peer),
            Err(Fault("ring_ended"))
        );
        Ok(())
    }
}
