"use strict";

const $ = (selector) => document.querySelector(selector);
const archive = JSON.parse($("#archive").textContent);
const video = $("#video");
const scrubber = $("#scrubber");
const camera = $("#camera");
const hz = 90000;
const words = {
  en: {
    earlier: "Earlier", later: "Later", snapshot: "Archive snapshot",
    verified: "Verified", clips: "Recordings", timeline: "Timeline", language: "Tiếng Việt",
    recorded: "recorded", unknown: "unknown", next: "Next recording", save: "Save clip",
    camera: "Choose camera", play: "Play", pause: "Pause", full: "Full screen", close: "Close",
    gap: "No footage", absent: "Activity during this time is unknown.",
    unavailable: "Playback unavailable", retry: "Check the file or try another player.",
    detail: "About this archive", prepared: "Verified on", bounds: "Source window · 90 kHz ticks",
    selection: "Selected range · 90 kHz ticks",
    about: "This snapshot shows elapsed time from the start of the selected window. Argus checked the recordings at export. It cannot tell what happened in gaps or whether a camera is online now.",
    privacy: "Saved clips are separate copies. Keep them on trusted devices.",
  },
  vi: {
    earlier: "Trước", later: "Sau", snapshot: "Bản lưu",
    verified: "Đã kiểm tra", clips: "Bản ghi", timeline: "Dòng thời gian", language: "English",
    recorded: "đã ghi", unknown: "chưa rõ", next: "Bản ghi tiếp theo", save: "Lưu video",
    camera: "Chọn camera", play: "Phát", pause: "Tạm dừng", full: "Toàn màn hình", close: "Đóng",
    gap: "Không có video", absent: "Không rõ có hoạt động gì trong khoảng này.",
    unavailable: "Không thể phát video", retry: "Kiểm tra tệp hoặc thử trình phát khác.",
    detail: "Thông tin bản ghi", prepared: "Thời điểm kiểm tra", bounds: "Khoảng thời gian gốc · nhịp 90 kHz",
    selection: "Khoảng đã chọn · nhịp 90 kHz",
    about: "Thời gian được tính từ đầu khoảng đã chọn. Argus đã kiểm tra video khi xuất. Bản xuất này không cho biết điều gì đã xảy ra khi thiếu video hay camera có đang hoạt động không.",
    privacy: "Video đã lưu là bản sao riêng. Chỉ lưu trên thiết bị đáng tin cậy.",
  },
};

let locale = navigator.language.startsWith("vi") ? "vi" : "en";
let text = words[locale];
let segments = [];
let active = -1;
let playbackFailed = false;
let dragging = false;
let recorded = 0;
let pageStart = 0;
const pageSize = 12;

function clock(ticks, precise = false, span = archive.duration) {
  const seconds = Math.floor(ticks / hz);
  const parts = [Math.floor(seconds / 60) % 60, seconds % 60];
  if (span >= 3600 * hz) parts.unshift(Math.floor(seconds / 3600));
  const base = parts.map(n => String(n).padStart(2, "0")).join(":");
  if (!precise || ticks % hz === 0) return base;
  const ms = Math.floor((ticks % hz) / 90);
  return (ticks % 90 ? "≈" : "") + base + "." + String(ms).padStart(3, "0");
}

function duration(ticks) {
  const unit = locale === "vi" ? " giây" : "s";
  if (ticks >= 60 * hz) return clock(ticks, true);
  if (ticks > 0 && ticks < hz / 10) return "<0.1" + unit;
  const approximate = ticks % (hz / 10) ? "≈" : "";
  return approximate + Number((ticks / hz).toFixed(1)).toLocaleString(locale) + unit;
}

function sourceRange(start, end) {
  const zero = BigInt(archive.start);
  return (zero + BigInt(start)) + " – " + (zero + BigInt(end));
}

function label(button, name) {
  button.setAttribute("aria-label", name);
  button.title = name;
}

function showTime(ticks) {
  const item = segments[active];
  const time = Math.max(item.start, Math.min(item.end, Math.round(ticks)));
  scrubber.value = time;
  scrubber.setAttribute("aria-valuetext", clock(time, true));
  $("#clock").textContent = clock(time, !item.file);
  $("#position").textContent = clock(time - item.start, false, item.end - item.start);
}

function playerState() {
  const playing = !video.paused && !video.ended;
  $("#stage").classList.toggle("playing", playing);
  $("#toggle use").setAttribute("href", playing ? "#pause" : "#play");
  label($("#toggle"), playing ? text.pause : text.play);
}

