"""Test commissioning decisions without consulting this machine's private state."""

import contextlib
import fcntl
import io
import os
from pathlib import Path
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "deploy/debian"))
import host_check as host
from verify_copy import compare


class HostChecks(unittest.TestCase):
    def test_permissive_or_incomplete_effective_ssh_settings_block_readiness(self):
        policy = """permitrootlogin no
passwordauthentication no
kbdinteractiveauthentication no
pubkeyauthentication yes
authenticationmethods publickey
disableforwarding yes
port 22"""
        self.assertTrue(host.ssh_policy(policy))
        for setting in policy.splitlines()[:-1]:
            with self.subTest(setting=setting):
                self.assertFalse(host.ssh_policy(policy.replace(setting, "")))
                self.assertFalse(host.ssh_policy(policy.replace(setting, setting.split()[0] + " any")))

    def test_tailnet_requires_an_online_node(self):
        self.assertTrue(host.online({"BackendState": "Running", "Self": {"Online": True}}))
        self.assertFalse(host.online({"BackendState": "Running", "Self": {"Online": False}}))
        self.assertFalse(host.online({"BackendState": "NeedsLogin"}))

    def test_ups_must_have_line_power_without_battery_or_shutdown_faults(self):
        for state in ("OL", "OL CHRG", "BOOST OL", "OL TRIM"):
            self.assertTrue(host.ups_ok(state), state)
        for state in ("", "OB", "OL LB", "OL RB", "FSD OL", "ALARM OL", "OL UNKNOWN"):
            self.assertFalse(host.ups_ok(state), state)

    def test_nvme_wear_and_media_errors_override_passing_smart_status(self):
        log = {"critical_warning": 0, "media_errors": 0, "percentage_used": 99}
        report = {"smart_status": {"passed": True}, "nvme_smart_health_information_log": log}
        self.assertTrue(host.drive_ok(report))
        for field, value in [("critical_warning", 1), ("percentage_used", 100), ("media_errors", 1)]:
            with self.subTest(field=field):
                self.assertFalse(host.drive_ok({
                    **report, "nvme_smart_health_information_log": {**log, field: value}
                }))

    def test_sata_must_report_reallocated_pending_and_uncorrectable_sectors(self):
        table = [{"id": attr, "raw": {"value": 0}} for attr in (5, 197, 198)]
        report = {"smart_status": {"passed": True}, "ata_smart_attributes": {"table": table}}
        self.assertTrue(host.drive_ok(report))
        self.assertFalse(host.drive_ok({**report, "smart_status": {"passed": False}}))
        for row in table:
            row["raw"]["value"] = 1
            self.assertFalse(host.drive_ok(report), row)
            row["raw"]["value"] = 0
        table.pop()
        self.assertFalse(host.drive_ok(report))

    def test_report_suppresses_tool_errors_and_continues_after_failures(self):
        output = io.StringIO()
        with contextlib.redirect_stdout(output):
            failed = host.report({
                "tool": lambda: host.command("false", "sensitive-data"),
                "disk": lambda: host.drive_ok({}),
                "ups": lambda: host.ups_ok("OB"),
                "line": lambda: host.ups_ok("OL"),
            })
            passed = host.report({"charging": lambda: host.ups_ok("OL CHRG")})
        self.assertEqual((failed, passed), (1, 0))
        self.assertEqual(output.getvalue().splitlines(), [
            "check=tool state=unavailable", "check=disk state=unavailable",
            "check=ups state=review", "check=line state=ok", "check=charging state=ok",
        ])


class OfflineCopy(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.old = Path(temp.name) / "old"
        self.new = Path(temp.name) / "new"
        for volume in (self.old, self.new):
            (volume / "cam/.capture-watch").mkdir(parents=True)
            (volume / ".argus-volume").write_bytes(b"id")
            (volume / "cam/archive").mkdir()
            (volume / "cam/archive/index.sqlite").write_bytes(b"idx")
            media = volume / "cam/archive/1.mp4"
            media.write_bytes(bytes(1 << 20) + b"end")
            (volume / "cam/.capture-watch/1").hardlink_to(media)
        self.media = self.new / "cam/archive/1.mp4"
        (self.new / "lost+found").mkdir()

    def test_all_bytes_including_pending_links_and_last_partial_block(self):
        self.assertEqual(compare(self.old, self.new), (4, 2 * (1 << 20) + 11))
        with self.media.open("r+b") as media:
            media.seek(-1, os.SEEK_END)
            media.write(b"!")
        with self.assertRaisesRegex(ValueError, "file content"):
            compare(self.old, self.new)

    def test_same_bytes_cannot_replace_a_pending_hard_link(self):
        pending = self.new / "cam/.capture-watch/1"
        pending.unlink()
        pending.write_bytes(self.media.read_bytes())
        with self.assertRaisesRegex(ValueError, "link count"):
            compare(self.old, self.new)

    def test_unexpected_or_missing_files_fail(self):
        index = self.new / "cam/archive/index.sqlite"
        extra = self.new / "cam/recovery"
        extra.touch()
        with self.assertRaisesRegex(ValueError, "additional"):
            compare(self.old, self.new)
        extra.unlink()
        index.unlink()
        with self.assertRaises(FileNotFoundError):
            compare(self.old, self.new)

    def test_matching_symlinks_and_changes_to_private_permissions_fail(self):
        self.media.chmod(0o777)
        with self.assertRaisesRegex(ValueError, "permissions"):
            compare(self.old, self.new)
        self.media.chmod((self.old / "cam/archive/1.mp4").stat().st_mode)
        for volume in (self.old, self.new):
            (volume / "cam/link").symlink_to("archive")
        with self.assertRaisesRegex(ValueError, "symbolic"):
            compare(self.old, self.new)

    def test_active_writer_on_either_volume_or_a_self_copy_fails(self):
        with self.assertRaisesRegex(ValueError, "overlapping"):
            compare(self.old, self.old)
        for volume in (self.old, self.new):
            fd = os.open(volume / "cam/.capture-watch", os.O_RDONLY)
            try:
                fcntl.flock(fd, fcntl.LOCK_EX)
                with self.assertRaises(BlockingIOError):
                    compare(self.old, self.new)
            finally:
                os.close(fd)


if __name__ == "__main__":
    unittest.main()
