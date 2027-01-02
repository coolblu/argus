use super::super::{Fault, Result, STREAM};
use crate::{camera::audio::Anchor, observe};
use std::{net::SocketAddr, time::Instant};
use str0m::{
    Candidate, Event, IceConnectionState, Input, Output, Rtc, RtcConfig, RtcError,
    change::{SdpAnswer, SdpPendingOffer},
    crypto::{CryptoError, DtlsError, dtls::DtlsVersion},
    media::{Direction, MediaKind, Mid},
    net::{Protocol, Receive, Transmit},
};

pub(super) fn failure(code: &'static str) -> Fault {
    observe::incident("ring_peer", code, None);
    STREAM
}

fn dtls_category(error: &DtlsError) -> &'static str {
    let DtlsError::CryptoError(CryptoError::Other(detail)) = error else {
        return "dtls";
    };
    let Some(reason) = detail.strip_prefix("DTLS error: ") else {
        return "dtls";
    };
    match reason {
        "security error: extended master secret not negotiated" => "dtls_extension",
        "security error: no mutually acceptable cipher suite"
        | "security error: no common cipher suite found" => "dtls_suite",
        _ if reason.starts_with("security error: received fatal alert:") => "dtls_alert",
        _ if reason.starts_with("security error: unsupported DTLS version") => "dtls_version",
        _ if reason.starts_with("security error:") => "dtls_policy",
        "certificate error: no client certificate received"
        | "certificate error: no client certificate for verification" => "dtls_client_missing",
        "certificate error: no server certificate received"
        | "certificate error: no server certificate for verification" => "dtls_server_missing",
        "certificate error: failed to parse certificate" => "dtls_certificate_format",
        "certificate error: unsupported EC curve"
        | "certificate error: missing EC curve parameter in certificate"
        | "certificate error: invalid EC curve parameter in certificate" => {
            "dtls_certificate_curve"
        }
        _ if reason.starts_with("certificate error: unsupported hash algorithm:") => {
            "dtls_certificate_hash"
        }
        _ if reason.starts_with("certificate error:") => "dtls_certificate",
        _ if reason.starts_with("crypto error:") => "dtls_crypto",
        _ if reason.starts_with("unexpected message:") => "dtls_message",
        _ if reason.starts_with("invalid state:") => "dtls_state",
        _ => "dtls",
    }
}

fn transport(error: &RtcError) -> Fault {
    failure(match error {
        RtcError::RemoteSdp(_) | RtcError::Sdp(_) => "description",
        RtcError::Dtls(error) => dtls_category(error),
        RtcError::Ice(_) => "ice",
        RtcError::Packet(..) => "packet",
        RtcError::Rtp(_) => "rtp",
        RtcError::Io(_) | RtcError::Net(_) => "network",
        RtcError::UnknownPt(_) | RtcError::UnknownRid(_) => "track",
        _ => "rtc",
    })
}

#[derive(Clone, Copy, Default, serde::Serialize)]
pub(in crate::camera) struct VideoReport {
    rtx: bool,
    max_frame_packets: u64,
    max_assembly_ms: u64,
    pub(super) frames: u64,
    breaks: u64,
    pub(super) audio_packets: u64,
    audio_breaks: u64,
    audio_wait_ms: u64,
    packets: Option<u64>,
    nacks: Option<u64>,
    plis: Option<u64>,
    jitter_ms: Option<u32>,
    rtt_ms: Option<u64>,
    ice_rtt_ms: Option<u64>,
}

pub(super) struct Peer {
    rtc: Box<Rtc>,
    pub(super) video: VideoReport,
    local: SocketAddr,
    mid: Mid,
    audio: Mid,
    duplex: bool,
    pending: Option<SdpPendingOffer>,
    remote: Vec<SocketAddr>,
}

#[derive(Clone)]
pub(super) struct Packet {
    pub(super) stamp: Anchor,
    pub(super) data: std::sync::Arc<[u8]>,
    pub(super) contiguous: bool,
}

pub(super) enum Next {
    Send(Transmit),
    Wait(Instant),
    Video(Packet),
    Audio(Packet),
}

pub(super) use crate::outbound::endpoint;

