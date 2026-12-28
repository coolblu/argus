//! Experimental best-effort I420 pictures. No analysis result goes back to capture.
use ffmpeg_next::{format::Pixel, frame};
use rustix::event::{PollFd, PollFlags, poll};
use std::io::{self, Read, Write};
use std::os::unix::fs::MetadataExt;
use std::os::unix::net::UnixDatagram;
use std::path::Path;

const WIDTH: usize = 320;
const HEIGHT: usize = 180;
const SIZE: usize = 8 + WIDTH * HEIGHT * 3 / 2;

fn private(dir: &Path) -> bool {
    dir.symlink_metadata().is_ok_and(|meta| {
        meta.is_dir()
            && meta.mode() & 0o777 == 0o700
            && meta.uid() == rustix::process::geteuid().as_raw()
    })
}

#[derive(Clone)]
pub(crate) struct Target {
    pub(crate) path: std::path::PathBuf,
    pub(crate) adaptive: bool,
}

const PAIR: usize = 2 * SIZE;

// ffmpeg-next builds the plane slice from the signed line size converted
// to usize. Check the layout before calling data(), including upside-down video.
pub(crate) fn readable_i420(picture: &frame::Video) -> bool {
    picture.format() == Pixel::YUV420P
        && picture.width() > 0
        && picture.height() > 0
        && picture.planes() == 3
        && (0..3).all(|i| {
            let stride = picture.stride(i);
            i32::try_from(stride).is_ok()
                && stride >= picture.plane_width(i) as usize
                && stride
                    .checked_mul(picture.plane_height(i) as usize)
                    .is_some_and(|len| isize::try_from(len).is_ok())
        })
}

// Inspect sparse luma differences before deciding to copy any more pictures.
// Never carry a motion reference across independently validated fragments.
#[derive(Default)]
pub(crate) struct Motion {
    previous: Vec<u8>,
    opening: Vec<u8>,
    first_change: Option<(u64, Change)>,
    full: bool,
}

struct Change {
    strong: usize,
    total: usize,
    adjacent: bool,
    left: usize,
    right: usize,
    top: usize,
    bottom: usize,
}

impl Change {
    fn between(a: &[u8], b: &[u8], exclude: Option<&Self>) -> Self {
        let mut area = Self {
            strong: 0,
            total: 0,
            adjacent: false,
            left: 80,
            right: 0,
            top: 45,
            bottom: 0,
        };
        // One-based row of the last included change in each column.
        let mut last = [0; 80];
        // Most rows contain only sensor noise. Let LLVM compare the full
        // row with SIMD before tracking individual positions and neighbors.
        for (y, (before, after)) in a.chunks(80).zip(b.chunks(80)).enumerate() {
            let peak = before
                .iter()
                .zip(after)
                .fold(0, |max, (&x, &y)| u8::max(max, x.abs_diff(y)));
            if peak <= 10 {
                continue;
            }
            for (x, (&prev, &now)) in before.iter().zip(after).enumerate() {
                let delta = now.abs_diff(prev);
                if delta <= 10 {
                    continue;
                }
                if exclude.is_some_and(|r| {
                    x + 1 >= r.left && x <= r.right + 1 && y + 1 >= r.top && y <= r.bottom + 1
                }) {
                    continue;
                }
                area.total += 1;
                area.strong += usize::from(delta > 20);
                area.adjacent |= (y > 0 && last[x] == y) || (x > 0 && last[x - 1] == y + 1);
                last[x] = y + 1;
                area.left = area.left.min(x);
                area.right = area.right.max(x);
                area.top = area.top.min(y);
                area.bottom = y;
            }
        }
        area
    }

    fn local(&self) -> bool {
        self.total > 0 && self.right - self.left < 16 && self.bottom - self.top < 16
    }

    fn visible(&self) -> bool {
        // Widely scattered points need spatial support even when bright.
        // A compact, faint change needs a bright neighbor or a larger patch.
        (self.strong >= 8 && self.adjacent)
            || (self.local()
                && ((self.total >= 8 && self.strong > 0)
                    || (self.total >= 16 && self.left != self.right && self.top != self.bottom)))
    }

    fn separate(&self, prior: &Self) -> bool {
        self.left > prior.right + 1
            || prior.left > self.right + 1
            || self.top > prior.bottom + 1
            || prior.top > self.bottom + 1
    }
}

