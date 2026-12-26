#!/usr/bin/python3 -I
"""Compare two offline recording volumes before assigning the new volume ID."""

import argparse
from contextlib import ExitStack
import fcntl
import os
from pathlib import Path
import stat
import sys


def compare(source, copy):
    for root in (source, copy):
        if not stat.S_ISDIR(root.lstat().st_mode):
            raise ValueError("expected a directory")
        marker = (root / ".argus-volume").lstat()
        if not stat.S_ISREG(marker.st_mode) or marker.st_size == 0:
            raise ValueError("missing volume ID")
    left, right = source.resolve(), copy.resolve()
    if left.is_relative_to(right) or right.is_relative_to(left):
        raise ValueError("overlapping volumes")

    links = {}
    files = size = 0

    def visit(a, b):
        nonlocal files, size
        x, y = a.lstat(), b.lstat()
        if x.st_dev != src_dev or y.st_dev != dst_dev:
            raise ValueError("nested filesystem")
        if os.path.samestat(x, y):
            raise ValueError("copy aliases original")
        if (x.st_mode, x.st_uid, x.st_gid) != (y.st_mode, y.st_uid, y.st_gid):
            raise ValueError("type, permissions or ownership changed")
        if stat.S_ISDIR(x.st_mode):
            count = 0
            with os.scandir(a) as entries:
                for entry in entries:
                    if a == source and entry.name == "lost+found":
                        continue
                    visit(a / entry.name, b / entry.name)
                    count += 1
            with os.scandir(b) as entries:
                if count != sum(1 for e in entries if b != copy or e.name != "lost+found"):
                    raise ValueError("additional entries on destination")
        elif stat.S_ISREG(x.st_mode):
            if x.st_nlink != y.st_nlink or x.st_size != y.st_size:
                raise ValueError("link count or size changed")
            if x.st_nlink > 1:
                target, remaining = links.get(x.st_ino, (y.st_ino, x.st_nlink))
                if target != y.st_ino:
                    raise ValueError("hard link topology changed")
                links[x.st_ino] = (target, remaining - 1)
            with a.open("rb") as original, b.open("rb") as duplicate:
                while block := original.read(1024 * 1024):
                    if block != duplicate.read(len(block)):
                        raise ValueError("file content changed")
                if duplicate.read(1):
                    raise ValueError("destination grew during comparison")
            size += x.st_size
            files += 1
        else:
            raise ValueError("special file or symbolic link")
        if x.st_ctime_ns != a.lstat().st_ctime_ns or y.st_ctime_ns != b.lstat().st_ctime_ns:
            raise ValueError("volume changed during comparison")

    src_dev, dst_dev = source.stat().st_dev, copy.stat().st_dev
    with ExitStack() as opened:
        for root in (source, copy):
            for camera in root.iterdir():
                if camera.name == "lost+found":
                    if not stat.S_ISDIR(camera.lstat().st_mode) or any(camera.iterdir()):
                        raise ValueError("inspect lost+found before migrating")
                elif stat.S_ISDIR(camera.lstat().st_mode):
                    try:
                        fd = os.open(camera / ".capture-watch", os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
                    except FileNotFoundError:
                        continue
                    opened.callback(os.close, fd)
                    fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
        visit(source, copy)
    if any(remaining for _, remaining in links.values()):
        raise ValueError("links outside the volume")
    return files, size


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("source", type=Path)
    parser.add_argument("destination", type=Path)
    args = parser.parse_args()
    try:
        if args.source.stat().st_dev == args.destination.stat().st_dev:
            raise ValueError("source and destination must be on different filesystems")
        files, size = compare(args.source, args.destination)
    except (OSError, ValueError) as error:
        reason = error.strerror if isinstance(error, OSError) else str(error)
        sys.exit(f"Copy not verified: {reason}")
    print(f"compared_files={files} logical_bytes={size}")


if __name__ == "__main__":
    main()
