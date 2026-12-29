# Short appearances, small subjects and dim scenes

Extra crops put all **402 labeled appearances** in view across 14 staged
sequences. The detector recognized **290**. The [scoring rules](sample-recovery.md#how-to-read-the-results)
distinguish a visible subject from a correct prediction.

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
| Six staged feeds | 49/66 | 64/66 | 64/66 | 462 |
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
aggregate cannot predict recall on unseen footage.

On the six primary streams, Nano on previews plus Nano crops also reached
64/66, with 33 triggers at empty timestamps and 61 unmatched person boxes.
The native YOLO26n combination had one and ten respectively. Running a
single detector on all 3,600 native pictures found only 41/66 with Nano
and 53/66 with YOLO26n. Scale and context mattered more than frame count.
Motion-only retention also failed the static test. Six appearances
started or ended at fragment boundaries with no movement inside a
fragment. Preserve opening pictures and evidence during quiet periods.

## Does improved sampling recover the right object?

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

## Limits of a fixed grid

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

## Mixed feeds and new subjects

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

## What fires without an arrival?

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

## Why the live threshold stayed put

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

[All benchmarks](README.md) · [Detector comparisons](detector-tradeoffs.md)