impl Motion {
    fn grid(picture: &frame::Video) -> [u8; 80 * 45] {
        let stride = picture.stride(0);
        let plane = picture.data(0);
        let w = picture.width() as usize;
        let h = picture.height() as usize;
        let mut grid = [0; 80 * 45];
        // Spread at most 8x8 samples across each cell. An HD center patch
        // overweights rain streaks and misses narrow motion along the edges.
        let dx = (w / 80).clamp(1, 8);
        let dy = (h / 45).clamp(1, 8);
        let area = dx * dy;
        let mut columns = [0; 80 * 8];
        for (x, col) in columns.iter_mut().take(80 * dx).enumerate() {
            *col = (2 * x + 1) * w / (160 * dx);
        }
        for (y, row) in grid.as_chunks_mut::<80>().0.iter_mut().enumerate() {
            let mut sums = [0_u16; 80];
            for k in y * dy..(y + 1) * dy {
                let start = (2 * k + 1) * h / (90 * dy) * stride;
                let line = &plane[start..start + w];
                // Fixed strides let LLVM vectorize common camera widths.
                let mut strided = |step: usize| {
                    for (sum, span) in sums.iter_mut().zip(line.chunks_exact(8 * step)) {
                        *sum += (0..8)
                            .map(|i| u16::from(span[i * step + step / 2]))
                            .sum::<u16>();
                    }
                };
                match w {
                    640 => strided(1),
                    1280 => strided(2),
                    1920 => strided(3),
                    _ => {
                        for (sum, xs) in sums.iter_mut().zip(columns.chunks_exact(dx)) {
                            *sum += xs.iter().map(|&x| u16::from(line[x])).sum::<u16>();
                        }
                    }
                }
            }
            for (cell, sum) in row.iter_mut().zip(sums) {
                #[expect(
                    clippy::cast_possible_truncation,
                    reason = "the mean of bytes fits in a byte"
                )]
                {
                    // Give LLVM a vectorizable shift for full 8x8 grids.
                    *cell = if area == 64 {
                        ((sum + 32) / 64) as u8
                    } else {
                        ((usize::from(sum) + area / 2) / area) as u8
                    };
                }
            }
        }
        grid
    }

    pub(crate) fn select(&mut self, picture: &frame::Video, pts: u64, first: bool) -> bool {
        if first {
            self.first_change = None;
            self.full = false;
        } else if self.full {
            return false;
        }
        let grid = Self::grid(picture);
        if first {
            self.opening.clear();
            self.opening.extend_from_slice(&grid);
            self.previous.clone_from(&self.opening);
            return true;
        }
        if self.previous == grid {
            return false;
        }
        let mut change = Change::between(&self.previous, &grid, None);
        self.previous.copy_from_slice(&grid);
        if !change.visible() {
            if self.first_change.is_some() {
                return false;
            }
            // A gradual onset may never exceed the frame-to-frame threshold.
            change = Change::between(&self.opening, &grid, None);
            if change.strong < 8 || !change.local() {
                return false;
            }
        }
        if let Some((time, prior)) = &self.first_change {
            if pts.saturating_sub(*time) < 45_000 {
                // The first subject may move or leave while a second enters.
                // Ignore its original footprint plus a one-cell margin.
                let active = Change::between(&self.opening, &grid, Some(prior));
                if !active.visible() || !active.separate(prior) {
                    return false;
                }
            }
            self.full = true;
        } else {
            self.first_change = Some((pts, change));
        }
        true
    }
}

pub(crate) struct Preview<'a> {
    target: &'a Path,
    socket: Option<UnixDatagram>,
    bytes: Vec<u8>,
    motion: Option<Motion>,
}

impl<'a> Preview<'a> {
    pub(crate) fn new(target: &'a Path, adaptive: bool) -> Self {
        let socket = UnixDatagram::unbound().and_then(|s| {
            s.set_nonblocking(true)?;
            Ok(s)
        });
        Self {
            target,
            socket: socket.ok(),
            bytes: Vec::new(),
            motion: adaptive.then(Motion::default),
        }
    }

