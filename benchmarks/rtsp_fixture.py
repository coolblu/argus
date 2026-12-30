"""Single-session loopback RTSP peer. No accounts or external hosts."""

from concurrent.futures import ThreadPoolExecutor
import re
import socket
import struct
import subprocess as sp


def generate(path, *, size="160x96", fps=10, duration=4.2, crf=23):
    from media import FF
    # Short slices fit one RTP datagram. The default includes two extra
    # pictures so the UDP client can flush at the 40-picture boundary.
    sp.run(FF + [
        "-f", "lavfi", "-i", f"testsrc2=size={size}:rate={fps}:duration={duration}",
        "-threads", "1", "-c:v", "libx264", "-bf", "0", "-g", str(round(2 * fps)),
        "-sc_threshold", "0", "-force_key_frames", "0,1,3", "-crf", str(crf),
        "-x264-params", "repeat-headers=1:aud=1:slice-max-size=1050", path,
    ], check=True, timeout=15)
    frames = []
    for nal in re.split(b"\x00\x00\x00?\x01", path.read_bytes())[1:]:
        if nal[0] & 31 == 9:
            frames.append([])
        if len(nal) > 1400:
            raise ValueError("expected single-NAL RTP payloads")
        frames[-1].append(nal)
    return frames


def pull(frames, sink, *, transport="tcp", start_ms=0, expired=False, shift=0, loss=None, fps=10,
         offer_audio=False):
    from media import FF
    host = "127.0.0.1"
    with (socket.socket() as endpoint, socket.socket(type=socket.SOCK_DGRAM) as udp,
          ThreadPoolExecutor(max_workers=1) as pool):
        endpoint.settimeout(8)
        endpoint.bind((host, 0))
        endpoint.listen(1)
        url = f"rtsp://{host}:{endpoint.getsockname()[1]}/fixture"
        udp.bind((host, 0))
        client = pool.submit(sp.run, FF + [
            "-copyts", "-rtsp_transport", transport, "-timeout", "3000000",
            # Output mapping runs after SETUP and stream probing.
            "-allowed_media_types", "video",
            "-buffer_size", "1048576", "-analyzeduration", "500000", "-i", url,
            "-map", "0:v:0", "-c:v", "copy",
            *(["-t", "4"] if transport == "udp" else []),
            "-output_ts_offset", f"{start_ms}ms", "-mpegts_copyts", "1",
            # Emit bounded PES lengths where they fit. The downstream
            # demuxer can release a complete picture one frame earlier.
            "-omit_video_pes_length", "0", "-f", "mpegts", "pipe:1",
        ], stdout=sink, stderr=sp.PIPE, timeout=15)
        serve(endpoint, url, frames, transport=transport, udp=udp, client=client,
              expired=expired, shift=shift, loss=loss, fps=fps, offer_audio=offer_audio)
        return client.result()


def serve(endpoint, url, frames, *, transport="tcp", udp=None, client=None, expired=False,
          shift=0, loss=None, fps=10, offer_audio=True, epoch=None, codec="H264", wait_teardown=False, ticks=None):
    host = "127.0.0.1"
    # Cross both the RTP sequence and media clock wrap in a few pictures.
    seq, clock = 65525, 0xffff0000
    peer, _ = endpoint.accept()
    with peer, peer.makefile("rb") as request:
        peer.settimeout(6)
        methods = ["DESCRIBE", "SETUP", "PLAY"]
        if client:
            methods.insert(0, "OPTIONS")
        for method in methods:
            line = request.readline()
            if line.startswith(b"SETUP ") and not line.startswith(f"SETUP {url}/trackID=0 ".encode()):
                raise ValueError("video-only client requested another track")
            if not line.startswith((method + " ").encode()):
                raise ValueError("unexpected RTSP request")
            headers = {}
            while row := request.readline().strip():
                key, value = row.decode().split(":", 1)
                headers[key.lower()] = value.strip()
            denied = expired and method == "DESCRIBE"
            code = "401 Unauthorized" if denied else "200 OK"
            reply = f"RTSP/1.0 {code}\r\nCSeq: {headers['cseq']}\r\n"
            body = ""
            if denied:
                peer.sendall((reply + "\r\n").encode())
                return
            if method == "OPTIONS":
                reply += "Public: OPTIONS,DESCRIBE,SETUP,PLAY,TEARDOWN\r\n"
            elif method == "DESCRIBE":
                body = ("v=0\r\no=- 1 1 IN IP4 127.0.0.1\r\ns=Argus\r\n"
                        "c=IN IP4 127.0.0.1\r\nt=0 0\r\n")
                if offer_audio:
                    body += ("m=audio 0 RTP/AVP 97\r\na=rtpmap:97 opus/48000/2\r\n"
                             "a=control:trackID=1\r\n")
                body += f"m=video 0 RTP/AVP 96\r\na=rtpmap:96 {codec}/90000\r\n"
                if codec == "H264":
                    body += "a=fmtp:96 packetization-mode=1\r\n"
                body += "a=control:trackID=0\r\n"
                reply += (f"Content-Base: {url}/\r\nContent-Type: application/sdp\r\n"
                          f"Content-Length: {len(body)}\r\n")
            elif method == "SETUP":
                spec = headers["transport"]
                if transport == "udp":
                    port = int(re.search(r"client_port=(\d+)", spec)[1])
                    outbound = udp.getsockname()[1]
                    spec += f";server_port={outbound}-{outbound+1}"
                elif "interleaved=0-1" not in spec:
                    raise ValueError("expected interleaved RTSP")
                reply += f"Transport: {spec}\r\nSession: 197612\r\n"
            else:
                reply += ("Session: 197612\r\nRange: npt=0-\r\n"
                          f"RTP-Info: url={url}/trackID=0;seq={seq};rtptime={clock}\r\n")
            peer.sendall((reply + "\r\n" + body).encode())
        for i, nals in enumerate(frames):
            elapsed = i * 90000 // fps if ticks is None else ticks[i]
            timestamp = (clock + elapsed + (shift if i >= 5 else 0)) & 0xffffffff
            if epoch is not None and i == 5:
                # Sender report arrives halfway through the first GOP.
                report = struct.pack("!BBHIIIIII", 128, 200, 6, 49374,
                                     2208988800 + epoch // 1000, 1 << 31, timestamp, 25, 10040)
                peer.sendall(struct.pack("!BBH", 36, 1, len(report)) + report)
            for n, nal in enumerate(nals):
                marker = 128 if n == len(nals) - 1 else 0
                packet = struct.pack("!BBHII", 128, 96 | marker, seq, timestamp, 49374) + nal
                seq = (seq + 1) & 0xffff
                if i == loss:
                    continue
                if transport == "tcp":
                    peer.sendall(struct.pack("!BBH", 36, 0, len(packet)) + packet)
                else:
                    udp.sendto(packet, (host, port))
        if transport == "udp":
            return client.result()
        if wait_teardown:
            if not request.readline().startswith(b"TEARDOWN "):
                raise ValueError("client abandoned an active RTSP session")
            return
        if len(frames) == 40:
            peer.sendall(struct.pack("!BBHBBHI", 36, 1, 8, 129, 203, 1, 49374))
        peer.shutdown(socket.SHUT_WR)
