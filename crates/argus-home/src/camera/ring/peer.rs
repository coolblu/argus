use super::super::{Fault, Result, STREAM};
use crate::observe;
use std::{net::SocketAddr, time::Instant};
use str0m::{
    Candidate, Event, IceConnectionState, Input, Output, Rtc, RtcConfig, RtcError,
    change::{SdpAnswer, SdpPendingOffer},
    media::{Direction, MediaKind, MediaTime, Mid},
    net::{Protocol, Receive, Transmit},
};

pub(super) fn failure(code: &'static str) -> Fault {
    observe::incident("ring_peer", code, None);
    STREAM
}

fn transport(error: &RtcError) -> Fault {
    failure(match error {
        RtcError::RemoteSdp(_) | RtcError::Sdp(_) => "description",
        RtcError::Dtls(_) => "dtls",
        RtcError::Ice(_) => "ice",
        RtcError::Packet(..) => "packet",
        RtcError::Rtp(_) => "rtp",
        RtcError::Io(_) | RtcError::Net(_) => "network",
        RtcError::UnknownPt(_) | RtcError::UnknownRid(_) => "track",
        _ => "rtc",
    })
}

pub(super) struct Peer {
    rtc: Box<Rtc>,
    local: SocketAddr,
    mid: Mid,
    pending: Option<SdpPendingOffer>,
    remote: Vec<SocketAddr>,
}

pub(super) struct VideoPacket {
    pub(super) time: MediaTime,
    pub(super) data: std::sync::Arc<[u8]>,
    pub(super) contiguous: bool,
}

pub(super) enum Next {
    Send(Transmit),
    Wait(Instant),
    Video(VideoPacket),
}

pub(super) fn endpoint(address: SocketAddr) -> bool {
    let SocketAddr::V4(addr) = address else {
        return false;
    };
    let ip = addr.ip();
    (addr.port() == 443 || addr.port() >= 1024)
        && !ip.is_private()
        && !ip.is_loopback()
        && !ip.is_link_local()
        && !ip.is_documentation()
        && !matches!(
            ip.octets(),
            [0 | 224..=255, ..]
                | [100, 64..=127, ..]
                | [192, 0, 0, _]
                | [192, 88, 99, _]
                | [198, 18 | 19, ..]
        )
}

fn connection(local: SocketAddr, now: Instant) -> Result<Rtc> {
    let mut rtc = RtcConfig::new()
        .set_crypto_provider(str0m::crypto::from_feature_flags().into())
        .clear_codecs()
        .enable_opus(true, false)
        .enable_h264(true)
        .build(now);
    let candidate = Candidate::host(local, "udp").map_err(|_| STREAM)?;
    rtc.add_local_candidate(candidate).ok_or(STREAM)?;
    Ok(rtc)
}

impl Peer {
    pub(super) fn offer(
        local: SocketAddr,
        mapped: Option<SocketAddr>,
        now: Instant,
    ) -> Result<(Self, String)> {
        let mut rtc = connection(local, now)?;
        if let Some(public) = mapped.filter(|v| *v != local && endpoint(*v)) {
            let candidate =
                Candidate::server_reflexive(public, local, "udp").map_err(|_| STREAM)?;
            rtc.add_local_candidate(candidate).ok_or(STREAM)?;
        }
        let mut change = rtc.sdp_api();
        change.add_media(MediaKind::Audio, Direction::RecvOnly, None, None, None);
        let mid = change.add_media(MediaKind::Video, Direction::RecvOnly, None, None, None);
        let (offer, pending) = change.apply().ok_or(STREAM)?;
        Ok((
            Self {
                rtc: Box::new(rtc),
                mid,
                pending: Some(pending),
                local,
                remote: Vec::new(),
            },
            offer.to_sdp_string(),
        ))
    }

    pub(super) fn candidate(&mut self, raw: &str) -> Result<()> {
        let line = raw.trim().strip_prefix("a=").unwrap_or(raw.trim());
        if line.is_empty() || line.len() > 2048 {
            return Ok(());
        }
        let Ok(candidate) = Candidate::from_sdp_string(line) else {
            return Ok(());
        };
        let address = candidate.addr();
        if candidate.proto() != Protocol::Udp
            || !endpoint(address)
            || self.remote.contains(&address)
        {
            return Ok(());
        }
        if self.remote.len() >= 32 {
            return Err(failure("candidate_limit"));
        }
        self.remote.push(address);
        self.rtc.add_remote_candidate(candidate);
        Ok(())
    }