    pub(crate) fn observe(&mut self, picture: &frame::Video, pts: u64, first: bool) {
        if first {
            self.bytes.clear();
        }
        if (!first && self.bytes.is_empty()) || !readable_i420(picture) {
            return;
        }
        if !self
            .motion
            .as_mut()
            .map_or(first, |m| m.select(picture, pts, first))
        {
            return;
        }
        // Keep the opening picture unless two separated changes compete for
        // the two available positions. Send the pair in chronological order.
        if self.bytes.len() == PAIR {
            self.bytes.copy_within(SIZE.., 0);
            self.bytes.truncate(SIZE);
        }
        let offset = self.bytes.len();
        self.bytes.extend_from_slice(&(pts / 90).to_le_bytes());
        self.bytes.resize(offset + SIZE, 0);
        let mut dest = &mut self.bytes[offset + 8..];
        for plane in 0..3 {
            let divisor = if plane == 0 { 1 } else { 2 };
            let (w, h) = (WIDTH / divisor, HEIGHT / divisor);
            let source = picture.data(plane);
            let stride = picture.stride(plane);
            let columns = picture.plane_width(plane) as usize;
            let rows = picture.plane_height(plane) as usize;
            let (pixels, rest) = dest.split_at_mut(w * h);
            dest = rest;
            let line = |y: usize| {
                let base = y * rows / h * stride;
                &source[base..base + columns]
            };
            // Constant sampling steps let the compiler vectorize 360p,
            // 720p and 1080p without changing the selected source pixels.
            if columns.is_multiple_of(w) {
                let mut sample = |step: usize| {
                    for (y, row) in pixels.chunks_exact_mut(w).enumerate() {
                        for (to, &from) in row.iter_mut().zip(line(y).iter().step_by(step)) {
                            *to = from;
                        }
                    }
                };
                match columns / w {
                    1 => sample(1),
                    2 => sample(2),
                    4 => sample(4),
                    6 => sample(6),
                    other => sample(other),
                }
            } else {
                let xs: [usize; WIDTH] = std::array::from_fn(|x| x * columns / w);
                for (y, row) in pixels.chunks_exact_mut(w).enumerate() {
                    let src = line(y);
                    for (pixel, &x) in row.iter_mut().zip(&xs) {
                        *pixel = src[x];
                    }
                }
            }
        }
    }

    pub(crate) fn send(&self) -> u8 {
        if self.bytes.is_empty() || !self.target.parent().is_some_and(private) {
            return 0;
        }
        if self.socket.as_ref().is_some_and(|s| {
            s.send_to(&self.bytes, self.target)
                .is_ok_and(|n| n == self.bytes.len())
        }) {
            if self.bytes.len() == PAIR { 2 } else { 1 }
        } else {
            0
        }
    }
}

#[derive(Default)]
struct Slot {
    latest: Vec<u8>,
    offset: usize,
    replaced: u64,
}

impl Slot {
    fn offer(&mut self, packet: &[u8]) {
        let unread = (self.latest.len() - self.offset) / SIZE;
        self.replaced = self.replaced.saturating_add(unread as u64);
        self.latest.clear();
        self.latest.extend_from_slice(packet);
        self.offset = 0;
    }
}

fn next(slots: &mut [Slot], cursors: &mut [usize; 2], mut out: impl Write) -> io::Result<bool> {
    // One first look per waiting fragment before spending credits on second
    // pictures. Within each class keep round-robin order across cameras.
    for (offset, cursor) in [0, SIZE].into_iter().zip(cursors) {
        for _ in 0..slots.len() {
            let index = *cursor;
            *cursor = (index + 1) % slots.len();
            let slot = &mut slots[index];
            if slot.latest.is_empty() || slot.offset != offset {
                continue;
            }
            out.write_all(&(index as u64).to_le_bytes())?;
            out.write_all(&slot.replaced.to_le_bytes())?;
            out.write_all(&slot.latest[offset..offset + SIZE])?;
            out.flush()?;
            slot.offset += SIZE;
            if slot.offset == slot.latest.len() {
                slot.latest.clear();
                slot.offset = 0;
            }
            slot.replaced = 0;
            return Ok(true);
        }
    }
    Ok(false)
}

