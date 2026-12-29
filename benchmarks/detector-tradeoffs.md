# Detector accuracy, input size and runtime

A 512×288 first pass cut CPU time by 63% on the selected SD pictures
compared with square input. Extra crops recovered some missed visits.
[Visit counts](sample-recovery.md#how-to-read-the-results) alone can hide
long gaps between detections and false predictions on empty scenes.

## Input shape and native pixels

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

## Unstaged clips

Six [Intel IoT public videos](https://github.com/intel-iot-devkit/sample-videos)
([CC BY 4.0](https://creativecommons.org/licenses/by/4.0/)) were trimmed,
converted to SD H.264 and recorded. The initial set contains car,
people, person-bicycle-car and one-by-one-person (268 seconds total).
An overhead vehicle went unrecognized with YOLO26n, prompting a larger
model comparison. Store-aisle and worker-zone (138 seconds total) were
then annotated and the labels and scoring rule frozen before running the
comparison on those videos. The videos, time anchors and hand-marked
boxes are outside this repository.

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
same camera. Eight clear views cannot estimate a field false-alert
rate. The initial result guided the experiment. Even the later 12 visits
are few and correlated. Never pool them with repeated synthetic passes
to advertise a recall percentage.

On separate COCO validation stills, exclude crowds in the classes under
test and restrict licenses and image IDs before running the models. Of
645 even-ID images, 76 have mean gray level at most 85. On these 76,
native YOLO26n matched 87/122 people and 14/25 vehicles. Grayscale gain
across the whole picture reduced the person count to 80. Extra unmatched
boxes rose from 13 to 15. Global brightening is a poor default.

## Do full-frame labels change the conclusion?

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

## Can an extra detector close the longest gaps?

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
example nor the 12 backgrounds establish an alert rate for unseen video.

## Precision, batch size and target hardware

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
  These timings apply to the VM and its instruction set.
- For deployment, budget memory for all models, decoder surfaces,
  runtime buffers and any display sharing the device.
    Static FP32 initializer / estimated peak live graph tensors in MiB
  were 3.45 / 7.92 for Nano, 9.25 / 6.75 for rectangular YOLO26n,
  9.35 / 18.75 for square YOLO26n, 36.39 / 37.50 for YOLO26s and
  78 / 75 for YOLO26m. These exclude allocator and engine workspaces,
  CUDA context, tactics, other applications and copies. There was no
  NVIDIA device in the VM. No CUDA, NVDEC, TensorRT, VRAM or wall-power
  result is implied.
- See [model provenance and terms](vision.md). YOLOX code is Apache-2.0.
  Ultralytics publishes AGPL-3.0 and commercial options. Check the actual
  weights, modifications and distribution separately. The recorder does
  not depend on these models.

[All benchmarks](README.md) · [Model sources and licenses](vision.md)
