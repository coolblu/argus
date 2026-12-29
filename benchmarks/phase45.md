# Phase 4.5 · Home recording, sample recovery and missed detections

**Protect the original video.** Keep recording independent of analytics.
Give every camera a first look, use native evidence to recover missed
samples and spend extra detector calls on small areas. Never infer that
a room was empty just because no alert fired.

This residential VM study exercises six independent synthetic media
inputs. It makes no claim about vendor protocols, wake-up
times, available streams or continuous coverage. A sleeping camera,
expired session or source-side gap cannot be repaired by replaying the
archive. No office inputs, private video, credentials or physical devices
were used. Nothing changes the alarm service.

The 30-minute, six-feed stress run preserved **126,000/126,000**
source frames. Live previews missed **147/5,400** two-second intervals.
Exact replay recovered every selected picture, but the preview detector
still missed **840/1,980** repeated appearances. A stronger observer
on the original pixels did much better in separate one-minute trials.
Read the [endurance results](#mixed-feed-endurance) alongside the
[harder mixed sequences](#mixed-feeds-and-new-subjects) and the
[negative controls](#what-fires-without-an-arrival).

## Decisions for the residential test

- Keep live analytics replaceable. Record the original video without
  re-encoding and verify playback independently. An exact archive review
  can rescue lost pictures. Report conflicts, missing video and overdue
  analysis explicitly.
- For a short, bounded test on the 1 TB SSD, start with the full stream,
  monitor available space and stop well before the [guard](#storage-budget).
  Keep vendor recording and alarm service active. Do not delete evidence
  on the strength of motion or a negative detector result.
- On a source that actually supports it, [test a one-second
  GOP](#does-a-faster-source-improve-the-committed-result) first. Keep
  the camera's native stream when its cadence cannot be configured.
- A 512×288 primary with two bounded native crop opportunities is a
  useful latency reference. It found 64/66 visits on SD streams and
  63/66 in the [mixed-resolution trial](#can-native-analysis-keep-up-on-the-mixed-feeds).
  A different temporal crop experiment found 48/60 people and 4/6
  vehicles on a much harder set. [Crowded footage](#do-full-frame-labels-change-the-conclusion)
  shows why a single match per visit overstates coverage. Store weak
  observations for review separately from high-priority alerts.
- Keep the recording path independent of any model, GPU or driver.
  The VM validates CPU behavior. It does not establish capacity on a
  Ryzen 5 5600X3D and RTX 5060.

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
[reduced FFmpeg profile](phase43.md). An independent stock FFmpeg process
checks the outputs. It shares the codec implementation, so it cannot rule
out common decoder bugs. Unless stated otherwise, stress runs overlap
other CPU work. CPU time, wall latency and time waiting for a keyframe
measure different things.

## A · Capture and scheduling under pressure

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

## B · Exact replay and failure recovery

`review DIR START_MS END_MS` and `review DIR --stdin` recheck the
**exact interval**. Read bounded pages without holding a cursor over
stdout, validate the stored CRC and compare equal-time copies byte by
byte. Refuse damaged, ambiguous or incomplete evidence. Decode a private
copy and match the time bounds before writing any pixels. Retain at most
two selected frame references, then emit native, packed 8-bit I420 with
the source timestamps. See the [binary protocol](../docs/analysis.md#review-an-exact-archive-interval).
The reader uses the current selector. Exact reproduction requires the
same selector build and decoding conditions.

The home benchmark derives review requests from missing windows,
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

## C · Short appearances, small subjects and dim scenes

The [second-look experiment](refine.py) spends up to two detector calls per
selected picture on changed regions. Compare nearby previews on an 80×45
grid. Two samples in the same completed fragment can help localize each
other. Exclude changes wider than the crop budget **before** ranking.
Give each region one chance before trying a different scale. Crop native
Y, U and V planes before conversion. A box must have its center inside
the proposed region. A second appearance in the same place after a gap
counts separately.

A further pass decodes sealed, just-verified test files, compares the
selected pictures byte for byte, estimates each cell's temporal median
and takes at most two additional, previously unsampled peaks per two
seconds. This costs another sequential decode and a 6,912,000-byte raw
buffer at 640×360, 10 fps. The budget applies to detector calls. Every
picture in the interval still contributes to the estimate. The offline
scorer also keeps the selected images for comparisons. It belongs outside
the recorder. The 20-frame algorithm is specific to these SD tests.

**Initial fixed comparison.** YOLO26n on native 640×360 pictures, then
YOLOX-Nano on local crops. The two rightmost detection columns are
cumulative. The last column includes all full-view and crop calls.
These results use the original archive threshold of 9 in dim scenes.

| Staged appearances | Full view | + neighboring crops | + temporal pass | Calls |
| --- | ---: | ---: | ---: | ---: |
| Six home feeds | 49/66 | 64/66 | 64/66 | 462 |
| Crowded bursts | 32/72 | 40/72 | 64/72 | 180 |
| Same bursts in dim light | 27/72 | 32/72 | 50/72 | 188 |
| Different people | 15/24 | 20/24 | 20/24 | 179 |
| Different people, dim | 12/24 | 15/24 | 15/24 | 195 |
| Simultaneous arrivals | 15/24 | 21/24 | 21/24 | 102 |
| Simultaneous arrivals, dim | 10/24 | 14/24 | 14/24 | 108 |
| VisDrone people and vehicles | 15/48 | 30/48 | 30/48 | 325 |
| Same subjects, dim | 6/48 | 12/48 | 12/48 | 330 |

Across those 14 sequences the first selection included 345/402 appearances.
With the extra pass, 402/402 appeared at a selected time with their entire
box visible and center inside an eligible region. Only 290/402 were
recognized. Exposure variants and reused people are correlated. The
aggregate is a diagnostic, never a forecast of household recall.

On the six primary streams, Nano on previews plus Nano crops also reached
64/66, with 33 triggers at empty timestamps and 61 unmatched person boxes.
The native YOLO26n combination had one and ten respectively. Running a
single detector on all 3,600 native pictures found only 41/66 with Nano
and 53/66 with YOLO26n. Scale and context mattered more than frame count.
Motion-only retention also failed the static test. Six appearances
started or ended at fragment boundaries with no movement inside a
fragment. Preserve opening pictures and evidence during quiet periods.

### Does improved sampling recover the right object?

Two further tests use cutouts from disjoint COCO validation images.
The first inserts 30 people and 30 vehicles onto three backgrounds and
repeats the 60 visits in dim light. The harder set inserts another
120 people on six other backgrounds. Visits last 1, 2, 4 or 8 pictures
at 10 fps. Their longer side targets 24–112 pixels, capped at 1.25×
the source. Luma gains range from 0.22 to 0.44, with added noise,
rain, jitter or changing exposure. These are controlled composites.
They lack the full variety of lens blur, occlusion and night lighting.

In dim windows the updated second pass estimates global gain and offset
when mean luma varies by more than five levels. It uses a four-level
difference threshold and requires five real changed cells before
ranking. Closing holes in a sparse cluster cannot manufacture support.
The table counts the 512×288 YOLO26n primary plus neighboring Nano crops
and then the two alternatives for transient regions. Each column uses
the same labels and confidence rule. Detector call counts include
primary and crop calls.

| Test | Primary only | + neighbors | + original temporal pass | + updated pass | Eligible, original → updated | Calls, original → updated |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Earlier 14 sequences | 151/402 | 240/402 | 282/402 | 282/402 | 402 → 402 | 2,103 → 2,093 |
| Cutouts in two light levels | 16/120 | 45/120 | 50/120 | 49/120 | 119 → 120 | 1,098 → 1,079 |
| Harder dim people | 19/120 | 33/120 | 48/120 | 51/120 | 81 → 101 | 638 → 584 |

The revised method covers more subjects and spends fewer calls. One
fewer cutout was recognized. Even useful motion proposals can change
the time and context a detector sees. The harder set had no extra crops
in its 110 empty intervals, down from 19. There were still 18 empty
timestamps with predictions after the full pipeline. A fragment with
a person for part of its duration can also contain empty pictures.

Changing lighting and camera movement deserve their own test. Use one
fixed opening picture per interval on three backgrounds with six noise
conditions. Under this isolated control the old temporal logic selected
42/180 empty intervals and the revision selected **43/180**. False
activations under changing gain dropped from 30 to 3. A one-pixel
camera shake increased them from 12 to 30. A stable mount matters.

### Limits of a fixed grid

A validation-only second grid uses four-pixel cells, a fit for exposure
and small shifts, a per-cell noise floor and local excess energy. Keep
the coarse proposals first and spend only the remaining slots on new
locations. This retained all 402 earlier and all 120 cutout appearances.
Eligibility rose from 101 to 117 on the harder set. Across these three
tests the extra temporal crops increased from 160 to 269. Each interval
still had at most two. Three empty intervals in the harder set acquired
a crop. A fine grid alone lost earlier crowded arrivals.

The larger grid earned **three** extra recognitions in the hard set
(51 → 54). The other two totals stayed at 282 and 49. Giving the fine
grid first choice cost two recognized arrivals on the earlier set.
Keep it out of the recorder. Recognition and temporal coverage respond
differently to higher resolution.

Another comparison used the strongest local changes even at already
sampled times. A 512×288 primary pass, peaks and neighboring changes
compete for two crop calls per analyzed picture. This can add pictures
to the two original timestamps. The same calls were graded using two
acceptance rules. Requiring 0.10 near a motion peak and 0.50 elsewhere
is an exploratory search policy. It would suppress some valid static
detections if used to decide what to alert on.

| Set | Ordinary 0.25 | Local 0.10 / elsewhere 0.50 | Empty times before → after | Unmatched before → after |
| --- | ---: | ---: | ---: | ---: |
| Earlier 14 sequences | 275/402 | 276/402 | 31 → 9 | 92 → 102 |
| Cutouts in two light levels | 61/120 | 62/120 | 0 → 0 | 11 → 18 |
| Harder dim people | 65/120 | 83/120 | 18 → 0 | 25 → 25 |
| 180 fixed opening views plus proposed crops, no labeled arrivals | — | — | 5 → 4 | 9 → 5 |

Here unmatched counts in people-only tests cover people. Empty triggers
include vehicles. Tests with both classes count empty class/timestamp
pairs. Both columns use the same duplicate suppression. Keep weak
evidence searchable separately. Preserve original confidence and avoid
automatic notifications based on these exploratory thresholds.

### Mixed feeds and new subjects

On the six original mixed feeds after replay, running a 512×288 primary
on the native images and then two scales of Nano crops recognized
43 → 61 → 63 of 66 appearances. The SD re-encode yielded 45 → 62 → 62.
A second scale does not always pay for itself.

A further mixed capture used 60 different people, three cars, three
buses and six new backgrounds. The experiment fixed the labels and crop
comparison before running inference. Each appears once in its own
five-second slot. People last 1–14 frames, vehicles two seconds.
Place cutouts directly in each output resolution. The longer side of a
person targets 32–152 native pixels, subject to a 1.5× enlargement cap.
Half the feeds have synthetic low light. The small targets on HD can
occupy only a handful of preview pixels.

- Replay verified all 4,200 source frames. The live scheduler delivered
  217 of 222 pictures in 179 of 180 intervals. The five restored pictures
  brought sampled appearances from 34 to 37 out of 66. Preview Nano found
  8/60 people both before and after recovery.
- A four-pixel grid produced 77 motion regions. Primary pictures or a
  proposal containing the target center accounted for 65/66 appearances.
  The same test using a fixed 160×90 grid across resolutions reached
  62/66. Neither made proposals during the 96 entirely empty intervals.
  A proposal can be vetoed before inference. A center match alone does
  not establish that a crop contains the whole object.
- The following comparison uses native cells, native RGB content derived
  from the video and a 512×288 primary. Up to two proposals per
  two-second interval get at most two calls each. Stop on any supported
  class in the region. The labels are consulted after selection. Relative
  CPU cost sums the calls each policy would make. It excludes grid work,
  FFmpeg, full-frame color conversion, queuing and I/O.

For a timing control, keep each interval's actual sample count but
space its pictures evenly. Sweep every common clock offset in steps of
1/30 s. At the same 222 pictures, this put **18–26 of 60** people on
screen. The adaptive times covered 31. A fixed one picture per second
covered 25–32 with 360 calls. Even five per second covered only 50–54
with 1,800 calls. These are ceilings for a perfect detector at those
times. The temporal pass spends more on image analysis precisely to
avoid paying for a full detector pass on every frame.

| Additional work | People | Vehicles | Unmatched | Extra calls | CPU seconds including 222 primary calls |
| --- | ---: | ---: | ---: | ---: | ---: |
| None | 8/60 | 2/6 | 1 | 0 | 11.00 |
| Fixed context, Nano | 37/60 | 4/6 | 5 | 75 | 14.12 |
| Adaptive context, Nano | 46/60 | 4/6 | 7 | 75 | 13.58 |
| Adaptive context, 256×256 YOLO26n | 41/60 | 4/6 | 1 | 75 | 13.31 |
| 256×256 YOLO26n then adaptive Nano | 48/60 | 4/6 | 3 | 101 | 14.42 |

Of the 12 people visible for exactly **one frame**, two appeared in live
samples and three after replay. The primary detector recognized none.
Temporal proposals covered all 12 centers. The compact crop combination
recognized nine. It recognized 18 of 24 people at most 48 pixels on the
long side and 30 of 36 larger ones. In this test, requiring two
successive positive frames would rule out those nine real matches.
Keep a single credible observation available for review.

These are comparisons on the same examples. Picking the highest score
afterward does not establish future performance. In particular, accepting
0.10 everywhere caused 27 false triggers at empty timestamps where
the 0.25 rules in the table caused none. The primary and crop trials
apply duplicate suppression at different stages from the preceding
neighbor comparison. Compare unmatched counts within each experiment.

A targeted threshold comparison on the same 256×256 then fixed-context
crop policy moved from 45/60 to 49/60 people, still 4/6 vehicles.
Changing the score only near peaks reduced empty triggers from 27 with
a global threshold of 0.10 to zero. Unmatched boxes rose from two at
0.25 to five under the local 0.10/0.50 rule.

A post-hoc test of the strongest compact combination spent 14 more
YOLO26s calls on the unresolved regions. It found one more vehicle,
no additional people, and cost about seven extra CPU seconds. Running
the larger model instead of both small crop models recognized only
43/66. In the compact test, 10 of the 14 missed appearances had a
pending crop containing the subject center. Four had no such opportunity.
An unresolved motion item can make footage easier to find. Count none
of these as a positive classification.

With the same compact policy on the six harder dim sequences, 58/120
people were recognized. Another 55 had a still-unresolved proposal
over their center at the right time. Seven had neither. A larger model
on all 76 unresolved proposals cost 33.2 more CPU seconds and raised
recognition to 60. A weak cue is valuable for retrieving clips, even
when a classifier cannot resolve it.

### What fires without an arrival?

Run the actual sampler on 12 other public backgrounds with no labeled
target, under six treatments each. These include a calm scene, exposure
changes, flicker, rain, grain and camera shake. No person or vehicle was
inserted. Each H.264 sequence lasts 20 seconds at 640×360 and 10 fps.
Compare the actual selected pictures against native review and separate
source decodes. There were 725 selected pictures in 720 intervals. Only
five intervals supplied two pictures. The full temporal scan proposed
regions in 58 intervals.

The rectangular model, alone or with neighboring and peak regions,
triggered at 12 times with 18 unmatched person boxes. All came from
one background (COCO 20553, a display of small objects). The local
0.10/0.50 rule triggered at four times, with ten unmatched boxes on two
different backgrounds under rain or shake. The controls are correlated
variants of still images. They show repeated errors on a particular view.
An hourly false-alert estimate needs longer recordings. A second detection on that
same view would not make the errors independent.

### Why the live threshold stayed put

Two more sensitive selectors kept the spatial checks but allowed
compact two-dimensional changes with just four or six changed cells and
one strong cell. Across the six difficult dim sequences, the four-cell
rule brought sampling from 59 to 70 of 120 subjects. On the six mixed
cutout sequences it moved from 112 to 119. On the extra mixed-resolution
set it moved from 37 to 46 of 66. None of these counts require recognition.

For the 26 earlier labeled SD sequences, repeat inference on the 13
whose timestamps differed under any tested selector. Compare the fixed
512×288 primary, neighboring Nano crops and dim-aware temporal pass.
The four-cell rule cost 95 extra calls, lost one previously recognized
person, gained none and added three triggers on empty pictures. The
six-cell rule cost 60 extra calls, gained none and added two triggers.
The results argue for spending extra work outside the live sampler.

## D · Detector and runtime tradeoffs

**Keep a compact detector and selective second looks in the comparison.**
There is no production model dependency. One cheap pass per available
view keeps work predictable. High-detail questions, small or unresolved
motion and independent sampling of quiet periods deserve separate
budgets. A larger detector on every picture spends most CPU on
unchanged views. A cheap pass can also be confidently wrong and prevent
a needed second look.

### Input shape and native pixels

A 16:9 image letterboxed into a square spends about 44% of the input on
padding. A shape experiment modified the static attention dimensions and
detection grid in a pinned YOLO26n ONNX graph without changing the learned
weights. It checks the old constants, validates the new graph and compares
the square adapter on 24 inputs. This is specific to that graph.

| Source | Model input W×H | Mean primary CPU µs | Primary visits | With two-region crops | Empty times | Unmatched people |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| Native SD | 640×640 | 129,263 | 49/66 | 64/66 | 1 | 10 |
| Native SD | 640×384 | 82,706 | 48/66 | 64/66 | 1 | 9 |
| Native SD | 512×288 | 47,294 | 45/66 | 64/66 | 1 | 14 |
| Native SD | 800×448 | 107,523 | 49/66 | 64/66 | 1 | 5 |
| Preview | 512×288 | 45,801 | 31/66 | 63/66 | 1 | 6 |

These are single-threaded ONNX Runtime CPU experiments on the same 258
selected pictures. The CPU column excludes second looks. Processing native
SD at 512×288 cut primary time by 63% versus the square input. The same
number of visits after crops hides fewer first-pass matches and more
unmatched boxes. Always record the source resolution and coordinate mapping.

### Unstaged clips

Six [Intel IoT public videos](https://github.com/intel-iot-devkit/sample-videos)
([CC BY 4.0](https://creativecommons.org/licenses/by/4.0/)) were trimmed,
converted to SD H.264 and recorded. The initial set contains car,
people, person-bicycle-car and one-by-one-person (268 seconds total).
An overhead vehicle went unrecognized with YOLO26n, prompting a larger
model comparison. Store-aisle and worker-zone (138 seconds total) were
then annotated and the labels and scoring rule frozen before running the
comparison on those videos. The validation bundle includes hashes,
time anchors and hand-marked boxes. No videos are distributed.

- A visit is a distinct annotated track. Each track in each occupied
  two-second window is a separate coverage opportunity. One visit can
  dominate many windows. Boxes are approximate and labeled at the union
  of the proposed times. Thin slivers and uncertain transitions are
  excluded. A visit missed by every proposal could evade this accounting.
- The selective policy starts with the 512×288 model on primary times,
  then uses YOLO26s at extra times and at unrecognized members of active
  pairs. Merge overlapping boxes of the same class. The larger-only
  comparison runs YOLO26s at every candidate time. Both see native SD.
- CPU seconds sum the measured calls that would be needed by each
  policy. Identical calls were computed once. Decode, queues and review
  are separate. These tests measure recognition after replay.

| Videos / policy | Calls | Visits | Track windows | Boxes | Unmatched | Triggers on clear views | CPU s |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Initial, square YOLO26n primary | 212 | 22/23 | 94/111 | 148/265 | 3 | 0/50 | 32.03 |
| Initial, selective | 346 | 23/23 | 106/111 | 255/265 | 10 | 0/50 | 69.65 |
| Initial, larger on all | 306 | 23/23 | 105/111 | 257/265 | 8 | 0/50 | 135.85 |
| Later, square YOLO26n primary | 131 | 12/12 | 142/149 | 270/539 | 42 | 3/8 | 17.28 |
| Later, selective | 242 | 12/12 | 147/149 | 513/539 | 49 | 3/8 | 55.29 |
| Later, larger on all | 226 | 12/12 | 148/149 | 518/539 | 22 | 0/8 | 101.73 |

Three empty-view activations on the later selective run came from the
same camera. Eight clear views cannot estimate a household false-alert
rate. The initial result guided the experiment. Even the later 12 visits
are few and correlated. Never pool them with repeated synthetic passes
to advertise a recall percentage.

On separate COCO validation stills, exclude crowds in the classes under
test and restrict licenses and image IDs before running the models. Of
645 even-ID images, 76 have mean gray level at most 85. On these 76,
native YOLO26n matched 87/122 people and 14/25 vehicles. Grayscale gain
across the whole picture reduced the person count to 80. Extra unmatched
boxes rose from 13 to 15. Global brightening is a poor default.

### Do full-frame labels change the conclusion?

Yes. A single successful sighting is a weak test of sustained coverage.
Use the [OpenCV pedestrian sample](https://github.com/opencv/opencv/blob/4.x/samples/data/vtest.avi)
with [public PETS S2L1 tracking labels](https://github.com/M0nt31r1nh0/Pedestrian-Tracking-PETS2009/blob/778a674ffa9fed3c70e5c88738a690de7d5dd9d4/PETS-S2L1/gt/gt.txt)
from a community mirror. Check the clip and annotation hashes, inspect
alignment on nine frames and score all 795 original frames at 10 fps.
Scale 768×576 to 480×360 and center it on a 640×360 canvas. Five copies
of the last frame close the final GOP but do not count in the grade.
Repeat with luma scaled by 0.34 plus 10 and neutral chroma. This is a
dimming test on the same video.

There are 4,476 marked person boxes, 19 track IDs, 21 uninterrupted
appearances and 240 occupied (track, two-second window) pairs. A gap in
the labels ends a run. Match people one to one, in descending confidence
order. Exclude leftover detections overlapping one of 174 ignored boxes
at the target IoU. Unmatched predictions can include real, unannotated
people. Every window counts even if the sampler never looked at it.

**All 22 policies found all 21 appearances** in each lighting version,
even at IoU 0.60. Their worst gaps tell a different story. A gap is the
longest consecutive sequence of marked frames of one person without a
matching box. It includes unsampled frames and possible occlusions.
The table uses IoU 0.50. The extra times come from temporal regions,
with the detector applied to the entire SD picture at those times.

| Source clip, policy | Calls | Occupied windows matched / 240 | Boxes matched / marked at evaluated times | Unmatched boxes | Worst gap s | Model CPU s |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 512×288 YOLO26n, selected | 80 | 218 | 394/449 | 66 | 11.4 | 5.0 |
| Same, with extra times | 140 | 231 | 700/802 | 114 | 11.4 | 8.9 |
| Nano, with extra times | 140 | 235 | 732/802 | 368 | 3.4 | 4.8 |
| YOLO26s, with extra times | 140 | 236 | 740/802 | 104 | 7.0 | 66.5 |
| 512×288 YOLO26n, every frame | 795 | 236 | 3,850/4,476 | 627 | 6.4 | 46.5 |
| YOLO26s, every frame | 795 | 238 | 4,077/4,476 | 664 | 6.0 | 396.8 |

In the dim version the first two rows matched 219 and 227 windows.
Both had a 14-second gap. The final row matched 238 windows and 4,059
boxes, with a 6.1-second gap. Even continuous inference missed people.
Running the rectangular detector at two fps across all five possible
clock origins matched 226–232 windows on the source. At one fps, across
all ten offsets, the range was 216–227. No source video was changed for
these timing comparisons.

An exploratory combination gave all policies identical per-class
duplicate suppression at IoU above 0.55. On the 140 source pictures,
using either YOLO26s or Nano found 238 windows with 322 unmatched boxes.
Requiring both to agree at IoU 0.50 found 233 with 61 unmatched boxes.
YOLO26s alone found 236 with 60 after the same suppression. Score
thresholds and model agreement should remain visible to the reviewer.
This is one crowded clip. Neither model agreement nor motion alone
establishes that unseen time was empty.

### Can an extra detector close the longest gaps?

Preserve every rectangular primary person detection after duplicate
suppression. Add only actual Nano observations at the same selected and
extra times. A box overlapping an already accepted person above IoU
0.55 is redundant. Compare three extra conditions. A coincident box
requires even a weak rectangular candidate (at least 0.10) at the same
time. A neighboring confirmation requires a primary or Nano observation
at another selected time within 500 ms in either direction. Both use
IoU of at least 0.30 for support. This offline check may look ahead.
After the first comparisons we also tried rejecting pairs where either
center lay inside the other box. These tests infer no intermediate boxes.

Recreate the 72 no-arrival controls, check each encoded stream hash and
use its logged primary times. The same transient scan as the PETS
experiment gives **1,006 full-view times** including primary pictures.
This differs from the earlier crop experiment. Count times with a person
detection, including repeated activations on the same background.

| Added observations | Original / dim windows matched of 240 | Original / dim longest gap s | Original / dim unmatched boxes | Activations on controls / affected backgrounds |
| --- | ---: | ---: | ---: | ---: |
| None | 231 / 227 | 11.4 / 14.0 | 54 / 59 | 17 / 1 |
| All remaining | 238 / 233 | 3.4 / 5.9 | 292 / 107 | 115 / 6 |
| Require coincident box | 234 / 231 | 9.6 / 11.4 | 145 / 102 | 53 / 1 |
| Require neighbor | 237 / 229 | 3.4 / 11.7 | 261 / 84 | 39 / 2 |
| Reject nested centers | 238 / 233 | 3.4 / 5.9 | 232 / 67 | 115 / 6 |
| Reject nested centers and require neighbor | 237 / 229 | 3.4 / 11.7 | 215 / 62 | 39 / 2 |

All six rules still found all 21 appearances in each view. Combined
model CPU cost on the original grew from 8.9 to 13.7 s. Supplemental
observations can be valuable for finding a clip. Even two corroborating
pictures can repeat a false detection. Neither the single crowded
example nor the 12 backgrounds establish a household alert rate.

### Precision, batch size and target hardware

- On 80 COCO128 images with 171 person boxes, FP32 YOLOX-Nano matched
  103 in the original views and 62 after synthetic dimming. CPU FP16
  conversion gave 103 and 63. All-layer static INT8 with a separate
  48-image calibration set gave **25 and 3**. Quantizing later convolutions
  only gave 100 and 61. Median original-view wall times were 20,950,
  20,614, 26,545 and 22,928 µs respectively. The CPU can promote half
  operations. Reject this conversion. TensorRT still needs a separate
  precision benchmark.
- CPU batches of 1, 2, 3 and 6 matched the individual outputs within the
  stated numerical tolerances. A six-picture batch took over 130 ms in
  both trials. The CPU measurements do not justify waiting for six
  arrivals. A GPU batch must have a measured maximum wait and must
  preserve per-camera deadlines.
- On the six SD inputs, ONNX Runtime and OpenVINO produced the same visit
  counts for the preview-plus-multiscale comparison with Nano (64) or
  square YOLO26n (63). OpenVINO still reported AVX-512 kernels with an
  AVX2 hint. Only the Rust target was explicitly compiled for Zen 3.
  EPYC measurements cannot predict the Ryzen 5 5600X3D's latency.
- Treat the 5600X3D as six cores, twelve threads, **no integrated GPU**.
  No Intel Quick Sync or AMD integrated decode budget. The RTX 5060 has
  8 GiB for all models, decoder surfaces, runtime buffers and display.
  Static FP32 initializer / estimated peak live graph tensors in MiB
  were 3.45 / 7.92 for Nano, 9.25 / 6.75 for rectangular YOLO26n,
  9.35 / 18.75 for square YOLO26n, 36.39 / 37.50 for YOLO26s and
  78 / 75 for YOLO26m. These exclude allocator and engine workspaces,
  CUDA context, tactics, other applications and copies. There was no
  NVIDIA device in the VM. No CUDA, NVDEC, TensorRT, VRAM or wall-power
  result is implied.
- See [model provenance and terms](vision.md). YOLOX code is Apache-2.0.
  Ultralytics publishes AGPL-3.0 and commercial options. Check the actual
  weights, modifications and distribution separately. No weights,
  production inference library, license or vendor credential is added.

## E · Latency under live load

### First separate the clocks

A live sample is available after fragment decoding. A committed review
waits for verification and publication, then reads and decodes the
fragment again. Neither timing includes sensor exposure, camera buffering,
cloud signaling, WAN transit or phone delivery. The test source is a paced
local Unix socket. Delays below use the **actual end of the write of the
first picture of a visit** through completion of the first matching
analysis. The denominator for a deadline is **all 66** visits. Quantiles
only describe matches. A clock based on the selected picture alone
would omit waiting for that picture to appear.

In a separate lighter-load three-minute SD run all 10,800 frames and
540 intervals survived. The live path delivered 773/774 selected
pictures over all 540 intervals. All 198 visits were represented. Nano
recognized 111 before and after recovering one lost picture. Picture
write to prediction took 2,297 / 3,053 ms at p50 / p95. Recording workers
peaked at 57.9 MiB PSS. The slowest verification waited 23 ms to start
and the worst close-to-publication time was 1,464 ms. These maxima can
come from different fragments.

### How much does the source GOP matter?

Generate independent H.264 encodes from the same original frames and
keep them unchanged through recording. A shorter group of pictures
(GOP) permits earlier fragment closure here. It costs more keyframes,
index commits, selections and detector calls. This experiment changes
the source encoder. It does not assume a homeowner can change these
settings on cloud or battery cameras. The test still checks the original
stream against individual fragments and full-file playback.

| GOP | MP4 MB | Pictures selected | Live intervals missed under load / lighter load | Nano hits under load / lighter load | Hits by 2 s under load / lighter load | Lighter p50 / p95 ms |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 2 s | 66.61 | 258 | 0 / 0 of 180 | 37 / 37 | 26 / 35 | 1,430 / 1,970 |
| 1 s | 71.44 | 455 | 35 / 0 of 360 | 31 / 37 | 27 / 37 | 875 / 1,390 |
| 0.5 s | 80.14 | 821 | 256 / 0 of 720 | 21 / 39 | 19 / 39 | 641 / 1,179 |

Each run verified 3,600/3,600 frames without filling a recorder queue.
All 66 visits had a selected time at every GOP. Under load the shortest
GOP lost 343 of the selected pictures on the live analytics path.
With lighter load it triggered on 130 empty times versus 32 at two
seconds. This preview-only comparison mixes opportunities, compression
and CPU load, and uses a weak model. A faster negative answer still
cannot certify a quiet room.

### Processing every committed interval

Start a separate low-priority observer on one or two logical CPUs.
Each worker owns one session per assigned camera. Poll verified records
at 20 ms intervals and schedule intervals in turn. The notification
only wakes the reader. Each read must pass the actual archive checks,
including verification before pixel output. Compare its decoded bytes
with the original input separately. A detector failure cannot veto a
recording. The temporary observer retains a full log of results and
timestamps for grading. It is a benchmark, unsuitable as a persistent
queue.

Use the native SD picture with each primary, then YOLOX-Nano on up to
two nearby changed regions per picture. There is no full temporal pass
in these live times. A second worker splits the cameras three apiece,
with separate model instances. CPU seconds sum observer and reaped child
usage during analysis. Peak observer PSS sums sampled process group
peaks for the two-worker configuration. These may occur at different
times. Neither quantity includes the separate playback oracle.

| 2 s GOP, primary and observer | Visits found | By 2 s | Visit p50 / p95 ms | Empty times | Analysis CPU s | Analysis PSS MiB |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 512×288 YOLO26n, one worker | 64/66 | 47 | 1,570 / 2,534 | 1 | 33.4 | 161.5 |
| Same with CPU contention | 64/66 | 18 | 2,457 / 5,083 | 1 | 30.9 | 137.3 |
| Same with 12 s observer pause | 64/66 | 30 | 2,210 / 12,248 | 1 | 32.4 | 161.9 |
| 512×288 YOLO26n, two workers | 64/66 | 46 | 1,628 / 2,645 | 1 | 38.1 | 278.5 |
| 640×640 YOLO26n, one worker | 64/66 | 41 | 1,771 / 2,834 | 1 | 47.8 | 185.3 |
| Nano on native images, one worker | 64/66 | 44 | 1,603 / 2,466 | 40 | 33.6 | 93.2 |

All six trials verified 3,600 frames each with zero full queues. Recorder
workers peaked at 48.9–50.2 MiB. The rectangular and Nano combinations
made 458 detector calls and the square model combination 451. Native
Nano saved memory but generated many more empty triggers. In these
runs the rectangular model used about 30% less analysis CPU than the
square model. The latter had ten unmatched person boxes versus 14.

The pause began around 20 s. At most 37 verified intervals waited for
analysis, and it took another 10.86 s after resuming to clear the visible
backlog. Replay restores evidence for later searches. Late alerts stay late.
The 2 s results also show that keeping a second model instance resident
has a memory cost even when extra worker capacity does not improve the
deadline count. A production background queue would need explicit oldest
pending time, storage bounds and catch-up rate.

In the lighter-load single-worker rectangular case, median time spent
inside one analysis interval was 41,197 µs reading and rechecking the
archive, 65,594 µs preparing pictures and running the primary model, and
23,106 µs in refinement and bookkeeping. The median components need not
sum to the median total. Post-publication lag at p50 / p95 was 205 / 459
ms, rising to 1,100 / 3,949 ms under contention. This includes waiting
for other committed work from the time the observer saw publication.
Spending more CPU on inference when a camera is behind can worsen alert
latency even if every available picture is eventually analyzed.

Both misses on the one-worker rectangular run came from the dim
short-visit stream. We inspected the **actual proposals** on that
stream after grading. This post-hoc check explains failures. It is
ineligible for tuning or estimating recall.

- At 24.3 s a person measuring about 14.5×23.4 pixels appeared for two
  frames. Tick 243 was selected. The motion region covered the target
  center. The native primary and both crop sizes produced no accepted
  person box at or above the detector output floor of 0.10.
- At 47.8 s an 18.7×29.9-pixel person appeared for four frames. Ticks
  478 and 480 were selected. At 478 the two crops scored 0.185 and 0.128
  with IoUs of 0.532 and 0.583. Both are geometrically correct and
  below the alert threshold. Neither sample yielded an alert. Trying
  a narrower 112-pixel crop on the same proposals helped neither visit.

Opening the right clip and classifying it are different requirements.
Make weak evidence and unresolved motion searchable with the timestamp,
camera and original video. Keep the numeric score and its provenance.
A broader weak-score search should never page the household by default.

### Does a faster source improve the committed result?

Repeat the two-worker rectangular observer on the three different
source encodes. Run 2, 1, 0.5 seconds, then reverse the order. Each cell
with two values shows the first and second run on that encode. The
analysis time is CPU time summed across both workers. A deadline match
requires completion within two seconds of the start of the appearance.

| Source GOP | Detector calls per run | By 2 s, out of 66 | p50 ms | p95 ms | Analysis CPU s | Max close to verified ms |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 2 s | 458 | 46 / 43 | 1,496 / 1,536 | 2,506 / 2,430 | 38.0 / 36.1 | 443 / 367 |
| 1 s | 728 | 64 / 63 | 1,006 / 1,033 | 1,612 / 1,622 | 48.4 / 53.4 | 315 / 268 |
| 0.5 s | 1,155 | 64 / 64 | 738 / 823 | 938 / 1,411 | 68.9 / 77.7 | 371 / 1,154 |

Every run verified all 3,600 source pictures. No recorder queue filled.
All six runs recognized the same 64 of 66 visits. The respective
numbers of unmatched person boxes were 14, 20 and 23 per run as the
GOP shortened. No additional subject was recognized. In the second
half-second run each worker accumulated up to 17 observed pending
intervals. The slower observer finished about 3.5 s after seeing the
last commit. The last staged arrival ended well before the end of the
minute. An event-only timing summary can hide a growing backlog.

**For a configurable wired source, try one second first.** In this
six-SD-feed test it captured nearly all the deadline benefit, with
about 7% more video bytes and 10% more accounted block output than
two seconds. It used about 37% more observer CPU across the two trials.
The half-second option nearly doubled observer CPU compared with two
seconds. It produced 20% more video bytes and 29% more output. Keep
the original encoded stream when the source cadence is fixed. Measure
native keyframe gaps, arrival jitter and camera wake time before setting
a live service target. A user-visible alert also needs delivery time.

### Can native analysis keep up on the mixed feeds?

Use the same one-minute inputs as the labeled endurance trial.
Stagger six feeds, keep the live preview consumer, record and scrub
in parallel. Start with no extra observer, then two, then one.
Each additional worker gets its own virtual CPU affinity and a lower
scheduling priority than recording. The initial trials cover each setting once.
CPU contention changes over time. Compare outcomes and visible backlogs
without treating small timing differences as stable speedups.

Each native observer reopens every assigned two-second interval as
it becomes available. It runs the 512×288 YOLO26n primary and up to
two YOLOX-Nano crops per selected picture. Only the previous preview
and the pictures in the current interval may guide the crops. This
costs another decode. No labels or source timestamps from the expected
results guide inference. Afterward, compare the selected times,
full-resolution SHA-256 digests, crop counts and recognition outcomes
with the source and the offline trial.

The preview-only control matched 4,200/4,200 frames on playback.
It received all 258 selected previews across 180 intervals and
recognized 38/66 visits. Recorder workers peaked at 64.1 MiB PSS.
No queue filled. The maximum time from close to verification was
625 ms. For the added observers, publication to result starts when
the worker noticed the completed interval, with a polling period of
20 ms. It ends after the worker processes all its pictures.

**One worker spent a median 166,798 µs per interval reading and
rechecking video** and 76,512 µs on the remaining work including
hashing, conversion and inference. The two workers separately spent
171,610 and 174,651 µs reading, then 80,190 and 84,669 µs on the
remaining work. These measurements include the effects of other
runnable processes. They motivate testing a different path for
fresh observations.

### Can a live observer reuse the verified pictures?

**Disposable Linux build only.** Keep the actual source bytes, archive
verification, CRC, SQLite publication, independent replay and live
preview checks. When the sampler chooses a picture, move its decoded
frame reference into a pair of temporary slots. Pack the selected pixels
into an anonymous Linux memory file, seal against changes and resizing,
and pass a descriptor in one nonblocking Unix datagram. Only then return
the verification result to the recorder. This charges handoff time to
verification. The worker never waits for the reader to take delivery.
A delayed consumer can leave at most two **unacknowledged intervals** per camera.
When both are pending, skip the extra work and explicitly report the
lost opportunity. Each observer waits for the corresponding published
interval and checks its start, end, dimensions, byte count, seals and
picture times. Close the descriptor before acknowledging receipt.
The normal archive reader is disabled for this timed analysis arm.
A failed transfer cannot be silently filled by another path.

The sealed pictures are still provisional until publication. The
test uses unique, synchronized source clocks and private sockets.
An actual service would also need a trusted consumer, immutable
record identity and generation, cleanup on reconnect, explicit
memory accounting, drop telemetry and protection against stale or
conflicting copies. An untrusted consumer could retain descriptors
after acknowledgment. Sealing prevents writes. The reader can still copy the contents.

**An early version failed.** It replied before handing off the
pictures. One run completed, then a two-observer trial failed its
notification-order assertion after capture and playback checks. The
original camera logs were temporary, so that assertion alone cannot
identify the precise cause. Keep both early trials out of the paired
timings.

Two controlled tests show why the ordering matters. Use the first
two seconds of a Full HD input and the actual experimental decoder.

- With a short delay after each child write, a single diagnostic
  line took nine separate writes. A publication line from the harness
  could appear between them. The observer rejected the sequence.
  Emit the diagnostic in one write, before returning the result.
  With the same deliberate delays the observer read all 30 test notices.
  These were simulated notices with one actual handoff.
- Kill the private child immediately after its parent receives the
  successful result, as the parent is allowed to do at shutdown.
  The first version delivered **0/5** final packets. The revised version
  delivered **5/5**. The shipping preview already sends before replying.
  This bug affected the disposable native experiment.

A separate 16-second four-feed fault run stopped one observer, closed
another, paused and resumed a third, and omitted the fourth. The stalled
reader received two intervals before its six subsequent opportunities
were marked busy. The closed one received one and caused seven send
errors. The delayed one skipped one interval and received the last
five. The archive preserved all **720/720 frames** and returned all 64
selected pictures. All 20 handed-off pictures matched a fresh archive
read byte for byte. None of the unsent pictures earned a live result.

**Paired trials with the revised ordering.** Compare the two original
archive-read runs with four handoff runs and then two more read runs.
Use the same feeds, pacing, stock playback oracle and detector policy.
For each worker count the order is read, handoff, handoff, read.
Every cell with two results lists them in time order for that setting.
The early notification failure and the preview-only control are excluded.

Each of the eight runs matched 4,200/4,200 frames on playback across
180 individual fragments and 18 MP4 files. No recorder queue filled.
All eight analyzed the same 258 selected native pictures, made 241
extra crop calls, found **63 of 66** visits, triggered on three empty
times and produced 16 unmatched person boxes. The same three dim
visits were missed each time.

| Source | Workers | By 2 s, out of 66 | Visit p50 ms | Visit p95 ms | After publication p95 ms | Observer CPU s | Recorder CPU s |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Read | 1 | 25 / 3 | 2,182 / 7,245 | 3,177 / 9,395 | 1,259 / 7,623 | 53.9 / 62.7 | 42.8 / 53.8 |
| Handoff | 1 | 42 / 39 | 1,715 / 1,598 | 2,644 / 2,492 | 330 / 330 | 24.0 / 22.6 | 49.0 / 47.7 |
| Read | 2 | 32 / 32 | 1,897 / 1,998 | 2,973 / 3,010 | 721 / 876 | 62.2 / 64.6 | 46.0 / 47.4 |
| Handoff | 2 | 41 / 40 | 1,742 / 1,626 | 2,944 / 2,599 | 346 / 276 | 29.6 / 29.0 | 52.3 / 52.9 |

| Source | Workers | Recorder PSS MiB | Observer PSS MiB | Worst queue ms | Worst close to verified ms | Live previews out of 258 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Read | 1 | 68.8 / 75.8 | 152.5 / 152.3 | 12 / 40 | 885 / 1,029 | 258 / 258 |
| Handoff | 1 | 74.9 / 79.5 | 137.3 / 137.5 | 3 / 3 | 851 / 995 | 258 / 258 |
| Read | 2 | 64.6 / 67.9 | 280.5 / 280.9 | 3 / 17 | 805 / 856 | 258 / 258 |
| Handoff | 2 | 75.0 / 79.6 | 263.6 / 263.8 | 3 / 9 | 866 / 827 | 258 / 258 |

The observer's per-worker median time to obtain the native pictures
was **166,798–181,208 µs** with an archive read
and **2,320–3,365 µs** with a handoff.
The latter includes checking and reading the file descriptor. It
excludes the sender's work, which is counted in recorder CPU. Across
both repetitions, total measured recorder and native observer CPU
changed as follows.

- 1 observer over two minutes, 213.1 → 143.4 CPU seconds (-32.7%).
- 2 observers over two minutes, 220.2 → 163.8 CPU seconds (-25.6%).

These totals exclude the separate preview consumer, test source and
independent playback checks. Across 720 handoffs, packing, sealing
and sending the pictures took a median of 1,184 µs,
p95 of 5,522 µs and maximum of 34,634 µs. These measurements
include OS scheduling. Peak PSS excludes anonymous file pages held
only by descriptors. One minute transferred 416.10 decimal MB of
uncompressed pixels. At that rate a persistent copy would add about
599 GB/day. Do not use the test SSD as an image queue.

With a cooperating receiver, two outstanding pairs per source at
these six resolutions can account for up to 36.9 MiB of file payload.
Allow additional memory for decoder references, allocated pages,
buffers and the observer's own working set. Anonymous memory is
neither durable nor proof against swapping.

**For the handoff, start the next comparison with one observer.** The two handoff trials with one worker reached 42 and 39
of 66 within two seconds. Two workers reached 41 and 40. Both totals
are 81/132 on repeats of the same visits. The second worker added
about 126 MiB of observer PSS without a repeatable improvement in that
deadline. All four handoff runs peaked between 74.9 and 79.6 MiB of
recorder PSS. The reader's smaller working set does not make the
memory-file transfer free.

The same advice would be unsafe for synchronous archive rechecks.
The second single-reader trial had **23** intervals waiting. It
took 6.64 s after observing the last publication to finish the work.
The worker spent 62.7 CPU seconds on one minute of input. It still
matched 63 visits, but only three within two seconds. Every preview
interval was delivered in this run. CPU availability and scheduling
vary on the VM. This pair does not predict the frequency of backlogs.
Measure pending age and deadline misses under competing loads.

The handoff is a candidate for further isolation work. It is absent
from the repository recorder. Keep the indexed reader for historical
review. Establish identity and publication semantics before a service
could use a transient copy. Exercise memory pressure, worker exit,
slow storage and hardware surface ownership on Debian. A stalled
consumer must remain unable to block recording. Even a perfect handoff
cannot make the camera send an earlier keyframe.

### What actually takes microseconds?

These comparisons compiled the 4.4 and 4.5 Rust functions and alternated
old, new, new, old on one virtual CPU. The motion input repeats an
unchanged image so the grid cannot stop early after two strong changes.
Each run exercises 4,500 pictures per resolution. Values are median batch
means in wall µs. Packing uses two runs of 1,500 calls per width and
checks the packed data against the earlier implementation. These
numbers include neither a decoder nor the rest of an inference pipeline.

| Input width | Motion, generic x86-64 | Motion, Zen 3 build | Preview packing, Zen 3 build |
| --- | ---: | ---: | ---: |
| 640 | 56.4 → 35.3 | 26.9 → 54.6 | 54.9 → 23.0 |
| 1,280 | 71.4 → 68.0 | 24.6 → 65.4 | 55.8 → 38.0 |
| 1,920 | 63.8 → 88.7 | 25.1 → 66.2 | 134.8 → 27.0 |

Packing also preserved checksums at widths 160, 320 and 848. The
coverage change has a real cost. Across all widths the motion kernel's
mean CPU time rose from 32.8 to 81.7 µs per input picture with Zen 3
code generation. At 70 pictures/s even that latter figure corresponds
to about 5.7 ms of CPU per second, below 1% of one core on this
microbenchmark. Keep the extra spatial coverage. An attempted shortcut
to omit the generic column table at three common widths had no
consistent benefit. Mean CPU was 77.9 vs 77.5 µs with Zen 3 code
generation and 80.0 vs 97.4 µs on generic x86-64. The trials do not
justify another special case.

For detectors with an objectness term, prune cells below 0.10 before
multiplying all class scores. Probabilities cannot increase objectness.
Carry the original grid indices through the remaining work. Feed the
same real network output to the earlier and revised adapters and check
input and output arrays exactly. Median wall µs including preprocessing
and postprocessing, excluding inference, changed as follows.

| Detector | Images | Before | After |
| --- | ---: | ---: | ---: |
| YOLOX-Nano | 224 | 2,961 | 2,023 |
| YOLOX-Tiny | 24 | 2,816 | 1,933 |
| YOLOX-S | 24 | 5,045 | 3,030 |
| YOLOv5n | 24 | 10,426 | 11,626 |
| YOLO26n control | 24 | 3,203 | 2,489 |

On Nano, the median number of candidate cells fell from 3,549 to
about 110 before the class-score work. The unchanged YOLO26n path also
moved in this timing comparison. Treat timing differences on 24 images
with caution. Separate comparisons under load also showed lower median
cost for the three YOLOX adapters and no clear improvement on YOLOv5n.
These experiments validate the scored fixtures. Recheck the probability
assumption for each new export.

### Cutting the cost of a temporal revisit

The four-pixel-cell **offline experiment** works on cached luma grids
from 180 two-second windows of the additional six mixed sequences.
A single thread estimates the temporal background, fits brightness and
small spatial changes from the background and its gradients, estimates
a noise floor and sums residual energy over a 5×5 neighborhood. Keep
only the comparator pairs of a Batcher sorting network that affect the
requested rank. Combine absolute value, rounding and clipping, and
subtract the noise floor with unsigned saturation.

| Source | Grid | Frames per window | Median CPU µs before / after rank and residual changes | Extra high-water RSS MiB before / after grouped conversion |
| --- | --- | ---: | ---: | ---: |
| SD H.264 | 160×90 | 20 | 6,824 / 3,129 | 6.14 / 4.03 |
| HD HEVC | 320×180 | 30 | 40,893 / 18,006 | 29.32 / 12.64 |
| Full HD H.264 | 480×270 | 20 | 65,781 / 26,815 | 44.11 / 19.83 |

The first timing comparison alternated order and cut thread CPU from
8.233 to 4.201 seconds across the 180 windows. In a second comparison,
computing residuals in groups of four frames with OpenCV's saturated
conversion cut the median from 16,526 to 13,234 µs. All evaluated
heat maps matched byte for byte, including the selected regions. This
is a finite corpus check for floating-point calculations. It cannot
prove equivalence across all kernels, architectures or borderline cases.

Memory results compare the original to grouped conversion in isolated
processes. Each table entry is the median of four trials, measuring
process high-water RSS above the starting RSS after loading the grid.
Both comparisons exclude frame decode, resizing, input video buffers,
I/O, model weights and inference. These kernels remain experiments
outside the recorder. Do not add their memory savings to live recorder PSS.

### Where does verification spend time?

Instrument a disposable release build and keep the same verification
and error checks. Compare the existing single-threaded decoder with
FFmpeg frame threading. The isolated sessions below used up to three
logical CPUs and the reduced FFmpeg build. No other Argus trial was
started alongside this comparison. Values include the time to open
the format, open a decoder and check the complete two-second interval.
They exclude the initial index lookup, checksum and private copy. The
CPU column includes those steps and session startup.

| Isolated two-second review | Serial median µs | Two threads median µs | Serial / two threads mean CPU µs per request |
| --- | ---: | ---: | ---: |
| Generated SD H.264 | 22,118 | 23,038 | 25,918 / 35,663 |
| Generated Full HD H.264 | 155,456 | 113,147 | 175,779 / 201,960 |
| Generated HD HEVC | 153,396 | 134,249 | 172,285 / 209,599 |
| Labeled camera 1, Full HD H.264 | 142,435 | 123,138 | 154,604 / 204,968 |
| Labeled camera 5, HD HEVC | 388,152 | 269,134 | 408,593 / 470,844 |
| Five long-queue fragments from camera 5 | 418,423 | 235,084 | 424,761 / 416,051 |

For generated streams, repeat the first fragment 11 times in each
of two sessions per mode, reversing order on the second pass.
Discard the first wall time from each session. Neither two slice
threads nor three frame threads beat the best median in any of the
three formats. For the mixed feeds, replay the first 30 fragments of
each input plus the five long waits separately. Run serial, two,
two, serial. Compare every returned interval and file offset against a
separate coverage request. The last row uses only ten times per mode
and five distinct fragments.

The expensive step on the delayed fragments was decoding. Median
serial time was 417,145 µs there, compared with 1,153 µs opening
the container and 274 µs opening the decoder. Removing an index
query could never save most of that time. Those five inputs were
chosen for their long waits. A faster isolated replay does not
establish how often capture would miss deadlines.

**Six simultaneous sources change the decision.** Run the three
generated profiles twice each, stagger starts, verify during capture
and recheck all stored footage. Repeat the 48-second trial in the
same serial, two, two, serial order. Each run verified 3,360 frames
and 144 two-second fragments, without a full recorder queue. There
was no model in this comparison. Each row pools 96 observations.
The p95 uses the 92nd ordered measurement. Timings are in µs.

| Threads and input | Median queue | Median copy and CRC | Median decoder | Median commit | Median close to verified | p95 close to verified |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| One, SD H.264 | 60 | 214 | 31,055 | 1,352 | 33,065 | 67,675 |
| Two, SD H.264 | 59 | 281 | 38,461 | 1,425 | 39,878 | 133,123 |
| One, Full HD H.264 | 61 | 946 | 179,316 | 1,487 | 184,084 | 275,572 |
| Two, Full HD H.264 | 60 | 1,105 | 143,389 | 1,760 | 149,722 | 247,533 |
| One, HD HEVC | 61 | 441 | 166,871 | 1,339 | 170,309 | 294,125 |
| Two, HD HEVC | 68 | 691 | 150,932 | 1,431 | 156,338 | 328,775 |

The decoder column includes format and codec setup. Measured worker
CPU rose **46%** across the pair, from 45.90 to 67.12 CPU seconds.
Peak recorder process-group PSS rose from 59.5–61.6 to 70.3–73.7 MiB.
Worst close-to-verified latency was 422 and 401 ms in serial trials
and 370 and 548 ms with two threads. Two trials per mode cannot
characterize a rare tail. Keep one decoder thread per camera. Parallel
HD verification merits a separate test under the actual CPU budget,
especially for expensive HEVC, before spending CPU that analytics
also needs. No extra threads or verification shortcuts were shipped.

### Index lookup and full playback are different operations

Capture four seconds per generated profile, check the archive, pin
the client and its subprocesses to one virtual CPU and request the
first two seconds. Use seven separate process launches and the next
20 requests after opening a session. Check the reply, interval and
session framing. The medians below include the round trip in µs.
Separate launches still benefit from the operating system's page cache.

| FFmpeg and input | Coverage, new process | Coverage, warm | Verify, new process | Verify, warm |
| --- | ---: | ---: | ---: | ---: |
| Stock, SD | 39,219 | 25 | 117,332 | 24,081 |
| Stock, Full HD | 45,910 | 89 | 264,824 | 190,622 |
| Stock, HEVC | 52,115 | 51 | 329,114 | 178,584 |
| Reduced, SD | 7,024 | 24 | 40,584 | 26,608 |
| Reduced, Full HD | 5,230 | 88 | 210,109 | 173,434 |
| Reduced, HEVC | 5,957 | 51 | 212,562 | 157,915 |

Reuse a session for repeated requests. The reduced build mainly
helps process startup. Cheap coverage queries can locate footage,
but only verification rechecks its stored contents and decoding.
Do not replace playback checks with index lookups. In particular,
neither the 24 µs lookup nor the 27 µs preview packing time measures
how long it takes to confirm a two-second video fragment.

## F · Endurance and the 1 TB test SSD

### Mixed-feed endurance

The first two runs loop four seconds of generated video with no labels.
Use two 640×360 H.264 feeds at 10 fps, two 1920×1080 H.264 at 10 fps
and two 1280×720 HEVC at 15 fps. Ten fragments share an MP4. The last
run repeats each of the labeled mixed sequences 30 times. Repetition
tests sustained operation. It adds no new people.

| Run | Decoded frames matched | Intervals with live pictures | Delivered / selected | Peak worker PSS MiB | Worst queue / close to verified ms |
| --- | ---: | ---: | ---: | ---: | ---: |
| 60 min, earlier selector | 252,000/252,000 | 10,773/10,800 | 21,286/21,600 | 78.7 | 1,206 / 2,978 |
| 30 min, before distributed grid | 126,000/126,000 | 5,314/5,400 | 9,942/10,800 | 77.2 | 1,750 / 3,420 |
| 30 min, distributed grid with labels | 126,000/126,000 | 5,253/5,400 | 7,300/7,740 | 103.5 | 3,255 / 5,428 |

No recorder verification queue filled. Camera workers and their
descendants account for the PSS column. These three trials used
different inputs or VM workloads. They cannot isolate the effect
of a change in the selector.

**The final run failed the target of less than 1% of live intervals
missed.** It missed 2.72%. Of those 147 intervals, 99 occurred in the
first six minutes. During the other 24 minutes it missed 48/4,320,
still above 1%. Of 7,300 previews, 7,294 completed before each
source's final write and six during drain. Time from picture write
to completion was 2,640 ms at the median, 4,138 ms at p95 and 8,583 ms
at worst. The largest delay from scheduled send to actual write was
1,147 ms. The latter delay is outside the preview timing.

All five queue waits of at least two seconds occurred on the last HEVC
feed, four consecutive fragments covering 316–324 s and one at
1,098–1,100 s. The peaks are consistent with CPU contention, but a
faster isolated rerun cannot identify the precise cause of each delay.
Check per-camera lag over time in addition to counts of full queues.

Every one of the 540 MP4 files and 5,400 individual fragments passed
the independent playback comparison. The conservative review plan
reopened 455 intervals and recovered all 440 replaced pictures. The
merged timestamp set exactly matched the reference on each feed.
No send was skipped. The later reduction in review reads in section B
was tested separately. The counts here are the actual long-run reads.

| Preview detector | Visible in at least one sample | Recognized | Missed |
| --- | ---: | ---: | ---: |
| Live only | 1,813/1,980 | 1,034 | 946 |
| Live plus replay | 1,980/1,980 | 1,140 | 840 |

Repetition makes the distinction clear. After replay, the same 38
of 66 visits were recognized in each copy. More buffering alone
cannot close the other 28 misses per minute. Native review in the
shorter trials uses a separate detector and additional computation.

Breaking this down by input separates a time-coverage problem from
a detector problem. The last column counts pictures where the model
fired without a labeled person. A view may cause the same error on
many pictures. Do not treat them as independent false alerts.

| Staged visits | Codec | Missing live intervals / 900 | Pictures restored | Preview visits recognized after replay | Empty triggers after replay |
| --- | --- | ---: | ---: | ---: | ---: |
| Day, mixed | 360p H.264 | 23 | 67 | 240/300 | 0 |
| Rain, mixed | 1080p H.264 | 22 | 71 | 240/300 | 0 |
| Dim, mixed | 720p HEVC | 28 | 76 | 240/300 | 600 |
| Day, short | 360p H.264 | 22 | 71 | 210/360 | 0 |
| Rain, short | 1080p H.264 | 25 | 78 | 180/360 | 0 |
| Dim, short | 720p HEVC | 27 | 77 | 30/360 | 690 |

The dim, short-visit source alone accounts for 330 of the 840
misses after replay. Both dim sequences are also HEVC, so this
comparison cannot separate lighting from codec or rate. All 1,290
empty triggers came from those two views.

Repair was timed separately on each camera after capture. Those
six times summed to **144.5 seconds**, including decoding, preview
reconstruction and prediction on missing samples. The slowest feed
took 49.7 seconds. The independent, exhaustive review pass is additional
test work. It is excluded from both the live metrics and the repair
times. Reanalysis needs an explicit latency and CPU budget.

### Storage budget

**Start with full-quality copies for bounded tests.** Keep video and
recording indexes in a separate directory from the OS, model cache and
analysis outputs. The 1 TB figure is decimal, about 931 GiB before
formatting, system partitions and existing files. A single SSD has no
redundancy. Keep irreplaceable evidence elsewhere.

- A starting guard for this shared test volume is
  `--reserve-mib 196608` (192 GiB) on **every** archive worker.
  Free space is shared. Six workers do not reserve six separate pools.
  The check is periodic and does not guarantee this much space survives
  concurrent writes. Alert and stop a test deliberately **before** reaching
  the guard. Workers can pause and reconnect. No retention job deletes
  evidence automatically.
- As a planning limit, use the smaller of 750 decimal GB and available
  space minus the 192 GiB guard and a further margin for outstanding
  writes and OS growth. Check free bytes and inodes before starting.
  Start with at most 24 hours if the budget allows. Measure the actual
  increase in allocated bytes during day and night before extending.
- One sustained megabit per second uses 10.8 decimal GB/day.
  The table assumes six simultaneous feeds, a 5% allowance for overhead
  and a full 750 GB budget. Add audio, exports, generated images and
  database growth separately. If a device delivers only short sessions,
  the absent time is unknown.

| Average per feed | Total payload | Planned GB/day | Days at 750 GB |
| --- | ---: | ---: | ---: |
| 2 Mb/s | 12 Mb/s | 136.08 | 5.51 |
| 4 Mb/s | 24 Mb/s | 272.16 | 2.76 |
| 6 Mb/s | 36 Mb/s | 408.24 | 1.84 |

Measured filesystem allocations including indexes were **156.45 GB/day**
for the repeated test pattern and **118.47 GB/day** for the labeled
mixed feeds. Those imply 4.79 and 6.33 days respectively under the same
budget, or 57.1 and 43.2 decimal TB/year if continued. These are
extrapolations from a VM overlay. They exclude filesystem journal
traffic, SSD write amplification and operating-system writes. There
was no SSD endurance or power-loss test.

Each FFmpeg build also ran six simultaneous writers against one shared
free-space threshold in a disposable VM directory. A temporary file
crossed an artificially high threshold while leaving real free space.
All 18 prior files remained byte-identical. All 2,240 frames available
before and after the interruption were playable, including 1,120 after
resumption. All six cameras reported the four seconds from 16 to 20 as
unknown. A reserve protects the OS and previous evidence. A camera that
cannot replay the outage leaves a permanent gap.

### What goes to the filesystem?

The six SD feeds from the paired keyframe trial give a separate
measurement of video payload, file allocation and Linux I/O accounting.
The table uses decimal MB for all six feeds over one minute. The two
costs include different things. The archive column covers the allocated
video and index blocks remaining after capture. The output column
uses the capture children's Linux block-output counters, including
transient writes attributed to those processes and their logs. We
read the counters after reaping the recorder processes, before the
stand-alone playback check and separately from the concurrent scrub.
Workers run on a VM overlay filesystem.

| GOP | MP4 MB | Allocated MB, first / second | Accounted output MB, first / second | Output over MP4 |
| --- | ---: | ---: | ---: | ---: |
| 2 s | 66.61 | 67.24 / 66.73 | 69.94 / 70.00 | 5.0% |
| 1 s | 71.44 | 72.52 / 71.60 | 77.03 / 76.91 | 7.7% |
| 0.5 s | 80.14 | 80.46 / 84.12 | 90.68 / 90.40 | 13.0% |

The final column uses the mean of both output counts. The counter unit
checked out at 512 bytes using 0, 1, 4 and 16 MiB writes to separate
test files. These measurements exclude the SSD controller, erase blocks
and thermal effects. Startup costs and short-lived files are prominent
over one minute. Use actual archive growth to size retention and
drive-reported host writes to assess endurance later.

### Why motion cannot be the deletion rule

A read-only simulation marked fragments with two samples or a proposal
from either motion grid. Costs use actual indexed fragment sizes and
unique MP4 initialization bytes. Padding keeps one neighboring two-second
fragment on either side. Every archive file was hashed before and after.

| Dataset | Bytes kept | Whole events lost | Event frames lost | Bytes with padding | Whole events lost with padding | Event frames lost with padding |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Earlier 402 appearances | 46.28% | 0 | 60/1,610 | 96.07% | 0 | 0 |
| 120 mixed cutouts | 42.43% | 0 | 8/1,020 | 95.04% | 0 | 0 |
| 120 difficult dim people | 51.26% | 6 | 32/450 | 96.66% | 3 | 14/450 |

These are minimum fragment-copy costs under this policy. Keeping whole
files would cost 94–100% without padding. The difficult set spends
54.16% even if given the true event times and keeping exactly those
fragments. Staging lots of arrivals increases the duty cycle. A quiet
house could use far less, but these data cannot justify a 10–25% guarantee.
One opening sample can contain the entire activity in its interval.
Use motion to prioritize review. Keep the continuous source during
commissioning and preserve any independent vendor recordings and alarms.

### Regression checks

The workspace check passed formatting, Clippy, documentation with
warnings denied, 59 Rust tests including the doctest in each of debug
and release, and 12 default-feature integration tests. The same 59
Rust tests passed with Zen 3 code generation on the VM. The offline
vision suite passed 31 tests, including in a clean environment with
the CI wheel hashes. A negative download check rejected an altered
hash. In disposable copies, 18 Rust and 38 Python mutations each
failed a relevant behavioral check and passed again after restoration.
The audit in the accompanying evidence lists the defects and the
assertions that caught them. These runs do not test a physical Zen 3
processor or an NVIDIA driver.

### What is ready, and what still needs hardware

The source changes cover the recorder, scheduler, exact review command,
offline benchmark consumers, regression tests and the CI scoring step.
A persistent analytics service, camera adapters, alert delivery, automatic
retention and GPU inference remain outside this implementation. No
detector runtime or model weights enter the recorder.

Before using real footage, validate the target on synthetic, non-private
inputs first. Replay the exact six-feed mix on Debian with the camera
workers isolated from the model process. Record per-feed source and
verification lag, missing and late windows, false triggers, SSD writes,
allocated space, CPU, RAM, VRAM, temperatures and power at the wall.
Compare one CPU worker against NVIDIA acceleration on identical decoded
pictures. Check precision against the original boxes and timestamps,
including the dim cases. Terminate and restart the analyzer under load.
The recording requirements stay the same during GPU failure.

For each authorized home source, establish availability, exact codec,
keyframe spacing, timestamp behavior, wake-up delay, session expiry and
whether earlier video can be fetched. A source that starts sending late
cannot yield a pre-event buffer in Argus. Test with consent using staged
walks, packages, vehicles, occlusions and known empty periods. Report
misses separately by device, lighting, size and duration. Include
negative controls and review footage outside proposed events.
Reconsider deletion rules only after measuring how often independent
ground truth disappears. A single missed event can make an aggressive
retention policy unacceptable.
