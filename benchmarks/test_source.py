"""Check the source socket through archive playback against the original pictures."""

import struct
import subprocess as sp
import unittest

from media import FF, pictures
from rtsp_fixture import generate
from test_ingest import IngestFixture, UNIX


def annex_b(frames):
    return [b"".join(b"\0\0\0\1" + n for n in frame) for frame in frames]


def records(frames, start, step=9000):
    wire = bytearray(struct.pack("<I", step))
    for i, frame in enumerate(frames):
        if frame is None:
            continue
        wire.extend(struct.pack("<QI", start + step*i, len(frame)))
        wire.extend(frame)
    return wire


def rtp(frames, *, drop_middle=None, drop_picture=None, repeat=False):
    seq, clock, ssrc = 65532, 0xffff0000, 49374
    wire = bytearray(struct.pack("<IIIBHQ", 9000, ssrc, clock, 96, seq, 12345))
    for i, frame in enumerate(frames):
        # No AUD. By default only the first picture carries parameter sets.
        units = [n for n in frame if n[0] & 31 != 9]
        if i == 0:
            headers = b"".join(struct.pack("!H", len(n)) + n for n in units[:2])
            units[:2] = [b"\x78" + headers]  # STAP-A
        elif not repeat:
            units = [n for n in units if n[0] & 31 not in (7, 8)]
        # Split the final slice into three FU-A packets, even across sequence wrap.
        last = units.pop()
        size = len(last) // 3
        for bits, chunk in ((128, last[1:size]), (0, last[size:2*size]), (64, last[2*size:])):
            units.append(bytes([(last[0] & 224) | 28, bits | (last[0] & 31)]) + chunk)
        for j, payload in enumerate(units):
            marker = 128 if j == len(units)-1 else 0
            packet = struct.pack("!BBHII", 128, 96 | marker, seq, (clock+i*9000) & 0xffffffff, ssrc)
            seq = (seq + 1) & 0xffff
            if i == drop_picture or (i == drop_middle and j == len(units)-2):
                continue
            wire.extend(struct.pack("!H", len(packet) + len(payload)) + packet + payload)
    return wire


