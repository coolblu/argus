# Phone playback and large catalogs

The [private viewer](../docs/phone.md) is plain HTML, CSS and JavaScript.
There is no video in the startup request path. The browser receives the
catalog, draws a page around the selection and loads posters. Video URLs
are attached to the player on demand. A binary search locates a time in
the sorted intervals. Dragging previews the time and updates the list
on release. Gaps are selectable and never stand for a quiet scene.

## First rendering comparison through 2d9b632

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
advance. Automatic advance and clock updates are suspended during the
drag so the user keeps the selected time on release.

The large catalog repeats the two real synthetic four-second H.264 smoke
clips at distinct URLs with a one-second gap in the middle. It exercises
the browser, not concurrent cameras, export cost or a year of media.
Catalog transfer and JSON parsing still scale with the selected window.
Real iPhones, wireless links and a private HTTPS connection need their
own measurements. There is no latency guarantee from this sample.

## Reducing startup traffic on a slower link

A second VM test introduced an 80 ms delay per HTTP response and paced
4 KiB writes at a shared 1,000,000 bytes/s. It excludes DNS, TLS, packet
loss and Tailscale. Five alternating runs per build, 393 × 852 Chromium
touch contexts, three logical CPUs. Each trial opens the same 10,000
entry catalog, plays the first clip for one second, then seeks to two
seconds inside the last clip.

| Median | Paged version 2d9b632 | Compact runs and nearby posters |
| --- | ---: | ---: |
| Ready | 750.8 ms | 408.3 ms |
| Play to first frame | 166.5 ms | 145.9 ms |
| Seek to browser seeked event | 237.8 ms | 235.5 ms |
| HTML bytes | 318,935 | 5,245 |
| Response body bytes through first pause | 613,392 | 191,743 |

The two-clip control opened in 369.6 ms versus 476.6 ms, but median
first frame took 159.3 ms versus 145.8 ms and seek took 168.4 versus
165.8 ms. Its body cost grew by 828 bytes through the first pause.
Local startup numbers also varied with CPU contention. The first
rendering comparison above predates this network optimization.

Consecutive clips with equal lengths and dimensions now share a catalog
entry. An optional fifth integer is the number of separate files covered
by that entry. A gap, a size change or even one tick of different duration
starts a new entry. Regular recording is the best case. Irregular events
can still require one entry per file. Clip contents and the export's file
count are unchanged. The exporter test records three distinct sessions,
then compares the individual video frames and times on each side of a gap.

Loading the initial poster early and packing the catalog alone left
native lazy loading competing with playback. Its first test fetched
the whole page of thumbnails and median first frame time rose from
167.2 to 267.9 ms. An intersection observer now loads thumbnails near
the viewport, with the first row loaded directly. The large case fetched
five initial posters instead of twelve. The player waits for a user
action before requesting video. These measurements model a link. Actual
phone performance depends on the network and browser.

## Repeat

Create the two-session test window in the [phone guide](../docs/phone.md).
Use a trusted test VM with Chromium on PATH and the Python Playwright
package. These tools are only for browser testing.

```sh
python3 benchmarks/phone.py ./recordings/view --repeat 6
```

The harness serves only these synthetic assets on loopback. It checks
a gap seek, navigation, pagination, the selected file and actual playback.
It fails above 16 initial rows, above six poster requests or on any initial MP4 fetch. Use
`--compare ./previous-view` for a matching earlier export. Compare times
on the same machine. Shared VM scheduling makes fixed time gates brittle.

[All benchmarks](README.md) · [Playback guide](../docs/phone.md)