    pub(super) fn answer(&mut self, raw: &str) -> Result<()> {
        let mut sdp = String::with_capacity(raw.len());
        let mut candidates = Vec::new();
        for line in raw.lines() {
            if line.starts_with("a=candidate:") {
                candidates.push(line);
                continue;
            }
            sdp.push_str(if line == "a=sendrecv" {
                "a=sendonly"
            } else {
                line
            });
            sdp.push_str("\r\n");
        }
        let answer = SdpAnswer::from_sdp_string(&sdp).map_err(|_| STREAM)?;
        self.rtc
            .sdp_api()
            .accept_answer(self.pending.take().ok_or(STREAM)?, answer)
            .map_err(|_| STREAM)?;
        for line in candidates {
            self.candidate(line)?;
        }
        Ok(())
    }

    pub(super) fn tick(&mut self, now: Instant) -> Result<()> {
        self.rtc
            .handle_input(Input::Timeout(now))
            .map_err(|error| transport(&error))
    }

    pub(super) fn packet(&mut self, now: Instant, source: SocketAddr, packet: &[u8]) -> Result<()> {
        if !self.remote.contains(&source) {
            return Ok(());
        }
        let Ok(contents) = packet.try_into() else {
            return Ok(());
        };
        let input = Input::Receive(
            now,
            Receive {
                proto: Protocol::Udp,
                source,
                destination: self.local,
                contents,
            },
        );
        if self.rtc.accepts(&input) {
            self.rtc
                .handle_input(input)
                .map_err(|error| transport(&error))?;
        }
        Ok(())
    }

    pub(super) fn poll(&mut self) -> Result<Next> {
        while self.rtc.is_alive() {
            match self.rtc.poll_output().map_err(|error| transport(&error))? {
                Output::Timeout(t) => return Ok(Next::Wait(t)),
                Output::Transmit(t)
                    if t.proto == Protocol::Udp && self.remote.contains(&t.destination) =>
                {
                    return Ok(Next::Send(t));
                }
                Output::Event(Event::MediaData(data)) if data.mid == self.mid => {
                    return Ok(Next::Video(VideoPacket {
                        time: data.time,
                        data: data.data,
                        contiguous: data.contiguous,
                    }));
                }
                Output::Event(Event::IceConnectionStateChange(
                    IceConnectionState::Disconnected,
                )) => return Err(failure("disconnected")),
                _ => {}
            }
        }
        Err(failure("closed"))
    }
}

#[cfg(test)]
mod tests {
    use super::super::frames::{FIRST, Step, Video};
    use super::*;
    use crate::fault::Fault;
    use std::time::Duration;
    use str0m::{change::SdpOffer, media::MediaTime};

    #[test]
    fn only_remote_public_media_candidates_are_accepted() -> Result<()> {
        let (mut peer, offer) = Peer::offer(([192, 0, 2, 1], 5555).into(), None, Instant::now())?;
        assert_eq!(offer.matches("a=recvonly").count(), 2);
        assert!(offer.contains("H264/90000"));
        assert!(!offer.contains("VP8") && !offer.contains("a=sendrecv"));
        for host in [
            "127.0.0.1",
            "169.254.169.254",
            "100.64.0.1",
            "192.168.1.1",
            "224.0.0.1",
            "::1",
            "0.0.0.0",
        ] {
            peer.candidate(&format!("candidate:1 1 UDP 123 {host} 52000 typ host"))?;
        }
        peer.candidate("candidate:2 1 TCP 123 1.1.1.1 52000 typ host tcptype active")?;
        peer.candidate("candidate:3 1 UDP 123 1.1.1.1 22 typ host")?;
        assert_eq!(peer.remote, [] as [SocketAddr; 0]);
        Ok(())
    }

    #[test]
    fn offer_includes_the_learned_public_address_and_keeps_the_local_socket() -> Result<()> {
        let local = SocketAddr::from(([192, 168, 2, 7], 5000));
        let mapped = SocketAddr::from(([1, 1, 1, 1], 50000));
        let (_, offer) = Peer::offer(local, Some(mapped), Instant::now())?;
        assert!(offer.contains("192.168.2.7 5000 typ host"));
        assert!(offer.contains("1.1.1.1 50000 typ srflx"));
        for invalid in [
            local,
            SocketAddr::from(([127, 0, 0, 1], 50000)),
            SocketAddr::from(([192, 168, 5, 1], 60000)),
        ] {
            assert!(
                !Peer::offer(local, Some(invalid), Instant::now())?
                    .1
                    .contains("typ srflx")
            );
        }
        Ok(())
    }

