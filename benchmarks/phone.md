# Phone playback and large catalogs

The [private viewer](../docs/phone.md) is plain HTML, CSS and JavaScript.
There is no video in the startup request path. The browser receives the
catalog, draws a page around the selection and loads posters. Video URLs
are attached to the player on demand. A binary search locates a time in
the sorted intervals. Dragging previews the time and updates the list
on release. Gaps are selectable and never stand for a quiet scene.

## Measured in a Linux VM

Chromium 156.0.8078.79, 393 × 852 CSS pixels, touch, 2× scale, loopback
HTTP with byte ranges, three logical CPUs on a shared EPYC 9V74 VM.
Six fresh browser contexts per variant and size, alternating order.
The comparison is against the first working version of this viewer in
the same development session. There was no browser viewer in 4309e23.

| Clips | First version ready, median / max | Paged ready, median / max | Elements before → after | HTML bytes before → after |
| ---: | ---: | ---: | ---: | ---: |
| 2 | 198.30 / 245.30 ms | 187.80 / 221.70 ms | 141 → 147 | 4,866 → 5,149 |
| 10,000 | 3,711.30 / 4,101.40 ms | 235.35 / 301.40 ms | 100,121 → 233 | 927,426 → 318,935 |

Ready includes navigation, first poster decode and two animation frames.
HTML includes the inline catalog and excludes the static assets. The
large case rendered 12 rows instead of 10,001. All 12 optimized openings
made zero MP4 requests. Setting preload alone still made a request on
the original player. Time from tapping Play to a video frame callback
was 30.0 / 46.9 ms median / max for two clips and 29.7 / 45.2 ms for
10,000 after navigating to the other side of a gap.

Across five scripted scrub inputs per trial, p95 synchronous handler
time was 0.4 and 0.5 ms respectively. Median release handling took 0.5
and 2.35 ms (max 0.7 and 9.6 ms). These measure JavaScript execution,
excluding subsequent paint, network waits and media seeks. A separate
drag across the end of a playing clip reproduced an unwanted automatic
advance. Playback now pauses during the drag and preserves the selected
time on release.

The large catalog repeats the two real synthetic four-second H.264 smoke
clips at distinct URLs with a one-second gap in the middle. It exercises
the browser, not concurrent cameras, export cost or a year of media.
Catalog transfer and JSON parsing still scale with the selected window.
Real iPhones, wireless links and a private HTTPS connection need their
own measurements. There is no latency guarantee from this sample.

## Repeat

Create the two-session test window in the [phone guide](../docs/phone.md).
Use a trusted test VM with Chromium on PATH and the Python Playwright
package. These tools are only for browser testing.

```sh
python3 benchmarks/phone.py ./recordings/view --repeat 6
```

The harness serves only these synthetic assets on loopback. It checks
a gap seek, navigation, pagination, the selected file and actual playback.
It fails above 16 initial rows or on any initial MP4 fetch. Use
`--compare ./previous-view` for a matching earlier export. Compare times
on the same machine. Shared VM scheduling makes fixed time gates brittle.
