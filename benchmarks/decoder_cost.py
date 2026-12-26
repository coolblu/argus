"""Alternate builds on identical HEVC archive ranges, one Linux CPU per run."""
import argparse
import json
import os
from pathlib import Path
import resource
import subprocess as sp


def cpu():
    usage = resource.getrusage(resource.RUSAGE_CHILDREN)
    return usage.ru_utime, usage.ru_stime


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('archive', type=Path)
    parser.add_argument('binaries', type=Path, nargs='+')
    parser.add_argument('--rounds', type=int, default=6)
    args = parser.parse_args()
    if args.rounds < 1:
        parser.error('rounds must be positive')
    core = min(os.sched_getaffinity(0))
    os.sched_setaffinity(0, {core})
    expected = {}
    for i in range(args.rounds):
        start = i % 3 * 20000
        offset = (i//2) % len(args.binaries)
        order = args.binaries[offset:] + args.binaries[:offset]
        for binary in order if i % 2 == 0 else reversed(order):
            u, s = cpu()
            rows = sp.check_output([binary, 'verify', args.archive, str(start),
                                    str(start+20000)], text=True, timeout=60).splitlines()
            user, system = cpu()
            if len(rows) != 10 or any(not row.startswith('fragment ') or
                                      not row.endswith(f' {t} {t+2000}')
                                      for t, row in zip(range(start,start+20000,2000), rows)):
                raise ValueError(rows)
            if expected.setdefault(start,rows) != rows:
                raise ValueError('builds disagree about archive ranges')
            print(json.dumps(dict(build=binary.name, run=i, core=core, start_ms=start,
                                  user_s=round(user-u,5), system_s=round(system-s,5))), flush=True)
