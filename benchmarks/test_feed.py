"""Camera-local selection delivery, completion and catch-up on actual recordings."""

from contextlib import closing
import json
from pathlib import Path
import select
import socket
import sqlite3
import struct
import subprocess as sp
import unittest
import zlib

from media import FF, fixture, pictures
from test_ingest import IngestFixture, RECORDER


class Feed(IngestFixture):
    def setUp(self):
        super().setUp()
        self.state = self.runtime.parent / "state"
        self.state.mkdir(mode=0o700)
        self.index = self.camera / "archive/index.sqlite"
        self.input = self.runtime / "source.ts"
        fixture(self.input, "sd", 12)
        self.reference = pictures(self.input, {})

    def feed(self, live=True, *, state=None):
        cmd = [RECORDER, "feed", self.camera, state or self.state]
        if live:
            cmd += ["--live", self.runtime]
        child = sp.Popen(cmd, stdin=sp.PIPE, stdout=sp.PIPE, stderr=sp.PIPE)

        def close():
            if child.poll() is None:
                child.kill()
            child.communicate(timeout=5)

        self.addCleanup(close)
        return child

    def send(self, child, command):
        child.stdin.write(command + b"\n")
        child.stdin.flush()
        self.assertTrue(select.select([child.stdout], [], [], 10)[0], command)
        return child.stdout.readline()

    def batch(self, child, expected, source, *, ack=True, start90=None):
        line = self.send(child, b"next")
        fields = line.split()
        self.assertEqual(fields[:2], [b"samples", source], line)
        epoch = bytes.fromhex(fields[2].decode())
        seq, ident, pos, crc, start, end, count, width, height = map(int, fields[3:])
        origin = (expected-1)*180000 if start90 is None else start90
        self.assertEqual((seq, start, end), (expected, origin, origin+180000))
        with closing(sqlite3.connect(self.index)) as db:
            row = db.execute("SELECT id,pos,crc,start90,end90,(SELECT epoch FROM archive_info) "
                             "FROM fragments WHERE commit_id=?", (seq,)).fetchone()
            self.assertEqual((ident, pos, crc, start, end, epoch), row)
        self.assertEqual((width, height), (640, 360))
        self.assertIn(count, (1, 2))
        times = []
        for _ in range(count):
            pts, = struct.unpack("<Q", child.stdout.read(8))
            self.assertLess(times[-1] if times else start-1, pts)
            self.assertLess(pts, end)
            self.assertEqual(pts % 9000, 0)
            times.append(pts)
            image = child.stdout.read(width*height*3//2)
            size, checksum = self.reference[pts//9000][2:]
            self.assertEqual((len(image), zlib.adler32(image, 0)), (int(size), int(checksum, 16)))
        command = ("ack " + " ".join(map(str, [epoch.hex(), seq, *times]))).encode()
        if ack:
            self.assertEqual(self.send(child, command), b"saved\n")
            with closing(sqlite3.connect(self.state / "receipts.sqlite")) as ledger:
                receipt = ledger.execute(
                    "SELECT first90,second90,source FROM completed WHERE commit_id=?", (seq,)
                ).fetchone()
                self.assertEqual(receipt, (times[0], times[1] if count == 2 else None, source.decode()))
        return command

    def test_live_stall_and_crash_recover_middle_and_tail_without_replaying_completed_work(self):
        self.start()
        client = self.feed()
        self.assertEqual(self.send(client, b"next"), b"idle\n")
        self.connection.sendall(self.input.read_bytes())
        # Keep the subscriber unread until all six fragments are committed.
        # Only the first three fit. No future notice can announce the tail.
        self.assert_archive(12000, [(i*2000, (i+1)*2000, i*20) for i in range(6)], [])
        self.batch(client, 1, b"live")
        unconfirmed = self.batch(client, 2, b"live", ack=False)
        client.kill()
        client.wait(timeout=5)
        restart = self.feed(live=False)
        self.assertEqual(self.batch(restart, 2, b"replay"), unconfirmed)
        for seq in range(3, 7):
            self.batch(restart, seq, b"replay")
        self.assertEqual(self.send(restart, b"next"), b"idle\n")
        self.assertEqual(restart.communicate(timeout=5)[0], b"")
        self.assertEqual(restart.returncode, 0)
        again = self.feed(live=False)
        self.assertEqual(self.send(again, b"next"), b"idle\n")
        self.assertNotIn(b"decoder pid", again.communicate(timeout=5)[1])

    def test_replacement_waiting_before_first_commit_gets_the_live_selection(self):
        self.start(stdout=sp.PIPE)
        initial = self.feed()
        self.assertEqual(self.send(initial, b"next"), b"idle\n")
        initial.communicate(timeout=5)
        self.assertEqual(initial.returncode, 0)
        current = self.feed()
        self.assertEqual(self.send(current, b"next"), b"idle\n")
        self.connection.sendall(self.input.read_bytes())
        # A source reconnect can precede the first durable commit. Wait
        # for the actual commit notice before asking for the live pictures.
        self.assertTrue(select.select([self.worker.stdout], [], [], 10)[0])
        self.assertTrue(self.worker.stdout.readline().endswith(b" 0 2000\n"))
        self.batch(current, 1, b"live")

    def test_incompatible_live_socket_cannot_block_archive_replay(self):
        self.start()
        self.connection.sendall(self.input.read_bytes())
        self.reconnect()
        self.stop()
        with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as foreign:
            foreign.bind(str(self.runtime / "analysis.sock"))
            foreign.listen()
            client = self.feed()
            for seq in range(1, 7):
                self.batch(client, seq, b"replay")
            self.assertEqual(self.send(client, b"next"), b"idle\n")
            self.assertEqual(select.select([foreign], [], [], 0)[0], [])

    def test_new_live_work_gets_one_turn_before_an_older_hole(self):
        packets = json.loads(sp.check_output([
            "ffprobe", "-v", "error", "-show_entries", "packet=pos", "-of", "json", self.input,
        ], timeout=10))["packets"]
        self.start()
        client = self.feed()
        self.assertEqual(self.send(client, b"next"), b"idle\n")
        with self.input.open("rb") as video:
            self.connection.sendall(video.read(int(packets[85]["pos"])))
            self.assertEqual(self.health(4)["offer_missed"], "1")
            for seq in (1, 2, 3):
                self.batch(client, seq, b"live")
            self.connection.sendall(video.read())
        self.reconnect()
        self.stop()
        command = self.batch(client, 5, b"live", ack=False)
        # The model might block indefinitely here. Check that even an
        # outstanding delivery holds no recorder read transaction.
        with closing(sqlite3.connect(self.index)) as db:
            self.assertEqual(db.execute("PRAGMA wal_checkpoint(TRUNCATE)").fetchone(), (0, 0, 0))
        self.assertEqual(self.send(client, command), b"saved\n")
        with closing(sqlite3.connect(self.state / "receipts.sqlite")) as db:
            self.assertEqual(db.execute("SELECT through FROM progress").fetchone(), (3,))
        self.batch(client, 4, b"replay")
        self.batch(client, 6, b"live")
        self.assertEqual(self.send(client, b"next"), b"idle\n")

    def test_late_different_footage_at_the_same_time_keeps_its_own_identity(self):
        other = self.runtime / "late.ts"
        sp.run(FF + ["-f", "lavfi", "-i", "color=red:size=640x360:rate=10:duration=2",
                     "-threads", "1", "-c:v", "libx264", "-g", "20", "-bf", "0",
                     "-mpegts_copyts", "1", other], check=True, timeout=10)
        self.start()
        self.connection.sendall(self.input.read_bytes())
        self.reconnect()
        self.connection.sendall(other.read_bytes())
        self.reconnect()
        self.stop()
        conflict = sp.run([RECORDER, "review", self.camera, "0", "2000"],
                          capture_output=True, timeout=10)
        self.assertNotEqual(conflict.returncode, 0)
        self.assertEqual(conflict.stdout, b"")
        self.assertIn(b"ambiguous", conflict.stderr)
        client = self.feed(live=False)
        for seq in range(1, 7):
            self.batch(client, seq, b"replay")
        self.reference = pictures(other, {})
        self.batch(client, 7, b"replay", start90=0)
        self.assertEqual(self.send(client, b"next"), b"idle\n")

    def test_analysis_state_cannot_take_the_camera_writer_lock(self):
        self.start()
        self.stop()
        stage = self.camera / ".capture-watch"
        self.assertTrue(stage.is_dir())
        other = self.camera.parent / "beta" / ".capture-watch"
        other.mkdir(parents=True)
        for state in (stage, self.camera, self.camera / "archive", other):
            state.chmod(0o700)
            child = self.feed(live=False, state=state)
            output, error = child.communicate(b"next\n", timeout=5)
            self.assertEqual(output, b"")
            self.assertNotEqual(child.wait(timeout=5), 0)
            self.assertIn(b"outside the recording directory", error)
            self.assertFalse((state / "receipts.sqlite").exists())
        sp.run([RECORDER, "recover", self.camera], check=True, timeout=5)

    def test_mismatched_ack_and_wrong_camera_state_cannot_retire_a_batch(self):
        self.start()
        self.connection.sendall(self.input.read_bytes())
        self.reconnect()
        self.stop()
        first = self.feed(live=False)
        command = self.batch(first, 1, b"replay", ack=False)
        self.assertEqual(len(command.split()), 5, "fixture needs a two-picture selection")
        epoch = command.split()[1]
        other_epoch = f"{int(epoch, 16) ^ 1:032x}".encode()
        for bad in [b"ack 1", command.rsplit(b" ", 1)[0], command.replace(b" 1 ", b" 2 ", 1),
                    command.replace(epoch, other_epoch),
                    command + b" 123", command.rsplit(b" ", 1)[0] + b" 1"]:
            self.assertEqual(self.send(first, bad), b"")
            self.assertNotEqual(first.wait(timeout=5), 0)
            first = self.feed(live=False)
            self.assertEqual(self.batch(first, 1, b"replay", ack=False), command)
        self.assertEqual(self.send(first, command), b"saved\n")
        locked = self.feed(live=False)
        self.assertEqual(locked.communicate(b"next\n", timeout=5)[0], b"")
        self.assertNotEqual(locked.returncode, 0)
        first.communicate(timeout=5)
        other = self.camera.parent / "beta"
        (other / "archive").mkdir(parents=True)
        sp.run([RECORDER, "recover", other], check=True, timeout=5)
        wrong = sp.run([RECORDER, "feed", other, self.state], input=b"next\n",
                       capture_output=True, timeout=5)
        self.assertNotEqual(wrong.returncode, 0)
        self.assertIn(b"epoch", wrong.stderr)
        self.assertEqual(wrong.stdout, b"")
        self.batch(self.feed(live=False), 2, b"replay")

    def test_a_damaged_fragment_remains_outstanding_while_later_batches_finish(self):
        self.start()
        self.connection.sendall(self.input.read_bytes())
        self.reconnect()
        self.stop()
        with closing(sqlite3.connect(self.index)) as db:
            ident, pos = db.execute("SELECT id,pos FROM fragments WHERE commit_id=2").fetchone()
        path = self.camera / f"archive/{ident}.mp4"
        saved = path.read_bytes()
        changed = bytearray(saved)
        changed[pos+10] ^= 1
        path.write_bytes(changed)
        client = self.feed(live=False)
        self.batch(client, 1, b"replay")
        self.assertTrue(self.send(client, b"next").startswith(b"unavailable 2 "))
        self.assertTrue(select.select([client.stderr], [], [], 5)[0])
        label, kind, pid = client.stderr.readline().split()
        self.assertEqual((label, kind), (b"decoder", b"pid"))
        self.assertEqual(Path(f"/proc/{int(pid)}/fd/0").stat().st_size, 0)
        for seq in range(3, 7):
            self.batch(client, seq, b"replay")
        self.assertEqual(self.send(client, b"next"), b"incomplete\n")
        client.communicate(timeout=5)
        path.write_bytes(saved)
        repaired = self.feed(live=False)
        self.batch(repaired, 2, b"replay")
        self.assertEqual(self.send(repaired, b"next"), b"idle\n")

    def test_sparse_receipts_rewind_and_changed_archive_keeps_work_unconfirmed(self):
        self.start()
        self.connection.sendall(self.input.read_bytes())
        self.reconnect()
        self.stop()
        child = self.feed(live=False)
        for seq in range(1, 7):
            self.batch(child, seq, b"replay")
        child.communicate(timeout=5)
        with closing(sqlite3.connect(self.state / "receipts.sqlite")) as ledger:
            ledger.execute("DELETE FROM completed WHERE commit_id=2")
            ledger.commit()
            # Reprocessing the deleted receipt must leave all others intact.
            child = self.feed(live=False)
            self.batch(child, 2, b"replay")
            self.assertEqual(self.send(child, b"next"), b"idle\n")
            child.communicate(timeout=5)
            self.assertEqual(ledger.execute("SELECT count(*) FROM completed").fetchone(), (6,))
            for mutation in ["UPDATE completed SET second90=NULL WHERE commit_id=3",
                             "INSERT OR REPLACE INTO completed SELECT * FROM completed WHERE commit_id=1"]:
                with self.assertRaises(sqlite3.IntegrityError):
                    ledger.execute(mutation)
                ledger.rollback()
        with closing(sqlite3.connect(self.index)) as db:
            db.execute("UPDATE fragments SET len=len-1 WHERE commit_id=3")
            db.commit()
        child = self.feed(live=False)
        output, error = child.communicate(b"next\n", timeout=5)
        self.assertNotEqual(child.returncode, 0)
        self.assertEqual(output, b"")
        self.assertIn(b"archive identity changed", error)

    def test_retired_fragments_do_not_hide_a_later_missing_receipt(self):
        self.start()
        self.connection.sendall(self.input.read_bytes())
        self.reconnect()
        self.stop()
        child = self.feed(live=False)
        for seq in range(1, 7):
            self.batch(child, seq, b"replay")
        child.communicate(timeout=5)
        with closing(sqlite3.connect(self.index)) as archive:
            archive.execute("DELETE FROM fragments WHERE commit_id IN (2,3)")
            archive.commit()
        with closing(sqlite3.connect(self.state / "receipts.sqlite")) as ledger:
            ledger.execute("DELETE FROM completed WHERE commit_id=4")
            ledger.commit()
            child = self.feed(live=False)
            self.batch(child, 4, b"replay")
            self.assertEqual(self.send(child, b"next"), b"idle\n")
            self.assertEqual(ledger.execute("SELECT through FROM progress").fetchone(), (6,))

    def test_receipt_lost_or_removed_while_inferring_cannot_advance_the_cursor(self):
        self.start()
        self.connection.sendall(self.input.read_bytes())
        self.reconnect()
        self.stop()
        child = self.feed(live=False)
        self.batch(child, 1, b"replay")
        second = self.batch(child, 2, b"replay", ack=False)
        with closing(sqlite3.connect(self.state / "receipts.sqlite")) as db:
            db.execute("DELETE FROM completed WHERE commit_id=1")
            db.commit()
            self.assertEqual(self.send(child, second), b"")
            self.assertNotEqual(child.wait(timeout=5), 0)
            self.assertEqual(db.execute("SELECT count(*) FROM completed").fetchone(), (0,))
            db.execute("CREATE TRIGGER omit BEFORE INSERT ON completed BEGIN SELECT RAISE(IGNORE); END")
            skipped = self.feed(live=False)
            first = self.batch(skipped, 1, b"replay", ack=False)
            self.assertEqual(self.send(skipped, first), b"")
            self.assertNotEqual(skipped.wait(timeout=5), 0)
            self.assertEqual(db.execute("SELECT through FROM progress").fetchone(), (0,))
            db.execute("DROP TRIGGER omit")
            db.execute("CREATE TRIGGER undo AFTER INSERT ON completed BEGIN DELETE FROM completed; END")
            removed = self.feed(live=False)
            self.assertEqual(self.batch(removed, 1, b"replay", ack=False), first)
            self.assertEqual(self.send(removed, first), b"")
            self.assertNotEqual(removed.wait(timeout=5), 0)
            self.assertEqual(db.execute("SELECT through FROM progress").fetchone(), (0,))
            db.execute("DROP TRIGGER undo")
        recovered = self.feed(live=False)
        self.assertEqual(self.batch(recovered, 1, b"replay"), first)
        self.assertEqual(self.batch(recovered, 2, b"replay"), second)


if __name__ == "__main__":
    unittest.main()