function notice(failed) {
  playbackFailed = failed;
  const item = segments[active];
  const missing = !item.file;
  $("#notice").hidden = !(missing || failed);
  $("#notice b").textContent = failed ? text.unavailable : text.gap;
  $("#notice span").textContent = failed ? text.retry : text.absent;
  $("#next").hidden = active === segments.length - 1 || !missing;
  $("#toggle").hidden = $(".tools").hidden = missing || failed;
}

function highlight(index, current) {
  const row = $("#list").children[index - pageStart];
  if (!row) return;
  row.classList.toggle("current", current);
  (row.querySelector("button") || row).setAttribute("aria-current", String(current));
}

function select(index, time = segments[index].start) {
  dragging = false;
  const changed = active !== index || playbackFailed;
  if (changed) {
    video.pause();
    highlight(active, false);
    active = index;
    if (index < pageStart || index >= pageStart + pageSize) {
      drawPage(index - index % pageSize);
    } else {
      highlight(index, true);
    }
    const item = segments[index];
    const bar = $("#highlight");
    bar.hidden = !item.file;
    bar.style.transform = "translateX(" + 100 * item.start / archive.duration + "%) scaleX(" +
      (item.end - item.start) / archive.duration + ")";
    // Some browsers fetch metadata despite preload="none". Keep only
    // the poster until the user requests video or finishes seeking.
    video.removeAttribute("src");
    if (item.file) video.poster = item.file + ".jpg";
    else video.removeAttribute("poster");
    $("#fullscreen").hidden = true;
    video.load();
    const length = item.end - item.start;
    $("#length").textContent = clock(length, true, length);
    $("#selection").textContent = sourceRange(item.start, item.end);
    notice(false);
    playerState();
  }
  const item = segments[active];
  if (video.hasAttribute("src")) video.currentTime = (time - item.start) / hz;
  showTime(time);
}

// Native lazy loading can request a whole page before the first video
// frame. Limit the queue to thumbnails near the visible part of the list.
const thumbnails = new IntersectionObserver(entries => {
  for (const {target, isIntersecting} of entries) {
    if (!isIntersecting || !target.isConnected) continue;
    target.src = target.dataset.poster;
    thumbnails.unobserve(target);
  }
}, {rootMargin: "64px"});

function makeRow(item, index) {
  const clip = Boolean(item.file);
  const range = clock(item.start, true) + " – " + clock(item.end, true);
  const fragment = $(clip ? "#row" : "#break").content.cloneNode(true);
  const span = duration(item.end - item.start);
  if (clip) {
    const image = fragment.querySelector("img");
    image.dataset.poster = item.file + ".jpg";
    if (index === pageStart) image.src = image.dataset.poster;
    else thumbnails.observe(image);
    fragment.querySelector("b").textContent = range;
    fragment.querySelector("small").textContent = span + "  ·  " + item.width + " × " + item.height;
    const save = fragment.querySelector("a");
    save.href = item.file + ".mp4";
    save.download = "argus-" + item.file + ".mp4";
    label(save, text.save + " " + range);
  } else {
    fragment.querySelector("span").textContent = text.gap + "  ·  " + span;
    label(fragment.querySelector("button"), text.gap + " " + range);
  }
  fragment.querySelector("button").onclick = () => {
    select(index);
    if ($("#stage").getBoundingClientRect().top < 0) $("#stage").scrollIntoView({block: "center"});
  };
  return fragment;
}

function drawPage(first) {
  thumbnails.disconnect();
  pageStart = first;
  const end = Math.min(segments.length, first + pageSize);
  const page = document.createDocumentFragment();
  for (let i = first; i < end; i++) page.append(makeRow(segments[i], i));
  $("#list").replaceChildren(page);
  highlight(active, true);
  $("#pages").hidden = segments.length <= pageSize;
  $("#earlier").disabled = first === 0;
  $("#later").disabled = end === segments.length;
  $("#pages span").textContent = (first + 1) + "–" + end + " / " + segments.length;
}

function loadCamera() {
  const cam = archive.cameras[camera.selectedIndex];
  $("#name").textContent = cam.name;
  let count = 0;
  $("#verified").hidden = !cam.clips.length;
  segments = [];
  recorded = 0;
  let cursor = 0;
  const canvas = $("#track canvas");
  const ctx = canvas.getContext("2d");
  ctx.fillStyle = "#9698a2";
  ctx.fillRect(0, 0, canvas.width, 1);
  // A single raster spans the whole window. Per-clip CSS borders would
  // consume the track once the number of clips exceeds the pixel width.
  function gap(end) {
    if (cursor === end) return;
    segments.push({start: cursor, end});
    const scale = canvas.width / archive.duration;
    const left = Math.floor(cursor * scale);
    ctx.clearRect(left, 0, Math.ceil(end * scale) - left, 1);
  }
  for (const [start, end, width, height, repeat = 1] of cam.clips) {
    gap(start);
    recorded += end - start;
    const step = (end - start) / repeat;
    for (let i = 0; i < repeat; i++) {
      const at = start + i * step;
      const file = camera.selectedIndex + "-" + count++;
      segments.push({start: at, end: at + step, width, height, file});
    }
    cursor = end;
  }
  $("#count").textContent = count;
  gap(archive.duration);
  active = -1;
  drawLegend();
  drawPage(0);
  select(0);
}

