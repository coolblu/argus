"""Compare fresh processes and repeated archive requests with the same checked footage."""
import json
import os
from pathlib import Path
import subprocess as sp
import tempfile
from time import perf_counter_ns

from media import PROFILES, RECORDER, ROOT
from watch import capture


def measure(folder, profile, action, expected):
    args = [RECORDER, action, folder]
    cold, warm = [], []
    for _ in range(7):
        start = perf_counter_ns()
        reply = sp.check_output([*args, '0', '2000'], timeout=15)
        cold.append((perf_counter_ns()-start)/1000)
        if reply != expected:
            raise ValueError('wrong one-shot reply')
    start = perf_counter_ns()
    with sp.Popen([*args, '--stdin'], stdin=sp.PIPE, stdout=sp.PIPE) as session:
        try:
            for _ in range(21):
                session.stdin.write(b'0 2000\n')
                session.stdin.flush()
                reply = session.stdout.readline()
                if reply != expected or session.stdout.readline() != b'done\n':
                    raise ValueError('wrong session reply')
                warm.append((perf_counter_ns()-start)/1000)
                start = perf_counter_ns()
            session.stdin.close()
            if session.wait(timeout=10) or session.stdout.read():
                raise ValueError('bad session shutdown')
        finally:
            if session.poll() is None:
                session.kill()
    return dict(profile=profile, action=action, cold_us=cold, first_us=warm[0], warm_us=warm[1:])


if __name__ == '__main__':
    with tempfile.TemporaryDirectory(dir=ROOT/'target') as tmp:
        root = Path(tmp)
        profiles = list(PROFILES)
        check = capture(root, profiles, 4, False, 2, 10)
        print(json.dumps(check), flush=True)
        os.sched_setaffinity(0, {min(os.sched_getaffinity(0))})
        for i, profile in enumerate(profiles):
            folder = root/str(i)
            # capture already checked these ranges by reconstructing and decoding each MP4.
            row = sp.check_output([RECORDER, 'coverage', folder, '0', '2000'], timeout=15)
            if len(row.splitlines()) != 1 or not row.endswith(b' 0 2000\n'):
                raise ValueError('missing first fragment')
            for action in ('coverage', 'verify'):
                print(json.dumps(measure(folder, profile, action, row)), flush=True)
