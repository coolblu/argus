# Retaining native fragments without rewriting the archive

**Keep the continuous source for commissioning.** A missed detection or a
quiet motion grid cannot safely authorize deletion. The [experiment](evidence.py)
makes sparse copies in temporary storage. It never changes a retention
deadline or removes original footage from the recorder.

Use 640×360 H.264 at 10 fps with two-second closed groups of pictures
and three fragments per MP4. Read every interval through `verify` and
`review`. For each policy, copy the original initialization bytes once
per needed file and only the selected native fragments. Independently
decode the copies and the input transport stream with FFmpeg. Require
the same timestamp, duration, frame size and decoded checksum at every
selected tick. Check the copy's actual byte count against [the estimate](retention.py)
and hash the original MP4s before and after. Gaps stay gaps.

## What counts as evidence

- **Object** uses YOLOX-Nano on adaptive previews, neighboring crops
  and transient regions. A person, car, bus or truck score of at least
  0.25 holds its fragment. An unrelated detection can preserve the right clip
  by accident. A saved visit does not establish correct identification.
- **Motion** holds fragments with paired samples or an extra region
  from [the 8-pixel grid](refine.py). The [fine-grid experiment](retention-costs.md#why-motion-cannot-be-the-deletion-rule)
  used a different signal.
- **Either** takes their union. **Padded** adds a second on each side
  of individual triggers. **Context** instead holds each adjacent
  fragment. An opening sample may be the only hit during two seconds
  of continuous occupancy.
- Every rule holds a whole fragment if its analysis report is missing.
  **Outage** withholds the reports for seconds 6–10 after inference
  and applies Context. Missing source video is a separate failure.
  The experiment requires a complete aligned source and aborts on gaps.
- **Oracle** uses every labeled tick, with a separate version that
  includes one second before and after each complete visit. These are
  cost bounds for this fragment size. No detector sees those labels.

## Measurements

All trials ran sequentially within each series on one logical CPU in
a shared Debian 13 VM with an AMD EPYC 9V74, a four-CPU quota, 16 GiB RAM
and FFmpeg 7.1.5. Results concern media integrity and space only. The
source sent data as fast as the recorder accepted it. Under concurrent
VM load, two low-priority attempts at the quiet dim trial hit the
sender’s 30-second timeout. Only the complete replay of the same input
at normal priority counts below.

The primary experiment defines twelve separate 60-second inputs. Each schedule
runs in daylight, simulated rain and dim light. The two dense schedules
reuse the same person for 66 staged visits. The sparse schedule contains
one 2.5-second visit per minute. Quiet controls contain no inserted person.
Percentages divide the sum of copied MP4 bytes by the sum of original
MP4 bytes. They exclude indexes and filesystem overhead.

For the 66 dense visits, motion retained 43.80% of bytes and lost 60
of 426 labeled frames. Either retained every event frame at 69.48%.
Padded raised the cost to 95.06% but still clipped one visit's context.
Context preserved every required window at 98.56%. Even the oracle
needed 45.49% for event frames and 80.15% for full context.

The same 2.5-second visit occupied three native fragments in each of
the sparse trials. The cost varied despite identical timestamps.

| Sparse trial | Motion | Either | Context | Outage |
| --- | ---: | ---: | ---: | ---: |
| Day | 13.05% | 13.05% | 19.61% | 29.34% |
| Rain | 11.05% | 11.05% | 17.68% | 27.58% |
| Dim | 10.01% | 53.31% | 90.03% | 96.70% |

In dim light, object predictions held 13 of the 27 fragments without a
labeled visit. Removing the person entirely still left 15 of 30 fragments
with object triggers. Those false triggers cost 49.98% of the quiet dim
bytes and 90.03% with Context. In quiet daylight and rain, Context kept
zero bytes. Withholding four seconds of analysis protected eight seconds
in each of those two controls.

Two [staged stress cases](detection-recall.md) explain why a low byte count
can be misleading. Replaying the two static clips, Motion lost all
480 event frames. Across the six harder dim clips, Either lost 17 of
120 visits entirely and 58 of 450 event frames. Padded still lost 12
whole visits at 80.76% of original bytes. Even perfect labels needed
86.62% for the padded windows. These use the stock 8-pixel method, so
they are separate from the fine-grid results.

Six continuous feeds at 2 Mbit/s each would produce **47.3 TB** in
365 days before index growth and filesystem overhead. These staged
arrivals cannot predict how much an event policy would save on another
scene. [Calculate the storage budget](retention-costs.md#storage-budget)
from observed bitrates and available space. Measure missing intervals
and lost events against independent labels.

## Reproduce the primary series

Use the [offline vision setup](vision.md#reproduction) with Python 3.12,
NumPy 2.3.5, OpenCV 5.1.0.95 and ONNX Runtime 1.32.0. Only `nano.onnx`
and `coco128.zip` are needed in the absolute directory `V`. Use a
disposable Linux VM with local Unix sockets and an available CPU ID.

```sh
cargo build --release --locked -p argus-recorder --features archive
awk '$2=="nano.onnx" || $2=="coco128.zip"' benchmarks/vision.sha256 |
  (cd "$V" && sha256sum -c -) || exit 1
export OPENBLAS_NUM_THREADS=1 OMP_NUM_THREADS=1 ORT_DISABLE_TELEMETRY=1
taskset -c 1 python3 -B benchmarks/evidence.py "$V" > primary.jsonl
ARGUS_RECORDER="$PWD/target/release/argus-recorder" python3 -B benchmarks/test_evidence.py -v
```

The CI tests require no weights. They exercise an unassessed interval,
time boundaries, an opening-only hit and sparse replay of a real archive.

[All benchmarks](README.md) · [Storage planning](retention-costs.md#storage-budget)