// The consumer requests one frame at a time. Keep receiving while it is busy.
// The scheduler runs in its own process so even a blocked stdout is isolated.
pub(crate) fn schedule(dir: &Path, count: usize) -> io::Result<()> {
    if count == 0 {
        return Err(io::Error::other("expected a positive camera count"));
    }
    if !private(dir) {
        return Err(io::Error::other(
            "expected a private directory owned by this user",
        ));
    }
    let sockets = (0..count)
        .map(|i| {
            let socket = UnixDatagram::bind(dir.join(format!("{i}.sock")))?;
            socket.set_nonblocking(true)?;
            Ok(socket)
        })
        .collect::<io::Result<Vec<_>>>()?;
    let mut slots: Vec<_> = (0..count).map(|_| Slot::default()).collect();
    let stdin = io::stdin();
    let mut input = stdin.lock();
    let mut out = io::BufWriter::new(io::stdout().lock());
    let mut packet = vec![0; PAIR + 1];
    let mut cursor = [0; 2];
    let mut requested = false;
    let mut fds: Vec<_> = sockets
        .iter()
        .map(|s| PollFd::new(s, PollFlags::IN))
        .collect();
    fds.push(PollFd::new(&stdin, PollFlags::IN));
    writeln!(out, "ready")?;
    out.flush()?;
    loop {
        poll(&mut fds, None)?;
        for (i, socket) in sockets.iter().enumerate() {
            if fds[i].revents().contains(PollFlags::IN) {
                // Drain a burst after a stall, but bound work per source so
                // a continuously busy sender cannot monopolize the scheduler.
                for _ in 0..32 {
                    match socket.recv(&mut packet) {
                        Ok(n @ (SIZE | PAIR)) => slots[i].offer(&packet[..n]),
                        Ok(_) => return Err(io::Error::other("invalid sample size")),
                        Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                        Err(e) => return Err(e),
                    }
                }
            }
        }
        if !fds[count].revents().is_empty() {
            let mut token = [0];
            if input.read(&mut token)? == 0 {
                return Ok(());
            }
            if requested || token != [1] {
                return Err(io::Error::other("expected one sample request"));
            }
            requested = true;
        }
        if requested && next(&mut slots, &mut cursor, &mut out)? {
            requested = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn busy_camera_cannot_starve_peers_or_build_a_backlog() -> io::Result<()> {
        let mut slots = [Slot::default(), Slot::default(), Slot::default()];
        let mut cursor = [0; 2];
        let mut pair = vec![11; PAIR];
        pair[SIZE..].fill(12);
        slots[0].offer(&pair);
        slots[0].offer(&pair);
        slots[1].offer(&vec![21; SIZE]);
        slots[2].offer(&vec![31; SIZE]);
        for (id, drops, value) in [(0_u64, 2_u64, 11), (1, 0, 21), (2, 0, 31), (0, 0, 12)] {
            let mut out = Vec::new();
            assert!(next(&mut slots, &mut cursor, &mut out)?);
            assert_eq!(out.len(), 16 + SIZE);
            assert_eq!(&out[..8], &id.to_le_bytes());
            assert_eq!(&out[8..16], &drops.to_le_bytes());
            assert!(out[16..].iter().all(|&v| v == value));
        }
        assert!(!next(&mut slots, &mut cursor, io::sink())?);
        Ok(())
    }

    #[test]
    fn grid_uses_cell_midpoints_and_rounds_half_up() {
        // Mark only the eight columns and rows that belong to each cell.
        // The 540-line crop alternates a two-line step with a one-line step.
        let unit = [0, 1, 2, 3, 4, 5, 6, 7];
        let double = [1, 3, 5, 7, 9, 11, 13, 15];
        let triple = [1, 4, 7, 10, 13, 16, 19, 22];
        for (w, h, xs, ys) in [
            (640, 360, unit, unit),
            (1280, 720, double, double),
            (1920, 1080, triple, triple),
            (1280, 540, double, [0, 2, 3, 5, 6, 8, 9, 11]),
        ] {
            let mut frame = frame::Video::new(Pixel::YUV420P, w, h);
            let stride = frame.stride(0);
            let pixels = frame.data_mut(0);
            pixels.fill(255);
            let mut expected = [0; 80 * 45];
            for (cell, value) in expected.iter_mut().enumerate() {
                let start =
                    (cell / 80) * (h as usize / 45) * stride + (cell % 80) * (w as usize / 80);
                let shade = if (cell + cell / 80).is_multiple_of(2) {
                    32
                } else {
                    196
                };
                for (i, y) in ys.iter().enumerate() {
                    for x in xs {
                        pixels[start + y * stride + x] = shade + u8::from(i < 4);
                    }
                }
                *value = shade + 1;
            }
            assert_eq!(Motion::grid(&frame), expected, "{w}x{h}");
        }
    }

    #[test]
    fn quiet_rows_cannot_join_scattered_changes() {
        let start = [80_u8; 80 * 45];
        let mut end = [90_u8; 80 * 45];
        // Eight strong changes span the scene. The two at the right edge
        // need to touch for this to be a coherent change.
        for x in [0, 9, 18, 27, 36, 45, 79] {
            end[x] = 50;
        }
        end[2 * 80 + 79] = 110;
        assert!(!Change::between(&start, &end, None).visible());
        end.swap(2 * 80 + 79, 80 + 79);
        assert!(Change::between(&start, &end, None).visible());
    }

    #[test]
    fn motion_requires_eight_cells_above_threshold_across_resolutions() {
        for (width, height) in [(320, 180), (640, 360), (1920, 1080)] {
            let mut frame = frame::Video::new(Pixel::YUV420P, width, height);
            let stride = frame.stride(0);
            let mut motion = Motion::default();
            let plane = frame.data_mut(0);
            plane.fill(80);
            assert!(motion.select(&frame, 0, true));
            for (tick, cells, level, expected) in
                [(1, 8, 100, false), (2, 7, 130, false), (3, 8, 60, true)]
            {
                for line in frame
                    .data_mut(0)
                    .chunks_exact_mut(stride)
                    .take(height as usize / 45)
                {
                    line[..cells * (width as usize / 80)].fill(level);
                }
                assert_eq!(motion.select(&frame, tick * 9000, false), expected);
            }
        }
    }

    #[test]
    fn fresh_intervals_precede_second_pictures_and_losses_count_only_unread_frames()
    -> io::Result<()> {
        let mut slots = [Slot::default(), Slot::default(), Slot::default()];
        let mut cursor = [0; 2];
        let pair = |a, b| {
            let mut packet = vec![a; PAIR];
            packet[SIZE..].fill(b);
            packet
        };
        slots[0].offer(&pair(10, 11));
        slots[1].offer(&pair(20, 21));
        let mut read =
            |slots: &mut [Slot], camera: u64, drops: u64, picture: u8| -> io::Result<()> {
                let mut reply = Vec::new();
                assert!(next(slots, &mut cursor, &mut reply)?);
                assert_eq!(&reply[..8], &camera.to_le_bytes());
                assert_eq!(&reply[8..16], &drops.to_le_bytes());
                assert_eq!(reply.len(), SIZE + 16);
                assert!(reply[16..].iter().all(|&byte| byte == picture));
                Ok(())
            };
        read(&mut slots, 0, 0, 10)?;
        read(&mut slots, 1, 0, 20)?;
        // Camera 1 has a new fragment before camera 0's second picture.
        slots[1].offer(&pair(30, 31));
        read(&mut slots, 1, 1, 30)?;
        slots[1].offer(&pair(40, 41));
        slots[2].offer(&vec![50; SIZE]);
        read(&mut slots, 2, 0, 50)?;
        read(&mut slots, 1, 1, 40)?;
        read(&mut slots, 0, 0, 11)?;
        read(&mut slots, 1, 0, 41)?;
        assert!(!next(&mut slots, &mut cursor, io::sink())?);
        Ok(())
    }

    #[test]
    fn a_fresh_single_does_not_reset_the_turn_for_second_pictures() -> io::Result<()> {
        let mut slots: [Slot; 3] = std::array::from_fn(|_| Slot::default());
        let mut cursor = [0; 2];
        let mut take = |slots: &mut [Slot]| -> io::Result<u8> {
            let mut out = Vec::new();
            assert!(next(slots, &mut cursor, &mut out)?);
            Ok(out[16])
        };
        for expected in [10, 20, 10] {
            slots[0].offer(&vec![10; PAIR]);
            slots[1].offer(&vec![20; PAIR]);
            let mut openers = [take(&mut slots)?, take(&mut slots)?];
            openers.sort_unstable();
            assert_eq!(openers, [10, 20]);
            slots[2].offer(&vec![30; SIZE]);
            assert_eq!(take(&mut slots)?, 30);
            assert_eq!(take(&mut slots)?, expected);
        }
        Ok(())
    }

    #[test]
    fn faint_local_motion_is_distinct_from_rain_and_global_brightness_drift() {
        let mut frame = frame::Video::new(Pixel::YUV420P, 640, 360);
        let stride = frame.stride(0);
        for (step, level, expected) in [
            (1, 11, true),
            (1, 10, false),
            (4, 11, false),
            (4, 25, false),
        ] {
            let mut motion = Motion::default();
            frame.data_mut(0).fill(48);
            assert!(motion.select(&frame, 0, true));
            // A uniform shift alone is not a localized target.
            frame.data_mut(0).fill(60);
            assert!(!motion.select(&frame, 9000, false));
            for cell in 0..8 {
                let x = cell * step * 8;
                for row in frame.data_mut(0).chunks_exact_mut(stride).take(8) {
                    row[x..x + 8].fill(if cell == 0 { 85 } else { 60 + level });
                }
            }
            assert_eq!(motion.select(&frame, 18000, false), expected);
        }
    }

    #[test]
    fn packed_preview_uses_the_same_plane_origins_at_integer_and_fractional_scales() {
        for (w, h, last_y, last_uv) in [
            (160, 90, (159, 89), (79, 44)),
            (320, 180, (319, 179), (159, 89)),
            (640, 360, (638, 358), (318, 178)),
            (848, 480, (845, 477), (421, 237)),
            (1280, 720, (1276, 716), (636, 356)),
            (1920, 1080, (1914, 1074), (954, 534)),
        ] {
            let mut frame = frame::Video::new(Pixel::YUV420P, w, h);
            for (plane, (x, y)) in [last_y, last_uv, last_uv].into_iter().enumerate() {
                let offset = y * frame.stride(plane) + x;
                let data = frame.data_mut(plane);
                data.fill(0);
                data[0] = [11, 22, 33][plane];
                data[offset] = [44, 55, 66][plane];
            }
            let mut preview = Preview::new(Path::new("unused"), false);
            preview.observe(&frame, 9000, true);
            let data = &preview.bytes[8..];
            assert_eq!(data.len(), 86400);
            assert_eq!([data[0], data[57600], data[72000]], [11, 22, 33]);
            assert_eq!(
                [data[57599], data[71999], data[86399]],
                [44, 55, 66],
                "{w}x{h}"
            );
        }
    }

    #[test]
    fn hd_sampling_rejects_scattered_specks_and_sees_motion_between_cell_centers() {
        for (w, h) in [(1280, 720), (1920, 1080), (2048, 1152)] {
            let mut frame = frame::Video::new(Pixel::YUV420P, w, h);
            let stride = frame.stride(0);
            let mut motion = Motion::default();
            frame.data_mut(0).fill(60);
            assert!(motion.select(&frame, 0, true));

            // Bright specks cover less than one eighth of each cell, but
            // coincide with the centers of eight scattered sample patches.
            let side = w as usize / 80;
            let speck = 2 * (side / 6);
            let offset = (side - speck) / 2;
            for column in (0..80).step_by(10) {
                let x = column * w as usize / 80 + offset;
                for y in offset..offset + speck {
                    frame.data_mut(0)[y * stride + x..y * stride + x + speck].fill(220);
                }
            }
            assert!(
                !motion.select(&frame, 9_000, false),
                "expected quiet at {w}x{h}"
            );

            // A narrow upright object straddles two cells for four rows.
            let edge = w as usize / 2;
            for y in 0..4 * side {
                let mid = y * stride + edge;
                frame.data_mut(0)[mid - side / 4..mid + side / 4].fill(220);
            }
            assert!(
                motion.select(&frame, 18_000, false),
                "expected a crossing at {w}x{h}"
            );
        }
    }

    #[test]
    fn isolated_bright_pixels_do_not_exhaust_the_motion_budget() {
        let mut frame = frame::Video::new(Pixel::YUV420P, 640, 360);
        let stride = frame.stride(0);
        frame.data_mut(0).fill(40);
        let mut motion = Motion::default();
        assert!(motion.select(&frame, 0, true));
        // Isolated bright points can coincide with grid origins.
        for x in 0..16 {
            frame.data_mut(0)[x * 8] = 240;
        }
        assert!(!motion.select(&frame, 9000, false));
        for y in 40..72 {
            frame.data_mut(0)[y * stride + 80..y * stride + 112].fill(230);
        }
        assert!(motion.select(&frame, 18000, false));
    }
    #[test]
    fn a_local_fade_is_detectable_even_without_a_large_frame_to_frame_jump() {
        let mut frame = frame::Video::new(Pixel::YUV420P, 640, 360);
        let stride = frame.stride(0);
        let mut motion = Motion::default();
        for (fragment, global) in [(0, false), (1, true)] {
            frame.data_mut(0).fill(40);
            let mut selected = Vec::new();
            for tick in 0..=8 {
                let level = 40 + 4 * tick;
                if global {
                    frame.data_mut(0).fill(level);
                } else {
                    for row in frame.data_mut(0).chunks_exact_mut(stride).skip(80).take(48) {
                        row[64..128].fill(level);
                    }
                }
                if motion.select(
                    &frame,
                    fragment * 180_000 + u64::from(tick) * 9000,
                    tick == 0,
                ) {
                    selected.push(level);
                }
            }
            if global {
                assert_eq!(selected, [40]);
            } else {
                assert_eq!(selected, [40, 64]);
            }
        }
    }

    #[test]
    fn a_faint_patch_needs_more_support_than_one_bright_cell() {
        let mut frame = frame::Video::new(Pixel::YUV420P, 640, 360);
        let stride = frame.stride(0);
        let mut motion = Motion::default();
        for (width, height, expected) in [(24, 40, false), (32, 32, true), (128, 8, false)] {
            frame.data_mut(0).fill(40);
            assert!(motion.select(&frame, 0, true));
            for row in frame.data_mut(0).chunks_exact_mut(stride).take(height) {
                row[..width].fill(55);
            }
            assert_eq!(
                motion.select(&frame, 9000, false),
                expected,
                "{width}x{height}"
            );
        }
    }

    #[test]
    fn a_second_distinct_location_can_arrive_before_the_motion_cooldown() {
        let mut frame = frame::Video::new(Pixel::YUV420P, 640, 360);
        let stride = frame.stride(0);
        for (left, new_subject) in [(64, false), (72, false), (320, true)] {
            let mut motion = Motion::default();
            frame.data_mut(0).fill(40);
            assert!(motion.select(&frame, 0, true));
            for (tick, x, selected) in [(1, 64, true), (2, left, new_subject)] {
                frame.data_mut(0).fill(40);
                for row in frame.data_mut(0).chunks_exact_mut(stride).take(48) {
                    row[x..x + 64].fill(160);
                }
                assert_eq!(motion.select(&frame, tick * 9000, false), selected);
            }
            frame.data_mut(0).fill(40);
            assert!(!motion.select(&frame, 27000, false));
        }
    }

    #[test]
    fn a_short_arrival_is_visible_while_the_first_patch_is_still_present() {
        let mut frame = frame::Video::new(Pixel::YUV420P, 640, 360);
        let stride = frame.stride(0);
        for (a, b, shift) in [(48, 48, 0), (160, 48, 0), (48, 160, 0), (48, 48, 8)] {
            let mut motion = Motion::default();
            frame.data_mut(0).fill(50);
            assert!(motion.select(&frame, 0, true));
            for row in frame.data_mut(0).chunks_exact_mut(stride).take(a) {
                row[64..128].fill(160);
            }
            assert!(motion.select(&frame, 9000, false));
            frame.data_mut(0).fill(50);
            for row in frame.data_mut(0).chunks_exact_mut(stride).take(a) {
                row[64 + shift..128 + shift].fill(160);
            }
            for row in frame.data_mut(0).chunks_exact_mut(stride).take(b) {
                row[320..384].fill(160);
            }
            assert!(
                motion.select(&frame, 18000, false),
                "{a} then {b} with shift {shift}"
            );
            frame.data_mut(0).fill(50);
            assert!(!motion.select(&frame, 90000, false));
        }
    }

    #[test]
    fn a_picture_without_backing_planes_never_reaches_pixel_sampling() {
        let mut bad = frame::Video::empty();
        bad.set_format(Pixel::YUV420P);
        bad.set_width(640);
        bad.set_height(360);
        for adaptive in [false, true] {
            let mut preview = Preview::new(Path::new("unused"), adaptive);
            preview.observe(&bad, 0, true);
            assert_eq!(preview.bytes, [] as [u8; 0]);
        }
    }
}
