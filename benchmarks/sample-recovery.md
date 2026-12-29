# Live sampling and recovery of missed analysis

In a [30-minute test](retention-costs.md#mixed-feed-endurance) with six
synthetic video feeds, every one of the **126,000 source frames** survived
playback. Live previews missed **147 of 5,400** two-second intervals.
Replaying the archive recovered all selected pictures. The preview
detector still missed **840 of 1,980** repeated appearances.

Three separate checks matter. Did the recorder keep the video? Did the
sampler select a picture showing the subject? Did the detector recognize
it? A failure at any step can leave an event out of search results.

- The [mixed-resolution test](detection-latency.md#can-native-analysis-keep-up-on-the-mixed-feeds)
  found 63 of 66 appearances using a 512×288 first pass and up to two
  crops at the original resolution.
- [Dim scenes and small subjects](detection-recall.md) produced more misses.
  [Crowded footage](detector-tradeoffs.md#do-full-frame-labels-change-the-conclusion)
  shows how counting a single match per visit can overstate coverage.
- Replay can only restore analysis of recorded footage. A sleeping camera,
  an expired session or a gap at the source can leave nothing to analyze.

## How to read the results

- A **recorded frame** must survive playback with its expected timestamp
  and decoded pixels. A live sample is deliberately lossy. Each input
  supplies one or two previews per independently decodable fragment.
- **Displayed in a sample** means a labeled subject was visible at an
  analyzed time. For additional crops we also check the image footprint
  and whether the label center lies inside the acceptance region.
- **Recognized** means at least one prediction of the right class reached
  confidence 0.25 and box intersection over union of 0.50 during that
  appearance. One prediction can match at most one object. Unmatched boxes
  include duplicates, localization errors and possible unlabeled objects.
  An empty trigger counts a sampled time with a detection and no labeled
  subject. These are not notification counts.
- **Live** includes draining the scheduler at EOF. **Replayed** results
  arrive later and cannot count as on-time alerts. A missed second picture
  can hide an entire encounter even with a first picture in every interval.
- The primary fixture repeats one COCO person on one background under
  three lighting/weather treatments. Its six 60-second H.264 640×360
  10 fps streams include 30 longer or mixed visits and 36 short ones
  (100–900 ms, nominal height 36–120 pixels). An event is a half-open
  range in source time. Repeats measure endurance. Reusing the same
  appearance does not increase the number of independent examples.
  Report each challenge separately. No threshold is a calibrated probability.

Linux VM, AMD EPYC 9V74 with a four-CPU quota, 16 GiB cgroup limit, overlay
storage, Rust 1.101.0, FFmpeg 7.1.5. Experiments use public, staged or
generated material. The recorder and its child processes use the stock or
[reduced FFmpeg profile](verification-memory.md). An independent stock FFmpeg process
checks the outputs. It shares the codec implementation, so it cannot rule
out common decoder bugs. Unless stated otherwise, stress runs overlap
other CPU work. CPU time, wall latency and time waiting for a keyframe
measure different things.

## Capture and scheduling under pressure

The opt-in adaptive sampler averages up to 8×8 points distributed across
each cell of an 80×45 luma grid. It checks the preceding picture and the
opening picture to catch gradual changes. A compact cluster can qualify
even if only a few cells change strongly. Widely scattered bright pixels
need an adjacent pair. A second arrival inside 500 ms
can qualify outside the first region and its one-cell margin. Two changes
can displace the opening picture. There is no reference across fragments.

Each camera still has one replaceable slot. Two independent round-robin
cursors prioritize first pictures over second pictures. Advancing an
offset avoids moving the unread picture. Poll descriptors are reused.
The scheduler cannot build a queue of old frames in memory. The preview
payload ceiling is 172,816 bytes per camera, plus socket, process and
scratch space. Second pictures can starve under sustained overload.

The fixture sender paces each TS picture using packet boundaries and its
presentation time. A low-priority single-threaded CPU worker runs YOLOX
Nano with ONNX Runtime on 320×180 previews. Measure completed predictions
against the end of the source picture write. A concurrent scrub checks
the first eight seconds. The post-run oracle compares complete files and
independently reconstructed fragments to the input. Each comparison covers
presentation times, durations, decoded sizes and picture checksums.
Byte-identical artifacts can share an oracle result.

| Contended run | Live intervals | Live pictures | Visits with a sample | Visits recognized |
| --- | ---: | ---: | ---: | ---: |
| One minute | 177/180 | 240/258 | 56/66 | 29/66 |
| Pause consumer for 12 s | 142/180 | 196/258 | 49/66 | 32/66 |
| Limit to 3.6 requests/s | 176/180 | 189/258 | 35/66 | 17/66 |
| Ten minutes, staggered | 1,732/1,800 | 2,376/2,580 | 583/660 | 324/660 |

All four runs preserved every source picture (3,600 per short test and
36,000 for the long test). No recorder verification queue filled. For the
ten-minute run, 2,370 live predictions completed before each feed's last
write and six during drain. The median and p95 from picture write to live
result were 2,457 and 3,873 ms. This includes waiting for fragment closure.
The maximum wait to start verification was 66 ms. The maximum from close
to publication was 2,063 ms. These times do not imply microsecond alerts.

Pinning and leaving one worker free to migrate were tested on identical
preview datagrams in two trials, with launch order reversed. A private tee
checked the sample hashes at both consumers and counted replacements.
Pinned workers received 255 and 229 of 258 pictures. Migrating workers
received 246 and 184. Both shared a busy VM. Retain the pinned benchmark
control until a real host comparison establishes a better placement.

**Mixed resolutions uncovered a real error.** The original 8×8 center
patch only sees one ninth of a 24×24 HD cell. Rain occupied both sample
slots before a person arrived. In each of two encodes it missed 13/66
visits even after exhaustive replay. One encode scales the original BGR
frames before compression and the other scales an already decoded SD
recording. Neither adds true scene detail. In both, cameras 0 and 3 use
640×360 H.264 at 10 fps, 1 and 4 use 1920×1080 H.264 at 10 fps, and
2 and 5 use 1280×720 HEVC at 15 fps. Labels follow the 10 Hz source
picture through rate conversion. HEVC includes decoded-picture MD5.

Distributing the same 64 reads covered **66/66** in each encode, tied
with reading all 576 pixels per HD cell. The centered approach created
33 second pictures in empty intervals. The distributed grid created
none. A separate 2048×1152 regression showed why widely scattered
changes need spatial support. The final Rust reader repeated all 2,165
prior SD sample times across 1,503 fragments of 32 different sequences.
No decision was added or removed in that comparison.

| Final selector, six feeds | Live intervals | Live samples | Live visits visible / recognized | After replay |
| --- | ---: | ---: | ---: | ---: |
| SD re-encode, staggered | 180/180 | 258/258 | 66 / 41 | 66 / 41 |
| BGR source, 12 s pause and 3.6 requests/s | 104/180 | 106/258 | 16 / 14 | 66 / 38 |

All 4,200 pictures matched in both runs. No verification queue filled.
The second run read 136 intervals to recover 152 pictures. These two
rows differ in compression, pacing and load. They do not measure the
effect of a single variable. With the same weights, the change in source
encoding alone can change detection results on the replayed pictures.

## Exact replay and failure recovery

`review DIR START_MS END_MS` and `review DIR --stdin` recheck the
**exact interval**. Read bounded pages without holding a cursor over
stdout, validate the stored CRC and compare equal-time copies byte by
byte. Refuse damaged, ambiguous or incomplete evidence. Decode a private
copy and match the time bounds before writing any pixels. Retain at most
two selected frame references, then emit native, packed 8-bit I420 with
the source timestamps. See the [binary protocol](../docs/analysis.md#review-an-exact-archive-interval).
The reader uses the current selector. Exact reproduction requires the
same selector build and decoding conditions.

The [workload generator](home.py) derives review requests from missing windows,
replacement counts and the last confirmed delivery at each known scheduler
interruption. It checks each decoder's reported totals independently before
summing them. The fixture assumes aligned two-second GOPs, 10 or 15 fps and an
external observer that knows when its scheduler restarted. This is a
benchmark consumer. There is no persistent production inference queue.

In the ten-minute run, 204 selected pictures were missing. Reading 204 of
1,800 windows restored all 204, including second pictures lost from partly
served pairs. An independent pass then checked all 1,800 windows, all
selected native bytes and the preview hashes against original source
decodes. That pass cannot add predictions. All 660 appearances had a
sample after replay. Nano still missed 290. The three one-minute runs all
recovered the same 258 pictures and the same 37 of 66 recognized visits.
A later analysis cannot undo a late notification.

### Avoiding unnecessary decodes

First open every fully missing window. If the scheduler never restarted
and every datagram arrived, these reads also tell us exactly how many
pictures were displaced in **each gap**. Compare that number to the
counter on the next delivery. Only reopen the preceding incomplete pair
when its partner could still be missing. Never spend one gap's count on
a different gap. With any skipped sends or scheduler breaks, keep the
conservative check. A skipped datagram adds nothing to a replacement
counter even if it contained an entire window.

We enumerated 28,816 valid four-window delivery and reset scripts at
each of 10 and 15 fps. These include equivalent outcomes. The planner
covered all missing pictures. In a paced injection the scheduler had
read picture 4 and its second picture at tick 13 was still pending.
The send at tick 20 failed. Tick 40 then displaced the unread picture.
Ignoring the skipped send made the test fail on tick 13. Keeping the
guard recovered all 42 selected pictures, with 600/600 source frames
playable.

On the same saved traces, run both planners in opposite orders and decode
the requested intervals. Earlier rows report the actual conservative
reads. Reanalysis must agree with direct source decodes on every missing
time, preview SHA-256 and detector box. The oracle supplies no frames
to the planner.

| Trace | Pictures restored | Earlier reads | Revised reads |
| --- | ---: | ---: | ---: |
| SD | 18 | 18 | 15 |
| SD, pause | 62 | 44 | 42 |
| SD, rate limit | 69 | 69 | 67 |
| Mixed, pause and rate limit | 152 | 136 | 121 |

SD replacement counts came from the live log. For the mixed run we
reconstructed them from the delivered and displaced lists, checked
the earlier requests exactly and used an equivalent recorded minute.
There were no skipped sends or restarts in these traces. The mixed
sums of per-camera wall times fell from 40.9 and 39.2 s to 33.7 and
33.9 s. SD wall times overlapped. Fewer archive opens are repeatable.
A fixed speedup under shared CPU load is not established.

In a fresh six-camera run with the revised consumer, pause analysis
for 12 seconds and cap the entire scheduler at 2.7 requests/s. Only
130/258 live pictures arrived. The new planner reopened 98 intervals
to recover all 128 missing pictures. The earlier rule would have
requested 111 on that trace. A separate check confirmed that the 98
intervals were exactly the ones with missing pictures. Nano recognition
went from 14 to 37 visits out of 66. All 3,600 source frames survived.
Peak verification queue wait was 15 ms, with no full queue.

### Failures and the limits of verification

| Injected fault | Observed result |
| --- | --- |
| No sample socket listener for 60 s | All 30 sends skipped, all 600 frames playable, 42 pictures recovered, 7/10 visits recognized |
| Scheduler killed before first delivery or after first picture | Two or one unreported pictures plus two skipped intervals. Reopen just windows 0, 1 and 2. All 42 pictures recovered in each trial |
| Decoder killed twice on one of two feeds | Two interrupted fragments retried, three separate reports. 60/60 intervals, 1,200/1,200 frames and 84/84 live pictures across both feeds |
| Review reader blocked on a 4 KiB pipe | Both library profiles committed 28 further fragments, allowed a truncating WAL checkpoint and retained 600/600 frames |
| Index locked during capture | Healthy peer retained 120 frames. No uncommitted footage visible. All 120 stalled frames playable after release |
| Output file capped at 250,000 bytes | Preserved the first 20 frames. Reported 2–8 s unknown |
| Muxer stalled | Worker reaped. Restored eight seconds only with source replay |
| Free space crossed the configured reserve | Three prior files unchanged, 320 frames checked, 16–20 s explicitly unknown, 160 frames after resumption |

The HEVC corruption probe found a blind spot. A bit flip in a stream
without a decoded-picture hash changed 14 of 20 output pictures with a
successful decode. Both verification paths now request checksum checking
and fatal errors. With an x265 decoded-picture MD5, the same fault was
rejected. In a separate 140-case packet test both serial and frame-threaded
software decoders rejected 110 mutations and accepted 30 unmarked HEVC
tail truncations. A post-ingest CRC protects stored bytes only. It cannot
establish that input was intact. See upstream [HEVC decoding](https://github.com/FFmpeg/FFmpeg/blob/n7.1.5/libavcodec/hevc/hevcdec.c)
and [SEI parsing](https://github.com/FFmpeg/FFmpeg/blob/n7.1.5/libavcodec/hevc/sei.c).

[All benchmarks](README.md) · [Analysis feed](../docs/analysis.md)
