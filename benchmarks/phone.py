"""Measure mobile archive rendering using the two-session smoke export and Chromium."""

import argparse
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
import re
import runpy
import shutil
from threading import Thread
from urllib.parse import urlsplit

from playwright.sync_api import expect, sync_playwright


@contextmanager
def site(folder, count, *, comparison=False):
    # Give each catalog entry a distinct URL but serve the two real smoke
    # clips on demand. No archive, camera data or external network needed.
    if count < 2:
        raise ValueError("use at least two clips")
    html = (folder / "index.html").read_text()
    manifest = re.search(r'<script id="archive" type="application/json">(.+?)</script>', html)
    data = json.loads(manifest.group(1))
    camera, = data["cameras"]
    samples = camera["clips"]
    if [tuple(s[:2]) for s in samples] != [(0, 360000), (450000, 810000)]:
        raise ValueError("expected a verified smoke export")
    append_clip = runpy.run_path(str(Path(__file__).resolve().parents[1] / "scripts/viewer"))["append_clip"]
    clips = []
    for n in range(count):
        start = 360000 * n + (90000 if n >= count // 2 else 0)
        clip = [start, start + 360000, *samples[n % 2][2:]]
        if comparison:
            clips.append(clip)
        else:
            append_clip(clips, *clip)
    camera["clips"] = clips
    data["duration"] = clips[-1][1]
    document = (html[:manifest.start(1)] + json.dumps(data, separators=(",", ":")).replace("<", r"\u003c")
                + html[manifest.end(1):]).encode()
    assets = {"/": ("text/html", document)}
    for filename, mime in (("style.css", "text/css"), ("app.js", "text/javascript"),
                           ("icon.svg", "image/svg+xml"), ("touch.png", "image/png"),
                           ("app.webmanifest", "application/manifest+json")):
        assets["/" + filename] = mime, (folder / filename).read_bytes()

    class Handler(BaseHTTPRequestHandler):
        videos = 0
        posters = 0

        def log_message(self, *args):
            pass

        def do_GET(self):
            path = urlsplit(self.path).path
            if match := re.fullmatch(r"/0-(\d+)\.(mp4|jpg)", path):
                index, suffix = match.groups()
                movie = suffix == "mp4"
                if movie:
                    Handler.videos += 1
                else:
                    Handler.posters += 1
                mime = "video/mp4" if movie else "image/jpeg"
                content = (folder / f"0-{int(index) % 2}.{suffix}").read_bytes()
            elif path in assets:
                mime, content = assets[path]
            else:
                self.send_error(404)
                return
            if match := re.fullmatch(r"bytes=(\d+)-(\d*)", self.headers.get("Range", "")):
                begin = int(match[1])
                end = min(int(match[2]) + 1, len(content)) if match[2] else len(content)
                if not 0 <= begin < end:
                    self.send_error(416)
                    return
                self.send_response(206)
                self.send_header("Content-Range", f"bytes {begin}-{end-1}/{len(content)}")
                content = content[begin:end]
            else:
                self.send_response(200)
            self.send_header("Accept-Ranges", "bytes")
            self.send_header("Content-Type", mime)
            self.send_header("Content-Length", str(len(content)))
            self.end_headers()
            try:
                self.wfile.write(content)
            except (BrokenPipeError, ConnectionResetError):
                # Scrubbing can cancel a previous HTTP request.
                return

    with ThreadingHTTPServer(("127.0.0.1", 0), Handler) as http:
        thread = Thread(target=http.serve_forever, daemon=True)
        thread.start()
        try:
            yield f"http://127.0.0.1:{http.server_port}/", Handler
        finally:
            http.shutdown()
            thread.join()


def run(browser, folder, count, comparison):
    with site(folder, count, comparison=comparison) as (url, requests):
        page = browser.new_page(viewport={"width": 393, "height": 852}, device_scale_factor=2,
                                is_mobile=True, has_touch=True, locale="en-US")
        errors = []
        page.on("pageerror", lambda e: errors.append(str(e)))
        page.goto(url, wait_until="domcontentloaded", timeout=60000)
        stats = page.evaluate("""async () => {
          await document.querySelector('#list img').decode();
          await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
          return {
            ready_ms: performance.now(),
            dom: document.querySelectorAll('*').length,
            rows: document.querySelector('#list').childElementCount,
            data: performance.getEntriesByType("navigation")[0].decodedBodySize,
          };
        }""")
        stats["video_requests_before_play"] = requests.videos
        stats["posters"] = requests.posters
        expect(page.locator("#count")).to_have_text(str(count))
        expect(page.locator("#missing")).to_have_text("1s unknown")
        stats["seek_ms"] = page.evaluate("""gap => {
          const seek = document.querySelector('#scrubber');
          const times = [0.98, 0.27, 0.74, 0.1, gap].map(fraction => {
            const start = performance.now();
            seek.value = Math.round(fraction * seek.max);
            seek.dispatchEvent(new Event("input"));
            return performance.now() - start;
          });
          const commit = performance.now();
          seek.dispatchEvent(new Event("change"));
          return {drag: times, release: performance.now() - commit};
        }""", (4 * (count // 2) + .5) / (4 * count + 1))
        expect(page.locator("#notice")).to_be_visible()
        page.locator("#next").tap()
        expected = f"0-{count//2}.mp4"
        expect(page.locator("video")).to_have_attribute("poster", f"0-{count//2}.jpg")
        if not comparison:
            if count >= 24:
                expect(page.locator("#pages")).to_be_visible()
                page.locator("#earlier").tap()
                page.locator("#later").tap()
            if stats["rows"] > 16 or stats["video_requests_before_play"] or stats["posters"] > 6:
                raise AssertionError(stats)
            expect(page.locator(".row.current a")).to_have_attribute("href", expected)
            if count >= 24:
                last = page.locator("#list img").last
                last.scroll_into_view_if_needed()
                expect(last).to_have_attribute("src", re.compile(r"0-\d+\.jpg"))
                last.evaluate("image => image.decode()")
                page.locator("#toggle").scroll_into_view_if_needed()
            page.evaluate("""() => {
              document.querySelector('#toggle').addEventListener('click', () => {
                const start = performance.now();
                document.querySelector("video").requestVideoFrameCallback(() => {
                  window.firstFrame = performance.now() - start;
                });
              }, {once: true});
            }""")
            page.locator("#toggle").tap()
            expect(page.locator("video")).to_have_attribute("src", expected)
            expect(page.locator("#position")).to_have_text("00:01")
            page.locator("#toggle").tap()
            stats["play_ms"] = page.evaluate("window.firstFrame")
            if stats["play_ms"] is None:
                raise AssertionError("no video frame presented")
        if errors:
            raise AssertionError(errors)
        page.close()
        print(json.dumps(dict(site=folder.name, count=count, **stats)), flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("folder", type=Path)
    parser.add_argument("--compare", type=Path, help="previous smoke export for A/B testing")
    parser.add_argument("--repeat", type=int, default=1)
    parser.add_argument("--counts", type=int, nargs="+", default=[2, 10000])
    args = parser.parse_args()
    with sync_playwright() as automation:
        browser = automation.chromium.launch(executable_path=shutil.which("chromium"))
        for n in args.counts:
            sites = [args.folder] if not args.compare else [args.compare, args.folder]
            for trial in range(args.repeat):
                for folder in sites[::1 if trial % 2 == 0 else -1]:
                    run(browser, folder, n, folder == args.compare)
        browser.close()


if __name__ == "__main__":
    main()
