# A finite session can end with missing footage

[The relay experiment](session_lab.py) uses one synthetic camera and
[a loopback HTTP peer](test_sessions.py). An integer generation stands in
for a rotating grant. Test inputs advance a local millisecond clock for
expiry and integer-second `Retry-After` handling. Media time comes only
from an independent mapping of each clip's local PTS zero. All clips in
this fixture start at zero and have a declared duration.

Run in an offline [test VM](../docs/ci.md) with loopback enabled.

```sh
cargo build --locked -p argus-recorder --features archive
ARGUS_RECORDER=target/debug/argus-recorder python3 -B benchmarks/test_sessions.py -v
```

The peer returns generated H.264 at 160×96 and 10 fps, relayed through
local RTSP and remuxed to MPEG-TS. Each transfer opens a separate timed
recorder connection. Tests check the HTTP methods, targets and generations,
then decode every returned fragment and compare times, duration, pixel
size and CRC against the original elementary stream.

| Failure or transition | Required observation |
| --- | --- |
| Grant expires, lease renewal and media fetch each get a 429, one early 401 triggers rotation, a late clip follows a newer one | No requests before each retry deadline. Preserve 0–3 s and 6–7.4 s relative to the fixture epoch. A duplicate of the latter causes no second fetch. Explicit revocation blocks later requests. |
| Expired grant, event with no media and two consecutive 401s | At most one renewal per refused fetch. No coverage until a later successful delivery of that same event. |
| Clip-specific refusal, missing, conflicting or out-of-range clock values, ambiguous body length, empty or cut HTTP body | No submission. A later complete, timed copy can still deliver the same clip. |
| Complete HTTP response containing just 1.4 s of a declared 3 s clip | Verify the initial 1.6 s gap. After recorder restart, fetch the same ID again. Verify the prefix and complete 3 s version, including all 14 overlapping pictures. |

Deduplicating at socket write lost the last 1.6 s in the last case. The
experiment now checks CRC-backed `coverage` before suppressing a recent
ID. It assumes an immutable clip ID within one camera and no competing
source for that span. The bounded 64-entry memory is lost on relay
restart. A real adapter needs provider-specific identity and revision
rules. Coverage alone cannot prove which clip supplied a picture. Playback
must handle overlapping versions without counting repeated time twice.

This lab exercises the recorder contract. It establishes no [provider
entitlement or hardware support](../docs/camera-research.md). Account
storage, authentication, external event delivery, expiry during an open
stream and renewal across concurrent cameras remain separate tests.

[All benchmarks](README.md) · [Stream integrity](stream-integrity.md)