    #[test]
    fn a_closed_peer_reports_the_failed_transport_without_changing_the_client_error() -> Result<()>
    {
        let (mut peer, _) = Peer::offer(([192, 0, 2, 1], 51000).into(), None, Instant::now())?;
        peer.rtc.disconnect();
        assert!(matches!(peer.poll(), Err(STREAM)));
        assert!(
            crate::observe::saw_incident("ring_peer", "closed"),
            "Missing transport diagnostic"
        );
        Ok(())
    }

    #[test]
    fn synthetic_peer_delivers_h264_over_webrtc() -> Result<()> {
        deliver(None, None)
    }

    #[test]
    fn private_recorder_uses_outgoing_ice_through_address_and_port_translation() -> Result<()> {
        deliver(Some(SocketAddr::from(([203, 0, 113, 7], 53521))), None)
    }

    #[test]
    fn announced_address_delivers_video_to_the_same_private_socket() -> Result<()> {
        let mapped = Some(SocketAddr::from(([8, 8, 4, 4], 53521)));
        deliver(mapped, mapped)
    }
    fn deliver(mapping: Option<SocketAddr>, announced: Option<SocketAddr>) -> Result<()> {
        let local = SocketAddr::from(([192, 168, 2, 7], 5000));
        let on_wire = mapping.unwrap_or(local);
        let mut outbound = false;
        let remote = SocketAddr::from(([1, 1, 1, 1], 51000));
        let mut now = Instant::now();
        let (mut peer, offer) = Peer::offer(local, announced, now)?;
        let mut sender = connection(remote, now)?;
        let answer = sender
            .sdp_api()
            .accept_offer(SdpOffer::from_sdp_string(&offer).map_err(|_| STREAM)?)
            .map_err(|_| STREAM)?;
        let reply = answer.to_sdp_string();
        if mapping.is_some() {
            super::super::signal::trickle(&mut peer, &reply)?;
        } else {
            peer.answer(&reply)?;
        }
        assert_eq!(peer.remote, vec![remote]);
        let mut count = 0_u64;
        let mut received = 0;
        let mut video = Video::default();
        let (tx, mut rx) = super::super::super::mpsc::channel(1);
        for _ in 0..2000 {
            loop {
                match peer.poll()? {
                    Next::Send(t) => {
                        assert_eq!(t.destination, remote);
                        assert_eq!(t.source, local);
                        outbound = true;
                        let data = &*t.contents;
                        sender
                            .handle_input(Input::Receive(
                                now,
                                Receive {
                                    proto: Protocol::Udp,
                                    source: on_wire,
                                    destination: remote,
                                    contents: data.try_into().map_err(|_| STREAM)?,
                                },
                            ))
                            .map_err(|_| STREAM)?;
                    }
                    Next::Video(frame) => {
                        assert_eq!(frame.time.denom(), 90000);
                        let step = video.accept(
                            &frame.data,
                            frame.time.numer().try_into()?,
                            frame.contiguous,
                            true,
                            &tx,
                        )?;
                        received += 1;
                        if step == Step::Preview {
                            let clip = rx.try_recv().map_err(|_| STREAM)?;
                            clip.waiting.end(None, 0);
                            assert_eq!(clip.movie.lengths, [9000, 9000]);
                            assert_eq!(clip.movie.format.width, 16);
                            assert!(outbound);
                            assert_eq!(received, 3);
                            return Ok(());
                        }
                    }
                    Next::Wait(_) => break,
                }
            }
            loop {
                match sender.poll_output().map_err(|_| STREAM)? {
                    Output::Timeout(_) => break,
                    Output::Transmit(t)
                        if t.destination == on_wire && (mapping.is_none() || outbound) =>
                    {
                        peer.packet(now, remote, &t.contents)?;
                    }
                    Output::Transmit(_) | Output::Event(_) => {}
                }
            }
            if sender.is_connected() && count < 8 {
                let writer = sender.writer(peer.mid).ok_or(STREAM)?;
                let pt = writer.payload_params().next().ok_or(STREAM)?.pt();
                let frame = if count % 2 == 0 {
                    FIRST
                } else {
                    &[0, 0, 0, 1, 0x41, 0xe1, 0x14, 0xa0]
                };
                writer
                    .write(pt, now, MediaTime::from_90khz(9000 * count), frame.to_vec())
                    .map_err(|_| STREAM)?;
                count += 1;
            }
            now += Duration::from_millis(5);
            peer.tick(now)?;
            sender
                .handle_input(Input::Timeout(now))
                .map_err(|_| STREAM)?;
        }
        assert_eq!(received, 3, "sent {count} frames");
        Err(Fault("timeout"))
    }
}
