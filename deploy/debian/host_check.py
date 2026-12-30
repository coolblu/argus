#!/usr/bin/python3 -I
"""Local commissioning checks. Never print raw device, identity or peer data."""

import argparse
import json
from pathlib import Path
import subprocess
import sys


def command(*args, data=None):
    return subprocess.run(
        args, input=data, check=True, capture_output=True, timeout=30,
        env={"PATH": "/usr/sbin:/usr/bin:/sbin:/bin", "LC_ALL": "C"},
    ).stdout


def ssh_policy(effective):
    rows = [line.split(maxsplit=1) for line in effective.splitlines() if " " in line]
    ports = [value for key, value in rows if key == "port"]
    addresses = [value for key, value in rows if key == "listenaddress"]
    if ports != ["22"] or not addresses or any(not a.endswith(":22") for a in addresses):
        return False
    settings = dict(rows)
    required = {
        "permitrootlogin": "no", "passwordauthentication": "no",
        "kbdinteractiveauthentication": "no", "pubkeyauthentication": "yes",
        "authenticationmethods": "publickey", "disableforwarding": "yes",
    }
    return all(settings.get(key) == value for key, value in required.items())


def online(status):
    return status["BackendState"] == "Running" and status["Self"]["Online"] is True


def drive_ok(report):
    if report["smart_status"]["passed"] is not True:
        return False
    if "nvme_smart_health_information_log" in report:
        health = report["nvme_smart_health_information_log"]
        return (health["critical_warning"] == 0 and health["media_errors"] == 0
                and 0 <= health["percentage_used"] < 100)
    attributes = {entry["id"]: entry["raw"]["value"]
                  for entry in report["ata_smart_attributes"]["table"]}
    return all(attributes.get(key) == 0 for key in (5, 197, 198))


def ups_ok(status):
    flags = set(status.split())
    return "OL" in flags and flags <= {"OL", "CHRG", "TRIM", "BOOST"}


def decode_test(codec):
    sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "benchmarks"))
    from reference import require_hosted
    require_hosted()
    # Force CUDA frames through hwdownload so a software-only path cannot pass.
    ffmpeg = ["ffmpeg", "-v", "error", "-xerror", "-nostdin"]
    opts = ["-x265-params", "pools=none:frame-threads=1"] if codec == "libx265" else []
    stream = command(*ffmpeg, "-f", "lavfi", "-i", "testsrc2=size=320x192:rate=10",
                     "-frames:v", "5", "-threads", "1", "-c:v", codec, *opts,
                     "-f", "mpegts", "pipe:1")
    output = ["-threads", "1", "-fps_mode", "passthrough", "-f", "rawvideo", "pipe:1"]
    reference = command(*ffmpeg, "-i", "pipe:0", "-vf", "format=nv12", *output, data=stream)
    actual = command(*ffmpeg, "-hwaccel", "cuda", "-hwaccel_output_format", "cuda",
                     "-i", "pipe:0", "-vf", "hwdownload,format=nv12", *output, data=stream)
    return len(reference) == 5 * 320 * 192 * 3 // 2 and actual == reference


def report(checks):
    passed = True
    for name, check in checks.items():
        try:
            status = "ok" if check() else "review"
        except (OSError, subprocess.SubprocessError, ValueError, KeyError, TypeError):
            status = "unavailable"
        print(f"check={name} state={status}", flush=True)
        passed &= status == "ok"
    return 0 if passed else 1


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--disk", type=Path, required=True, action="append",
                        help="whole disk, for example /dev/nvme0n1. Repeat for each disk")
    parser.add_argument("--gpu", action="store_true", help="exercise NVIDIA decoding")
    args = parser.parse_args()
    checks = {
        "clock": lambda: command("timedatectl", "show", "-p", "NTPSynchronized",
                                 "--value").strip() == b"yes",
        "ssh": lambda: ssh_policy(command("sshd", "-T").decode()),
        "tailnet": lambda: online(json.loads(command("tailscale", "status", "--json"))),
        "smartd": lambda: command("systemctl", "is-active", "smartmontools.service").strip() == b"active",
        "ups_monitor": lambda: command("systemctl", "is-active", "nut-monitor.service").strip() == b"active",
        "ups_line": lambda: ups_ok(command("upsc", "argus@localhost", "ups.status").decode()),
        "storage": lambda: bool(command(
            "setpriv", "--reuid=argus", "--regid=argus", "--clear-groups",
            "argus-recorder", "storage", "/etc/argus/recorder.conf", "/srv/argus/recordings")),
    }
    for index, path in enumerate(args.disk, 1):
        checks[f"disk_{index}"] = lambda disk=path: disk.is_block_device() and drive_ok(
            json.loads(command("smartctl", "-a", "-j", "--", str(disk))))
    if args.gpu:
        checks.update(
            nvidia=lambda: bool(command("nvidia-smi", "--query-gpu=driver_version,compute_cap",
                                        "--format=csv,noheader").strip()),
            nvdec_h264=lambda: decode_test("libx264"),
            nvdec_hevc=lambda: decode_test("libx265"),
        )
    return report(checks)


if __name__ == "__main__":
    sys.exit(main())
