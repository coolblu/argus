# Reading archive packets in Rust

Argus already parsed the sample table to check the last picture's
duration. It also [opened the same MP4 with FFmpeg](https://github.com/coolblu/argus/blob/0c6cefa5765b4103d3db8a9d0325017459f3bdea/crates/argus-recorder/src/archive/decoder.rs#L93-L164)
for every group. The Rust binding's input helper calls
[`avformat_find_stream_info`](https://github.com/FFmpeg/FFmpeg/blob/n7.1.5/libavformat/demux.c#L2555)
which can decode pictures to discover stream parameters. H.264 paid a
measurable cost even when the preceding group had the exact same header.

The [reader](../crates/argus-recorder/src/archive/decoder/timing.rs)
now walks each declared sample once. It checks the offsets and reads each
payload directly into a padded codec packet. This needs no copy of the
sample table. The worker keeps one verified initialization of up to
64 KiB. It compares the full `ftyp` and `moov` bytes before reusing the
codec parameters. Larger initializations are still accepted and probed.
Every group opens a fresh software decoder. The first picture must be
independent and every picture must decode without reported damage.

This reader is specific to the recorder's single-track, fixed-rate,
90 kHz fragmented MP4 layout without composition offsets. FFmpeg still
handles general inputs, muxing, new header discovery and H.264 and HEVC
picture decoding. Rust supplies the packet times. Consequently a packet
duration copied back by the decoder cannot corroborate the container
on its own. The decoder must independently report the matching frame
rate. All declared bytes and the complete decoded interval must agree.
Storage readback, CRC, sync, commit and publication ordering are unchanged.

## Six cameras during CI

Debian 13 VM, AMD EPYC 9V74, four-core quota, Rust 1.101.0, FFmpeg 7.1.5.
Compare [0c6cefa](https://github.com/coolblu/argus/commit/0c6cefa5765b4103d3db8a9d0325017459f3bdea)
against the updated recorder with the same system libraries. Generate
12 s of each [profile](media.py) and send two copies per profile over
local sockets. Stagger the starts over two seconds. Pace the pictures at
the packet boundaries from ffprobe. Store three two-second groups per
file. Each camera has a live analysis reader. No detector, GPU or private
video was involved.

Run updated, baseline, baseline, updated. Temporary timers measured all
72 groups per arm, including first groups. Elapsed verification begins
after media sync and ends at the durable SQLite commit. Use nearest rank
for p95. Worker CPU includes child processes. Peak proportional set size
(PSS) samples worker groups every 500 ms. CPU and PSS are means of two
runs per version.

| Measure | Baseline | Updated |
| --- | ---: | ---: |
| Median verification | 126.81 ms | 116.21 ms |
| p95 verification | 171.62 ms | 150.91 ms |
| Largest observation | 199.05 ms | 176.17 ms |
| Worker CPU per run | 4.821 s | 4.472 s |
| Sampled peak PSS | 161.1 MiB | 154.1 MiB |

Discovery below includes opening the immutable input, parsing the track
and obtaining the parameters. It excludes codec opening, packet reads,
decoding and observation. The new reader walks individual sample entries
during packet reads. Median elapsed times cover 20 subsequent groups per
profile and version.

| Repeated header | Baseline | Updated |
| --- | ---: | ---: |
| 640×360 H.264, 10 fps | 2,900 µs | 32 µs |
| 1920×1080 H.264, 10 fps | 10,837 µs | 31 µs |
| 1280×720 HEVC, 15 fps | 772 µs | 27 µs |

The median packet processing time across all profiles was still 108 ms.
The slowest updated group spent 161 of 176 ms processing packets.
Concurrent CI load changed during the experiment. A preliminary build
also had a 291 ms outlier, including 163 ms in the index commit. Short
VM trials cannot establish a worst-case latency bound.

All 3,360 recorded pictures matched the source in timestamp, duration,
size and decoded pixel checksum. The [playback check](watch.py) compared
individual indexed groups and complete files. All four runs delivered
the same 72 selected pictures in 36 batches verified against the source
and the committed database rows. No verification queue filled.

## Isolated release workers

Pin one worker to one logical CPU without CI or instrumentation. Reverse
the build order on alternate trials. Each of eight workers per build and
profile inspects six distinct two-second groups. Compare the entire reply
for each group across builds. First request time can include startup.
Repeat statistics cover the other 40 requests per build and profile.
CPU covers all six requests and process startup. Values are milliseconds,
baseline → updated, with medians except where indicated.

| Libraries and profile | First | Repeat | Repeat p95 | CPU |
| --- | ---: | ---: | ---: | ---: |
| System, 360p H.264 | 52.7 → 53.7 | 22.7 → 19.7 | 27.5 → 23.8 | 173 → 154 |
| System, 1080p H.264 | 162.8 → 169.1 | 114.0 → 113.3 | 143.8 → 134.5 | 765 → 760 |
| System, 720p HEVC | 146.7 → 152.6 | 110.9 → 107.3 | 133.0 → 141.2 | 715 → 717 |
| Compact, 360p H.264 | 20.9 → 20.5 | 21.9 → 19.7 | 27.7 → 30.6 | 134 → 120 |
| Compact, 1080p H.264 | 132.5 → 134.4 | 114.2 → 113.5 | 168.5 → 127.1 | 762 → 707 |
| Compact, 720p HEVC | 115.4 → 114.0 | 103.9 → 103.7 | 116.4 → 147.2 | 637 → 664 |

The same system test with one image change per second, still encoded
and verified at the original frame rates, made the cost of discovery
more visible. This synthetic input omits real sensor noise.

| Profile | First | Repeat | Repeat p95 | CPU |
| --- | ---: | ---: | ---: | ---: |
| 360p H.264 | 45.5 → 45.2 | 11.1 → 7.5 | 16.4 → 11.3 | 102 → 89 |
| 1080p H.264 | 108.2 → 99.8 | 70.1 → 51.6 | 90.7 → 61.9 | 461 → 366 |
| 720p HEVC | 89.1 → 88.4 | 54.2 → 53.2 | 72.2 → 82.7 | 375 → 374 |

To check the HEVC p95 increase, repeat the original moving HEVC test with
24 workers per build, 120 repeat requests each way. System p95 went from
143.9 to 142.2 ms and compact p95 from 147.8 to 142.7 ms. Repeat medians
rose from 109.0 to 110.3 ms and 105.3 to 108.6 ms respectively. Updated
workers used less CPU in 12 of 24 system pairs and 13 of 24 compact pairs.
The median paired CPU changes were −0.12% and −0.59%. The results show
no consistent HEVC speedup. The strongest gains were on slower-changing
H.264. Replacing the picture decoders would require separate evidence of
both speed and error detection on the target machine.

## Failure checks

The [ingestion tests](test_ingest.py) caught a prototype that trusted the
duration copied from the table after an in-band switch from 10 to 15 fps.
Two disposable defects compared headers by length alone or ignored trailing
media bytes. Both falsely accepted the second interval and failed the new
warm-worker test. The intact reader rejected each damaged group and
then decoded the restored group in the same process.

The [history test](test_recovery.py) also reproduced an erroneous
`stored` receipt when the HEVC encoder omitted timing from the bitstream.
The corrected recorder returns `retry` and leaves the interval unverified.
Do not assume such a camera can supply usable coverage. Retain its
independent recordings.

A separate comparison exercised all six supported cadences in both codecs,
including a conflicting supported rate, broken NAL length, displaced data
offset, rewind and clean repair. Each baseline and updated build, with
system and [compact libraries](compact.md), accepted the same 60 groups
and withheld coverage on the same 38. The compact release also passed the
[disk-limit, blocked-index and stalled-muxer drills](archive_faults.py).

[All benchmarks](README.md) · [Decoder buffers and SIMD](decoder-costs.md)