class Source(IngestFixture):
    def changed_encoder(self):
        path = self.runtime / "changed.h264"
        changed = generate(path, crf=18)
        self.reference = self.reference[:10] + pictures(path, {})[10:]
        frames = self.frames[:10] + changed[10:40]
        # A quality change can alter PPS alone. The third group depends on
        # the new configuration even when decoded in isolation from disk.
        self.assertEqual(frames[0][1], frames[10][1])
        self.assertNotEqual(frames[0][2], frames[10][2])
        frames[30] = [n for n in frames[30] if n[0] & 31 not in (7, 8)]
        return frames

    def test_h264_quality_change_updates_later_standalone_playback(self):
        self.start(settings="source_format=h264\n")
        self.connection.sendall(records(annex_b(self.changed_encoder()), 0))
        self.assert_archive(4000, [(0, 1000, 0), (1000, 3000, 10), (3000, 4000, 30)], [])

    def test_rtp_new_parameters_survive_the_loss_of_their_idr(self):
        self.start(settings="source_format=rtp_h264\n")
        frames = self.changed_encoder()
        frames[10] = [n for n in frames[10] if n[0] & 31 != 7]  # only PPS changed
        self.connection.sendall(rtp(frames, repeat=True, drop_middle=10))
        self.assert_archive(372345, [(12345, 102345, 0), (282345, 372345, 30)],
                            ["unknown 0..12345 ticks90k", "unknown 102345..282345 ticks90k"],
                            exact=True)

    def test_lost_first_slice_preserves_complete_rtp_configuration(self):
        self.start(settings="source_format=rtp_h264\n")
        self.connection.sendall(rtp(self.frames[:40], drop_middle=0))
        self.assert_archive(372345, [(102345, 282345, 10), (282345, 372345, 30)],
                            ["unknown 0..102345 ticks90k"], exact=True)

    def test_rtp_loss_before_fresh_headers_does_not_erase_a_whole_group(self):
        self.start(settings="source_format=rtp_h264\n")
        self.connection.sendall(rtp(self.frames[:40], drop_picture=9, repeat=True))
        self.assert_archive(372345, [(12345, 93345, 0), (102345, 282345, 10),
                                     (282345, 372345, 30)],
                            ["unknown 0..12345 ticks90k", "unknown 93345..102345 ticks90k"],
                            exact=True)

    def test_rtp_wrap_and_shutdown_keep_the_last_marked_picture(self):
        self.start(settings="source_format=rtp_h264\n")
        self.connection.sendall(rtp(self.frames[:40]))
        self.health(2)
        self.stop()
        self.assert_playback(372345, [(12345, 102345, 0), (102345, 282345, 10),
                                      (282345, 372345, 30)],
                             ["unknown 0..12345 ticks90k"], exact=True)

    def test_rtp_lost_middle_fragment_recovers_at_the_next_idr_while_live(self):
        self.start(settings="source_format=rtp_h264\n")
        self.connection.sendall(rtp(self.frames[:40], drop_middle=6))
        self.health(2)
        self.assert_archive(372345, [(12345, 66345, 0), (102345, 282345, 10),
                                     (282345, 372345, 30)],
                            ["unknown 0..12345 ticks90k", "unknown 66345..102345 ticks90k"],
                            exact=True)

    def test_h264_reanchor_and_shutdown_during_a_picture(self):
        frames = annex_b(self.frames[:40])
        epoch = 1_750_000_000_000
        base = epoch * 90 + 1
        self.start(settings=UNIX + "source_format=h264\n")
        self.connection.sendall(b"ARGUS01\n" + struct.pack("<Q", epoch) + records(frames[:10], 1))
        self.reconnect()
        start = base + 99000
        self.connection.sendall(b"ARGUS01\n" + struct.pack("<Q", epoch + 1100) + records(frames, 1)[:-100])
        self.health(3)
        # A shutdown during a source error must report it after draining.
        self.expected_exit = 1
        self.stop()
        self.assertIn(b"muxer exited", self.errors)
        self.assert_playback(
            start+360000, [(base, base+90000, 0), (start, start+90000, 0),
                           (start+90000, start+270000, 10), (start+270000, start+351000, 30)],
            [f"unknown 0..{base} ticks90k", f"unknown {base+90000}..{start} ticks90k",
             f"unknown {start+351000}..{start+360000} ticks90k"], exact=True,
        )

    def test_h264_mid_gop_join_and_missing_picture_wait_for_independent_video(self):
        path = self.runtime / "fifteen.h264"
        frames = annex_b(generate(path, fps=15, duration=4))
        self.reference = pictures(path, {})
        frames[22] = None
        self.start(settings="source_format=h264\n")
        self.connection.sendall(records(frames[6:], 36000, step=6000))
        self.assert_archive(
            360000, [(90000, 132000, 15), (270000, 360000, 45)],
            ["unknown 0..90000 ticks90k", "unknown 132000..270000 ticks90k"],
            ticks=6000, exact=True,
        )

    def test_h264_missing_startup_headers_can_join_later_and_reuse_them_after_loss(self):
        frames = self.frames[:40]
        for i in (0, 30):
            frames[i] = [n for n in frames[i] if n[0] & 31 not in (7, 8)]
        units = annex_b(frames)
        units[22] = None
        self.start(settings="source_format=h264\n")
        self.connection.sendall(records(units, 0))
        self.assert_archive(4000, [(1000, 2200, 10), (3000, 4000, 30)],
                            ["unknown 0..1000 ms", "unknown 2200..3000 ms"])

    def hevc(self, source, params, *options):
        path = self.runtime / "source.hevc"
        sp.run(FF + ["-filter_threads", "1", "-f", "lavfi", "-i", source,
                     "-c:v", "libx265", "-preset", "ultrafast", "-threads", "1",
                     "-bf", "0", *options, "-x265-params",
                     f"pools=none:frame-threads=1:log-level=error:{params}", path],
               check=True, timeout=15)
        self.reference = pictures(path, {})
        sizes = sp.check_output(["ffprobe", "-v", "error", "-show_entries", "packet=size",
                                 "-of", "csv=p=0", path], timeout=10)
        with path.open("rb") as stream:
            return [stream.read(int(size)) for size in sizes.splitlines()]

    def test_hevc_join_after_the_only_idr_starts_at_clean_random_access(self):
        frames = self.hevc("testsrc2=size=320x192:rate=15:duration=4", "aud=1", "-g", "30")
        self.assertIn(b"\0\0\1\x2a", frames[30])  # CRA_NUT
        self.start(settings="source_format=hevc\n")
        self.connection.sendall(records(frames[14:], 84000, step=6000))
        self.assert_archive(4000, [(2000, 4000, 30)], ["unknown 0..2000 ms"], ticks=6000)

    def test_hevc_eof_distinguishes_large_complete_and_cut_pictures(self):
        frames = self.hevc(
            "testsrc2=size=320x192:rate=10:duration=0.5,noise=alls=80:allf=t+u:all_seed=42",
            "open-gop=0", "-g", "10", "-qp", "2", "-sc_threshold", "0",
        )
        self.assertGreater(len(frames[-1]), 65535)
        self.start(settings="source_format=hevc\n")
        self.connection.sendall(records(frames, 0))
        self.reconnect()
        # Losing the final TS packet of this same picture previously passed
        # even strict decoding, with a different pixel checksum.
        self.connection.sendall(records(frames, 45000)[:-174])
        self.assert_archive(1000, [(0, 500, 0), (500, 900, 0)], ["unknown 900..1000 ms"])


if __name__ == "__main__":
    unittest.main()