#[cfg(any(test, not(feature = "ring-openssl")))]
fn portable(version: DtlsVersion) -> RtcConfig {
    RtcConfig::new()
        .set_dtls_version(version)
        .set_crypto_provider(str0m::crypto::from_feature_flags().into())
}

#[cfg(feature = "ring-openssl")]
fn system_tls() -> RtcConfig {
    RtcConfig::new()
        .set_dtls_version(DtlsVersion::Dtls12)
        .set_crypto_provider(str0m_openssl::default_provider().into())
}

fn connection(local: SocketAddr, now: Instant, config: RtcConfig) -> Result<Rtc> {
    let mut rtc = config
        .set_fingerprint_verification(true)
        .set_stats_interval(Some(std::time::Duration::from_secs(1)))
        .clear_codecs()
        .set_reordering_timeout_audio(Some(std::time::Duration::from_millis(145)))
        .enable_opus(true, false)
        .enable_h264(true)
        .build(now);
    let candidate = Candidate::host(local, "udp").map_err(|_| STREAM)?;
    rtc.add_local_candidate(candidate).ok_or(STREAM)?;
    Ok(rtc)
}

impl Peer {
    #[cfg(test)]
    pub(super) fn offer(
        local: SocketAddr,
        mapped: Option<SocketAddr>,
        now: Instant,
    ) -> Result<(Self, String)> {
        Self::negotiate(local, mapped, now, false)
    }

    pub(super) fn negotiate(
        local: SocketAddr,
        mapped: Option<SocketAddr>,
        now: Instant,
        duplex: bool,
    ) -> Result<(Self, String)> {
        #[cfg(feature = "ring-openssl")]
        let config = system_tls();
        #[cfg(not(feature = "ring-openssl"))]
        let config = portable(DtlsVersion::Auto);
        Self::offer_with(local, mapped, now, config, duplex)
    }