function drawLegend() {
  $("#recorded").textContent = duration(recorded) + " " + text.recorded;
  $("#missing").textContent = duration(archive.duration - recorded) + " " + text.unknown;
  $("#missing").hidden = recorded === archive.duration;
}

function translate() {
  text = words[locale];
  document.documentElement.lang = locale;
  document.title = "Argus · " + text.clips;
  for (const el of document.querySelectorAll("[data-text]")) el.textContent = text[el.dataset.text];
  $("#language span").textContent = locale.toUpperCase();
  label($("#language"), text.language);
  label($("#infoButton"), text.detail);
  label($("#closeButton"), text.close);
  label($("#fullscreen"), text.full);
  label(camera, text.camera);
  label(scrubber, text.timeline);
  const created = new Date(archive.created);
  $("#created").textContent = created.toLocaleString(locale);
  $("footer time").dateTime = archive.created;
  $("footer time").textContent = created.toLocaleString(locale, {dateStyle: "medium", timeStyle: "short"});
  if (active >= 0) {
    drawLegend();
    drawPage(pageStart);
    notice(playbackFailed);
    playerState();
  }
}

function turnPage(step) {
  drawPage(pageStart + step * pageSize);
  $(".recordings").scrollIntoView({block: "start"});
}
$("#earlier").onclick = () => turnPage(-1);
$("#later").onclick = () => turnPage(1);
$("#infoButton").onclick = () => $("dialog").showModal();
$("#language").onclick = () => {
  locale = locale === "en" ? "vi" : "en";
  translate();
};
function openVideo() {
  const item = segments[active];
  if (!item.file || video.hasAttribute("src")) return;
  video.preload = "auto";
  video.src = item.file + ".mp4";
  video.currentTime = (scrubber.valueAsNumber - item.start) / hz;
}

async function playPause() {
  if (!video.paused) return video.pause();
  try {
    openVideo();
    await video.play();
  } catch (error) {
    if (error.name !== "AbortError") notice(true);
  }
}
$("#toggle").onclick = playPause;
video.onplay = video.onpause = playerState;
video.onended = () => {
  playerState();
  if (!dragging && active + 1 < segments.length) {
    select(active + 1);
    if (segments[active].file) playPause();
  }
};
video.ontimeupdate = () => {
  const item = segments[active];
  if (!dragging && item.file && video.readyState) showTime(item.start + video.currentTime * hz);
};
video.onerror = () => {
  if (video.hasAttribute("src")) notice(true);
};
$("#next").onclick = () => select(active + 1);
video.onloadedmetadata = () => {
  $("#fullscreen").hidden = !(video.webkitEnterFullscreen || video.requestFullscreen);
};
$("#fullscreen").onclick = () => {
  if (video.webkitEnterFullscreen) video.webkitEnterFullscreen();
  else video.requestFullscreen();
};
scrubber.max = archive.duration;
// During a drag, adjust just the clock. Replace rows and ask the
// media decoder for a single seek when the user releases the thumb.
scrubber.oninput = () => {
  dragging = true;
  $("#clock").textContent = clock(scrubber.valueAsNumber, true);
  scrubber.setAttribute("aria-valuetext", clock(scrubber.valueAsNumber, true));
};
scrubber.onchange = () => {
  const time = scrubber.valueAsNumber;
  let lo = 0;
  let hi = segments.length - 1;
  while (lo < hi) {
    const mid = Math.floor((lo + hi) / 2);
    if (segments[mid].end <= time) lo = mid + 1;
    else hi = mid;
  }
  select(lo, time);
  openVideo();
};
for (let i = 0; i <= 3; i++) {
  const mark = document.createElement("span");
  mark.textContent = clock(Math.round(i * archive.duration / 3), archive.duration < 3 * hz);
  $("#ticks").append(mark);
}
for (const cam of archive.cameras) camera.add(new Option(cam.name));
camera.hidden = $("#chevron").hidden = archive.cameras.length === 1;
camera.onchange = loadCamera;
$("#bounds").textContent = sourceRange(0, archive.duration);
translate();
loadCamera();
