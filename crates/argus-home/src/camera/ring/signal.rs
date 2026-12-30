use super::super::STREAM;
use super::{
    Fault, Result, UNAVAILABLE,
    peer::Peer,
    provider::{Channel, tls},
    random_id,
};
use futures::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::{
    net::{IpAddr, SocketAddr},
    time::{Duration, Instant},
};
use tokio::{net::UdpSocket, time::timeout};
use tokio_tungstenite::{
    WebSocketStream, client_async_with_config,
    tungstenite::{Message, protocol::WebSocketConfig},
};
use zeroize::Zeroizing;

const HOST: &str = "api.prod.signalling.ring.devices.a2z.com";

struct Dialog {
    id: String,
    camera: u64,
    session: Option<String>,
    answered: bool,
    active: bool,
}

impl Dialog {
    fn offer(&self, sdp: &str) -> Value {
        json!({"method":"live_view","dialog_id":self.id,"body":{
            "doorbot_id":self.camera,
            "type":"offer","sdp":sdp,"stream_options":{"audio_enabled":false,"video_enabled":true}
        }})
    }

    fn command(&self, method: &str) -> Value {
        json!({"method":method,"dialog_id":self.id,"body":{"doorbot_id":self.camera,"session_id":self.session}})
    }

    fn handle(&mut self, message: &Value, peer: &mut Peer) -> Result<Option<Value>> {
        let body = &message["body"];
        if message.get("dialog_id").is_some_and(|id| id != &self.id)
            || body.get("doorbot_id").is_some_and(|id| {
                id != self.camera
                    && id.as_str().and_then(|v| v.parse::<u64>().ok()) != Some(self.camera)
            })
            || self
                .session
                .as_ref()
                .zip(body.get("session_id"))
                .is_some_and(|(a, b)| b != a)
        {
            return Err(STREAM);
        }
        match message["method"].as_str().ok_or(STREAM)? {
            "session_created" => {
                let session = body["session_id"]
                    .as_str()
                    .filter(|v| !v.is_empty() && v.len() <= 256)
                    .ok_or(STREAM)?;
                self.session = Some(session.to_owned());
            }
            "sdp" => {
                peer.answer(body["sdp"].as_str().ok_or(STREAM)?)?;
                self.answered = true;
            }
            "ice" => {
                if let Some(line) = body["ice"].as_str() {
                    peer.candidate(line)?;
                }
            }
            "close" | "error" => return Err(Fault("ring_ended")),
            _ => {}
        }
        if self.session.is_some() && self.answered && !self.active {
            self.active = true;
            return Ok(Some(self.command("activate_session")));
        }
        Ok(None)
    }
}

pub(super) struct Call {
    dialog: Dialog,
    socket: WebSocketStream<Channel>,
    pub(super) udp: UdpSocket,
    pub(super) peer: Peer,
}

impl Call {
    pub(super) async fn open(camera: u64, ticket: Zeroizing<String>) -> Result<Self> {
        let channel = tls(HOST).await?;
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
        let (peer, sdp) = Peer::offer(udp.local_addr().map_err(|_| UNAVAILABLE)?, Instant::now())?;
        let mut address = url::Url::parse(&format!("wss://{HOST}/ws")).map_err(|_| UNAVAILABLE)?;
        address
            .query_pairs_mut()
            .append_pair("api_version", "4.0")
            .append_pair("auth_type", "ring_solutions")
            .append_pair("client_id", &format!("ring_site-{}", random_id()?))
            .append_pair("token", &ticket);
        let config = WebSocketConfig::default()
            .read_buffer_size(16384)
            .write_buffer_size(16384)
            .max_message_size(Some(256 * 1024))
            .max_frame_size(Some(256 * 1024));
        let (socket, _) = client_async_with_config(address.as_str(), channel, Some(config))
            .await
            .map_err(|_| UNAVAILABLE)?;
        let dialog = Dialog {
            id: random_id()?,
            camera,
            session: None,
            answered: false,
            active: false,
        };
        let mut call = Self {
            dialog,
            socket,
            udp,
            peer,
        };
        call.send(call.dialog.offer(&sdp)).await?;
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
        }
        Ok(())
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
                let (n,source)=incoming.map_err(|_|STREAM)?;
                return self.peer.packet(Instant::now(),source,&buf[..n]);
            },
            incoming=self.socket.next()=>incoming.ok_or(STREAM)?.map_err(|_|STREAM)?,
        };
        match message {
            Message::Text(_) | Message::Binary(_) => {
                let value: Value =
                    serde_json::from_slice(&message.into_data()).map_err(|_| STREAM)?;
                if let Some(reply) = self.dialog.handle(&value, &mut self.peer)? {
                    self.send(reply).await?;
                }
            }
            Message::Close(_) => return Err(Fault("ring_ended")),
            _ => {}
        }
        Ok(())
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
    fn activation_is_for_the_selected_video_only_and_sent_once() -> Result<()> {
        let mut dialog = Dialog {
            id: random_id()?,
            camera: 7,
            session: None,
            answered: true,
            active: false,
        };
        let (mut peer, sdp) = Peer::offer(([192, 0, 2, 1], 51000).into(), Instant::now())?;
        let offer = dialog.offer(&sdp);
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
        assert!(dialog.handle(&msg, &mut peer)?.is_none());
        assert_eq!(
            dialog.handle(&json!({"method":"close"}), &mut peer),
            Err(Fault("ring_ended"))
        );
        Ok(())
    }
}