    fn offer_with(
        local: SocketAddr,
        mapped: Option<SocketAddr>,
        now: Instant,
        config: RtcConfig,
        duplex: bool,
    ) -> Result<(Self, String)> {
        let mut rtc = connection(local, now, config)?;
        if let Some(public) = mapped.filter(|v| *v != local && endpoint(*v)) {
            let candidate =
                Candidate::server_reflexive(public, local, "udp").map_err(|_| STREAM)?;
            rtc.add_local_candidate(candidate).ok_or(STREAM)?;
        }
        let mut change = rtc.sdp_api();
        let direction = if duplex {
            Direction::SendRecv
        } else {
            Direction::RecvOnly
        };
        let audio = change.add_media(MediaKind::Audio, direction, None, None, None);
        let mid = change.add_media(MediaKind::Video, Direction::RecvOnly, None, None, None);
        let (offer, pending) = change.apply().ok_or(STREAM)?;
        Ok((
            Self {
                rtc: Box::new(rtc),
                video: VideoReport::default(),
                mid,
                audio,
                duplex,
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
        let mut talk = false;
        for line in raw.lines() {
            if line.starts_with("m=") {
                talk = self.duplex && line.starts_with("m=audio ");
            }
            if line.starts_with("a=candidate:") {
                candidates.push(line);
                continue;
            }
            sdp.push_str(if !talk && line == "a=sendrecv" {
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

    pub(super) fn request_picture(&mut self) {
        use str0m::media::KeyframeRequestKind;
        if let Some(mut writer) = self.rtc.writer(self.mid)
            && writer.is_request_keyframe_possible(KeyframeRequestKind::Pli)
            && writer
                .request_keyframe(None, KeyframeRequestKind::Pli)
                .is_err()
        {
            observe::incident("ring_peer", "refresh", None);
        }
    }

    pub(super) fn can_talk(&self) -> bool {
        self.rtc.is_connected() && self.talk_negotiated()
    }

    pub(super) fn talk_negotiated(&self) -> bool {
        self.duplex
            && self.pending.is_none()
            && self
                .rtc
                .media(self.audio)
                .is_some_and(|m| m.direction() == Direction::SendRecv)
    }

    pub(super) fn speak(&mut self, now: Instant, millis: u64, packet: Vec<u8>) -> Result<()> {
        if !self.can_talk() {
            return Err(Fault("talk_unavailable"));
        }
        let writer = self.rtc.writer(self.audio).ok_or(STREAM)?;
        let pt = writer.payload_params().next().ok_or(STREAM)?.pt();
        writer
            .write(
                pt,
                now,
                str0m::media::MediaTime::from_millis(millis),
                packet,
            )
            .map_err(|_| STREAM)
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
                Output::Event(Event::PeerStats(stats)) => {
                    self.video.ice_rtt_ms = stats
                        .selected_candidate_pair
                        .and_then(|pair| pair.current_round_trip_time)
                        .map(observe::millis);
                }
                Output::Event(Event::MediaIngressStats(s)) if s.mid == self.mid => {
                    self.video.packets = Some(s.packets);
                    self.video.nacks = Some(s.nacks);
                    self.video.plis = Some(s.plis);
                    self.video.jitter_ms = Some(s.jitter / 90);
                    self.video.rtt_ms = s.rtt.map(observe::millis);
                }
                Output::Event(Event::MediaData(data))
                    if data.mid == self.mid || data.mid == self.audio =>
                {
                    let video = data.mid == self.mid;
                    if video {
                        let span = **data.seq_range.end() - **data.seq_range.start() + 1;
                        let elapsed = observe::millis(data.network_time.elapsed());
                        let report = &mut self.video;
                        report.rtx = data.params.resend().is_some();
                        report.max_frame_packets = report.max_frame_packets.max(span);
                        report.max_assembly_ms = report.max_assembly_ms.max(elapsed);
                        report.frames += 1;
                        report.breaks += u64::from(!data.contiguous);
                    } else {
                        let report = &mut self.video;
                        report.audio_packets += 1;
                        report.audio_breaks += u64::from(!data.contiguous);
                        report.audio_wait_ms = report
                            .audio_wait_ms
                            .max(observe::millis(data.network_time.elapsed()));
                    }
                    let rate = if video { 90_000 } else { 48_000 };
                    if data.time.denom() != rate {
                        return Err(Fault("timing"));
                    }
                    let sender = data.last_sender_info.and_then(|info| {
                        let since = info.ntp_time.duration_since(std::time::UNIX_EPOCH).ok()?;
                        let base = i128::try_from(since.as_micros()).ok()? * 48 / 1000;
                        let delta =
                            i128::from(data.time.numer()) - i128::from(info.rtp_time.numer());
                        i64::try_from(base + delta * 48_000 / i128::from(rate)).ok()
                    });
                    let packet = Packet {
                        stamp: Anchor {
                            time: data.time.numer().try_into()?,
                            arrived: data.network_time,
                            sender,
                        },
                        data: data.data,
                        contiguous: data.contiguous,
                    };
                    return Ok(if video {
                        Next::Video(packet)
                    } else {
                        Next::Audio(packet)
                    });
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
    use str0m::{change::SdpOffer, crypto::dtls::ProtocolVersion, media::MediaTime};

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
    fn dtls_diagnostics_use_only_fixed_categories() {
        for (detail, category) in [
            (
                "DTLS error: certificate error: opaque private detail",
                "dtls_certificate",
            ),
            (
                "DTLS error: security error: received fatal alert: description=40",
                "dtls_alert",
            ),
            ("unexpected provider detail", "dtls"),
        ] {
            let error = DtlsError::CryptoError(CryptoError::Other(detail.to_owned()));
            assert_eq!(dtls_category(&error), category);
        }
    }

    #[test]
    fn missing_peer_certificate_is_distinct_from_a_parse_error() {
        for (reason, category) in [
            ("no client certificate received", "dtls_client_missing"),
            ("no server certificate received", "dtls_server_missing"),
            ("failed to parse certificate", "dtls_certificate_format"),
            ("unsupported EC curve", "dtls_certificate_curve"),
        ] {
            let error = DtlsError::CryptoError(CryptoError::Other(format!(
                "DTLS error: certificate error: {reason}"
            )));
            assert_eq!(
                dtls_category(&error),
                category,
                "Certificate causes were conflated"
            );
        }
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
        deliver(None, None, DtlsVersion::Dtls12)
    }

    #[test]
    fn portable_receiver_accepts_video_from_a_dtls_thirteen_sender() -> Result<()> {
        deliver(None, None, DtlsVersion::Dtls13)
    }

    #[test]
    fn private_recorder_uses_outgoing_ice_through_address_and_port_translation() -> Result<()> {
        deliver(
            Some(SocketAddr::from(([203, 0, 113, 7], 53521))),
            None,
            DtlsVersion::Dtls12,
        )
    }

    #[test]
    fn announced_address_delivers_video_to_the_same_private_socket() -> Result<()> {
        let mapped = Some(SocketAddr::from(([8, 8, 4, 4], 53521)));
        deliver(mapped, mapped, DtlsVersion::Dtls12)
    }
    #[cfg(feature = "ring-openssl")]
    fn rsa_identity()
    -> std::result::Result<str0m::crypto::dtls::DtlsCert, openssl::error::ErrorStack> {
        use openssl::{
            asn1::{Asn1Integer, Asn1Time},
            bn::BigNum,
            hash::MessageDigest,
            pkey::PKey,
            rsa::Rsa,
            x509::{X509, X509NameBuilder},
        };
        let key = PKey::from_rsa(Rsa::generate(2048)?)?;
        let mut name = X509NameBuilder::new()?;
        name.append_entry_by_text("CN", "synthetic.invalid")?;
        let name = name.build();
        let mut cert = X509::builder()?;
        cert.set_version(2)?;
        let serial = BigNum::from_u32(1)?;
        let serial = Asn1Integer::from_bn(&serial)?;
        cert.set_serial_number(&serial)?;
        cert.set_subject_name(&name)?;
        cert.set_issuer_name(&name)?;
        cert.set_pubkey(&key)?;
        let start = Asn1Time::days_from_now(0)?;
        let end = Asn1Time::days_from_now(1)?;
        cert.set_not_before(&start)?;
        cert.set_not_after(&end)?;
        cert.sign(&key, MessageDigest::sha256())?;
        Ok(str0m::crypto::dtls::DtlsCert {
            certificate: cert.build().to_der()?,
            private_key: key.private_key_to_der()?,
        })
    }

    #[cfg(feature = "ring-openssl")]
    fn rsa_video(mismatch: bool) -> Result<()> {
        let now = Instant::now();
        let local = SocketAddr::from(([192, 168, 2, 7], 5000));
        let remote = SocketAddr::from(([1, 1, 1, 1], 51000));
        let (mut peer, offer) = Peer::offer(local, None, now)?;
        let config = system_tls().set_dtls_cert(rsa_identity().map_err(|_| STREAM)?);
        let mut sender = connection(remote, now, config)?;
        let answer = sender
            .sdp_api()
            .accept_offer(SdpOffer::from_sdp_string(&offer).map_err(|_| STREAM)?)
            .map_err(|_| STREAM)?;
        let mut reply = answer.to_sdp_string();
        if mismatch {
            let different = offer
                .lines()
                .find(|l| l.starts_with("a=fingerprint:"))
                .ok_or(STREAM)?;
            let actual = reply
                .lines()
                .find(|l| l.starts_with("a=fingerprint:"))
                .ok_or(STREAM)?;
            assert_ne!(different, actual);
            reply = reply.replace(actual, different);
        }
        peer.answer(&reply)?;
        assert_eq!(peer.remote, vec![remote]);
        exchange(peer, sender, local, None, remote, now, DtlsVersion::Dtls12)
    }

    #[cfg(feature = "ring-openssl")]
    #[test]
    fn receives_video_from_a_peer_with_an_rsa_certificate() {
        assert!(
            rsa_video(false).is_ok(),
            "RSA sender failed to deliver video"
        );
    }

    #[cfg(feature = "ring-openssl")]
    #[test]
    fn a_mismatched_peer_fingerprint_never_supplies_video() {
        assert!(matches!(rsa_video(true), Err(STREAM)));
        assert!(crate::observe::saw_incident("ring_peer", "description"));
    }

    fn negotiate(
        peer: &mut Peer,
        offer: &str,
        remote: SocketAddr,
        now: Instant,
        version: DtlsVersion,
        trickle: bool,
    ) -> Result<Rtc> {
        let mut sender = connection(remote, now, portable(version))?;
        let answer = sender
            .sdp_api()
            .accept_offer(SdpOffer::from_sdp_string(offer).map_err(|_| STREAM)?)
            .map_err(|_| STREAM)?;
        let reply = answer.to_sdp_string();
        if trickle {
            super::super::signal::trickle(peer, &reply)?;
        } else {
            peer.answer(&reply)?;
        }
        assert_eq!(peer.remote, vec![remote]);
        Ok(sender)
    }

    fn transmit(sender: &mut Rtc, now: Instant, from: SocketAddr, tx: &Transmit) -> Result<()> {
        sender
            .handle_input(Input::Receive(
                now,
                Receive {
                    proto: Protocol::Udp,
                    source: from,
                    destination: tx.destination,
                    contents: (&*tx.contents).try_into().map_err(|_| STREAM)?,
                },
            ))
            .map_err(|_| STREAM)
    }

    #[test]
    fn a_large_picture_recovers_a_missing_packet_and_reports_the_feedback() -> Result<()> {
        let local = SocketAddr::from(([192, 168, 2, 7], 5000));
        let remote = SocketAddr::from(([1, 1, 1, 1], 51000));
        let mut now = Instant::now();
        let (mut peer, offer) = Peer::offer(local, None, now)?;
        let mut sender = negotiate(&mut peer, &offer, remote, now, DtlsVersion::Dtls12, false)?;
        let mut picture = FIRST.to_vec();
        picture.resize(360_000, 0x56);
        let mut sent = 0;
        let mut packets = 0;
        let mut frames = 0;
        for step in 0..2000 {
            loop {
                match peer.poll()? {
                    Next::Wait(_) => break,
                    Next::Send(t) => transmit(&mut sender, now, local, &t)?,
                    Next::Video(p) => {
                        assert!(p.contiguous);
                        assert_eq!(p.stamp.time, frames * 4500);
                        if frames == 1 {
                            assert!(p.data.as_ref() == picture);
                        }
                        frames += 1;
                    }
                    Next::Audio(_) => return Err(STREAM),
                }
            }
            loop {
                match sender.poll_output().map_err(|_| STREAM)? {
                    Output::Timeout(_) => break,
                    Output::Transmit(t) => {
                        if sent == 2
                            && t.contents[0] >> 6 == 2
                            && !(192..=223).contains(&t.contents[1])
                        {
                            packets += 1;
                            if packets == 260 {
                                continue;
                            }
                        }
                        peer.packet(now, remote, &t.contents)?;
                    }
                    Output::Event(_) => {}
                }
            }
            if sender.is_connected() && sent < 3 && step % 50 == 0 {
                let writer = sender.writer(peer.mid).ok_or(STREAM)?;
                let pt = writer.payload_params().next().ok_or(STREAM)?.pt();
                let data = if sent == 1 {
                    picture.clone()
                } else {
                    FIRST.to_vec()
                };
                writer
                    .write(pt, now, MediaTime::from_90khz(4500 * sent), data)
                    .map_err(|_| STREAM)?;
                sent += 1;
            }
            now += Duration::from_millis(1);
            peer.tick(now)?;
            sender
                .handle_input(Input::Timeout(now))
                .map_err(|_| STREAM)?;
        }
        assert!(packets > 260);
        assert_eq!(frames, 3);
        assert!(peer.video.max_frame_packets > 260);
        assert!(peer.video.rtx && peer.video.nacks.is_some_and(|n| n > 0));
        assert!(peer.video.ice_rtt_ms.is_some());
        assert_eq!(peer.video.breaks, 0);
        Ok(())
    }

    #[test]
    fn one_missing_opus_packet_does_not_delay_the_rest_beyond_the_video_buffer() -> Result<()> {
        audio_gap(None, &[0, 2, 3])
    }

    #[test]
    fn a_delayed_opus_packet_is_played_in_order() -> Result<()> {
        audio_gap(Some((3, 8)), &[0, 1, 2, 3])
    }

    #[test]
    fn a_late_opus_packet_is_recovered_before_the_recording_deadline() -> Result<()> {
        audio_gap(Some((4, 11)), &[0, 1, 2, 3])
    }

    fn audio_gap(reorder: Option<(u8, u64)>, expected: &[u8]) -> Result<()> {
        let local = SocketAddr::from(([192, 168, 2, 7], 5000));
        let remote = SocketAddr::from(([1, 1, 1, 1], 51000));
        let mut now = Instant::now();
        let (mut peer, offer) = Peer::offer(local, None, now)?;
        let mut sender = negotiate(&mut peer, &offer, remote, now, DtlsVersion::Dtls12, false)?;
        let mut sent = 0_u8;
        let mut received = Vec::new();
        let mut held = None;
        for step in 0..2000 {
            loop {
                match peer.poll()? {
                    Next::Wait(_) => break,
                    Next::Send(t) => transmit(&mut sender, now, local, &t)?,
                    Next::Audio(p) => {
                        assert!(now.duration_since(p.stamp.arrived) < Duration::from_millis(220));
                        received.push(p.data[1]);
                        if received.len() == expected.len() {
                            assert_eq!(received, expected);
                            assert_eq!(held.is_none(), reorder.is_some());
                            return Ok(());
                        }
                    }
                    Next::Video(_) => return Err(STREAM),
                }
            }
            loop {
                match sender.poll_output().map_err(|_| STREAM)? {
                    Output::Timeout(_) => break,
                    Output::Transmit(t)
                        if sent == 2
                            && held.is_none()
                            && t.contents[0] >> 6 == 2
                            && !(192..=223).contains(&t.contents[1]) =>
                    {
                        held = Some(t.contents);
                    }
                    Output::Transmit(t) => peer.packet(now, remote, &t.contents)?,
                    Output::Event(_) => {}
                }
            }
            if reorder == Some((sent, step % 12)) {
                let late = held.take().ok_or(STREAM)?;
                peer.packet(now, remote, &late)?;
            }
            if step % 12 == 0 && sender.is_connected() {
                assert!(sent < 6, "audio still blocked after 240 ms: {received:?}");
                let writer = sender.writer(peer.audio).ok_or(STREAM)?;
                let pt = writer.payload_params().next().ok_or(STREAM)?.pt();
                writer
                    .write(
                        pt,
                        now,
                        MediaTime::from_millis(u64::from(sent) * 60),
                        vec![0x18, sent],
                    )
                    .map_err(|_| STREAM)?;
                sent += 1;
            }
            now += Duration::from_millis(5);
            peer.tick(now)?;
            sender
                .handle_input(Input::Timeout(now))
                .map_err(|_| STREAM)?;
        }
        Err(Fault("timeout"))
    }

    #[test]
    fn only_a_duplex_audio_offer_can_deliver_return_audio() -> Result<()> {
        let local = SocketAddr::from(([192, 168, 2, 7], 5000));
        let remote = SocketAddr::from(([1, 1, 1, 1], 51000));
        let mut now = Instant::now();
        let (mut peer, offer) = Peer::negotiate(local, None, now, true)?;
        assert_eq!(offer.matches("a=sendrecv").count(), 1);
        assert_eq!(offer.matches("a=recvonly").count(), 1);
        assert!(!peer.talk_negotiated());
        let mut sender = negotiate(&mut peer, &offer, remote, now, DtlsVersion::Dtls12, false)?;
        assert!(peer.talk_negotiated());
        let mut sent = 0;
        for step in 0..2000 {
            loop {
                match peer.poll()? {
                    Next::Wait(_) => break,
                    Next::Send(t) => transmit(&mut sender, now, local, &t)?,
                    _ => return Err(STREAM),
                }
            }
            loop {
                match sender.poll_output().map_err(|_| STREAM)? {
                    Output::Timeout(_) => break,
                    Output::Transmit(t) => peer.packet(now, remote, &t.contents)?,
                    Output::Event(Event::MediaData(p)) => {
                        assert!(sent > 0);
                        assert_eq!(p.mid, peer.audio);
                        assert_eq!(p.time.denom(), 48_000);
                        assert_eq!(p.data.as_ref(), &[0xf8, 0xff, 0xfe]);
                        return Ok(());
                    }
                    Output::Event(_) => {}
                }
            }
            if step % 4 == 0 && sender.is_connected() && peer.can_talk() {
                peer.speak(now, 20 * sent, vec![0xf8, 0xff, 0xfe])?;
                sent += 1;
            }
            now += Duration::from_millis(5);
            peer.tick(now)?;
            sender
                .handle_input(Input::Timeout(now))
                .map_err(|_| STREAM)?;
        }
        Err(Fault("timeout"))
    }

    fn deliver(
        mapping: Option<SocketAddr>,
        announced: Option<SocketAddr>,
        version: DtlsVersion,
    ) -> Result<()> {
        let local = SocketAddr::from(([192, 168, 2, 7], 5000));
        let remote = SocketAddr::from(([1, 1, 1, 1], 51000));
        let now = Instant::now();
        let (mut peer, offer) =
            if cfg!(feature = "ring-openssl") && matches!(version, DtlsVersion::Dtls13) {
                Peer::offer_with(local, announced, now, portable(DtlsVersion::Auto), false)?
            } else {
                Peer::offer(local, announced, now)?
            };
        let sender = negotiate(&mut peer, &offer, remote, now, version, mapping.is_some())?;
        exchange(peer, sender, local, mapping, remote, now, version)
    }

    fn send_sample(sender: &mut Rtc, peer: &Peer, now: Instant, count: u64) -> Result<()> {
        let writer = sender.writer(peer.audio).ok_or(STREAM)?;
        let pt = writer.payload_params().next().ok_or(STREAM)?.pt();
        writer
            .write(
                pt,
                now,
                MediaTime::from_millis(100 * count),
                vec![0xf8, 0xff, 0xfe],
            )
            .map_err(|_| STREAM)?;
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
        Ok(())
    }

    fn check_tracks(movie: &crate::media::Movie) -> Result<()> {
        assert_eq!(movie.lengths, [9000, 9000]);
        assert_eq!(movie.format.width, 16);
        assert_eq!(movie.codecs(), "avc1.42c00a,opus");
        let saved = crate::media::recorded(&movie.mp4()?.into())?;
        assert!(saved.sound == movie.sound);
        let audio = saved.sound.ok_or(STREAM)?;
        assert_eq!(audio.packets[0].as_ref(), &[0xf8, 0xff, 0xfe]);
        assert_eq!(audio.ticks(), 9600);
        assert!(movie.stream()?.windows(4).any(|v| v == b"soun"));
        assert!(!movie.indexed(0..2)?.windows(4).any(|v| v == b"soun"));
        Ok(())
    }

    fn exchange(
        mut peer: Peer,
        mut sender: Rtc,
        local: SocketAddr,
        mapping: Option<SocketAddr>,
        remote: SocketAddr,
        mut now: Instant,
        version: DtlsVersion,
    ) -> Result<()> {
        let on_wire = mapping.unwrap_or(local);
        assert!(!peer.can_talk());
        assert!(!peer.talk_negotiated());
        let mut outbound = false;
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
                        transmit(&mut sender, now, on_wire, &t)?;
                    }
                    Next::Video(frame) => {
                        video.group.audio.video(frame.stamp);
                        let step = video.accept(
                            &frame.data,
                            frame.stamp.time,
                            frame.contiguous,
                            true,
                            &tx,
                        )?;
                        received += 1;
                        if step == Step::Preview {
                            let clip = rx.try_recv().map_err(|_| STREAM)?;
                            clip.waiting.end(None, 0);
                            check_tracks(&clip.movie)?;
                            assert!(outbound);
                            assert_eq!(received, 3);
                            let expected = match version {
                                DtlsVersion::Dtls12 => ProtocolVersion::DTLS1_2,
                                DtlsVersion::Dtls13 => ProtocolVersion::DTLS1_3,
                                _ => return Err(STREAM),
                            };
                            assert_eq!(
                                peer.rtc.direct_api().dtls_protocol_version(),
                                Some(expected)
                            );
                            return Ok(());
                        }
                    }
                    Next::Audio(packet) => {
                        video.group.audio.packet(packet.stamp, &packet.data)?;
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
                send_sample(&mut sender, &peer, now, count)?;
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
