//! libavformat can lose an error at a PES start or report it one or
//! two pictures early. Match damaged byte ranges before writing packets.
use super::{Packet, StreamIo, WRAP, format, invalid};
use std::collections::{BTreeMap, VecDeque};
use std::io::{self, BufReader, Read};
use std::sync::{Arc, Mutex};

const READ_BYTES: usize = 32 * 1024;
// One previous exclusion plus at most one new start per packet in
// the AVIO buffer. Discovery can look further ahead than one read.
const FAULTS: usize = 1 + READ_BYTES / 188;

struct Fault {
    start: usize,
    end: usize,
    // Only the continuity step before the PES is suspect.
    boundary: bool,
    earlier: bool,
}

#[derive(Default)]
struct Marks {
    selected: Option<u16>,
    tracks: BTreeMap<u16, Track>,
}

#[derive(Default)]
pub(super) struct Tracker {
    marks: Arc<Mutex<Marks>>,
    position: Option<usize>,
    previous: Option<(i64, i64)>,
}

pub(super) enum Action {
    Copy,
    Discard,
    Restart,
}

impl Tracker {
    pub(super) fn open(&self) -> io::Result<format::context::Input> {
        // The TS PID is 13 bits. Keep one start and next counter per PID
        // until discovery identifies the selected video.
        let transport = Transport {
            marks: self.marks.clone(),
            position: 0,
            reported: false,
            queued: 0,
        };
        // Even a small AVIO request must let us inspect a whole packet.
        let input = StreamIo::from_read_with_capacity(
            BufReader::with_capacity(188, transport),
            READ_BYTES,
        )?;
        let mut options = ffmpeg_next::Dictionary::new();
        options.set("protocol_whitelist", "pipe");
        options.set("format_whitelist", "mpegts");
        options.set("correct_ts_overflow", "0");
        options.set("analyzeduration", "500000");
        Ok(format::input_from_stream(input, None, Some(options))?)
    }

    pub(super) fn pending(&self, pid: u16) -> io::Result<bool> {
        let marks = self
            .marks
            .lock()
            .map_err(|_| invalid("transport scanner failed"))?;
        // A final PES header without picture data can vanish at demux.
        Ok(marks.tracks.get(&pid).is_some_and(|track| {
            !track.faults.is_empty() || track.remaining.is_some_and(|n| n != 0)
        }))
    }

    pub(super) fn check(&mut self, pid: u16, packet: &Packet) -> io::Result<Action> {
        let pos = usize::try_from(packet.position())
            .ok()
            .filter(|p| p.is_multiple_of(188) && self.position.is_none_or(|last| *p > last))
            .ok_or_else(|| invalid("ambiguous video packet position"))?;
        self.position = Some(pos);
        let previous = self.previous;
        self.previous = packet
            .pts()
            .filter(|t| (0..WRAP).contains(t) && !packet.is_corrupt())
            .map(|t| (t, packet.duration()));
        let mut marks = self
            .marks
            .lock()
            .map_err(|_| invalid("transport scanner failed"))?;
        if marks.selected.is_none() {
            marks.selected = Some(pid);
            marks.tracks.retain(|p, _| *p == pid);
        }
        let queue = &mut marks
            .tracks
            .get_mut(&pid)
            .ok_or_else(|| invalid("untracked video PID"))?
            .faults;
        let mut action = Action::Copy;
        while queue.front().is_some_and(|f| f.end <= pos) {
            queue.pop_front();
            action = Action::Restart;
        }
        let Some(fault) = queue.front_mut() else {
            return if packet.is_corrupt() {
                Err(invalid("corrupt video packet"))
            } else {
                Ok(action)
            };
        };
        // A parser flag may precede the wire damage. A flag already
        // inside this interval must never extend a later one backwards.
        if packet.is_corrupt() && pos < fault.start {
            fault.earlier = true;
        }
        if fault.start == pos
            && fault.boundary
            && packet.is_key()
            && let Some((last, step)) = previous
            && let Some((now, duration)) = self.previous
            && step > 0
            && duration == step
        {
            // A missing whole PES can advance both counters before an
            // intact IDR. Count from the last observed wire picture,
            // including any that were withheld from the MP4.
            let delta = (now - last).rem_euclid(WRAP);
            if delta > step && delta % step == 0 {
                queue.pop_front();
                return Ok(Action::Restart);
            }
        }
        if pos >= fault.start {
            self.previous = None;
        }
        Ok(if fault.earlier || pos >= fault.start {
            Action::Discard
        } else {
            action
        })
    }
}

#[derive(Default)]
struct Track {
    start: usize,
    remaining: Option<usize>,
    next_counter: Option<u8>,
    faults: VecDeque<Fault>,
}

impl Track {
    fn mark(&mut self, boundary: bool, limit: usize) {
        // Contiguous damaged pictures form one exact interval. Keep a
        // boundary signal separate so a clean IDR can still be recovered.
        // At capacity extend the last exclusion across any intervening gap.
        let full = self.faults.len() >= limit;
        if let Some(last) = self.faults.back_mut()
            && (last.end == usize::MAX
                || (last.end == self.start && !last.boundary && !boundary)
                || full)
        {
            last.end = usize::MAX;
            last.boundary = false;
        } else {
            self.faults.push_back(Fault {
                start: self.start,
                end: usize::MAX,
                boundary,
                earlier: false,
            });
        }
    }

    fn observe(&mut self, packet: &[u8; 188], position: usize, limit: usize) {
        // Before discovery an invalid or scrambled packet may belong
        // to an unrelated stream. Exclude it on its own PID only.
        let payload = super::payload(packet);
        let damaged = payload.is_none() || packet[1] & 0x80 != 0;
        let reset = packet[3] & 0x20 != 0 && packet[4] != 0 && packet[5] & 0x80 != 0;
        if reset && !damaged {
            self.next_counter = None;
        }
        if matches!(payload, Some([])) {
            return;
        }
        let payload = payload.unwrap_or_default();
        let counter = packet[3] & 15;
        let skipped = usize::from(counter.wrapping_sub(self.next_counter.unwrap_or(counter)) & 15);
        self.next_counter = Some((counter + 1) & 15);
        let start = packet[1] & 0x40 != 0;
        let mut gap = skipped != 0;
        if start {
            if let Some(missing) = self.remaining
                && missing != 0
            {
                // The previous PES is short even with intact counters.
                // Only a trusted length can explain a counter jump at
                // the new start, with 1..=184 bytes per lost payload.
                if self.faults.back().is_none_or(|f| f.end != usize::MAX)
                    && (skipped..=skipped * 184).contains(&missing)
                {
                    gap = false;
                }
                self.mark(false, limit);
            }
            self.start = position;
            if let Some(last) = self.faults.back_mut()
                && last.end == usize::MAX
            {
                last.end = position;
            }
            self.remaining = super::video_length(payload)
                .filter(|&n| n > 0)
                .map(|n| usize::from(n) + 6);
        }
        if damaged || (gap && !start) {
            self.remaining = None;
            self.mark(false, limit);
            return;
        }
        if gap {
            self.mark(true, limit);
        }
        if let Some(remaining) = self.remaining {
            self.remaining = remaining.checked_sub(payload.len());
            if self.remaining.is_none() {
                self.mark(false, limit);
            }
        }
    }
}

struct Transport {
    marks: Arc<Mutex<Marks>>,
    position: usize,
    reported: bool,
    queued: usize,
}

impl Read for Transport {
    fn read(&mut self, dst: &mut [u8]) -> io::Result<usize> {
        let (packets, _) = dst.as_chunks_mut::<188>();
        let mut input = io::stdin().lock();
        loop {
            let data = packets.as_flattened_mut();
            let n = input.read(data)?;
            if n == 0 {
                return Ok(0);
            }
            let count = n.div_ceil(188);
            input.read_exact(&mut data[n..count * 188])?;
            let mut marks = self
                .marks
                .lock()
                .map_err(|_| invalid("transport scanner failed"))?;
            let mut kept = 0;
            for i in 0..count {
                let [sync, h, l, flags, length, ..] = packets[i];
                if sync != 0x47 {
                    return Err(invalid("bad transport sync"));
                }
                // An errored adaptation-only packet has no video bytes
                // and never advances the payload continuity counter.
                if h & 0xc0 == 0x80 && flags & 0x30 == 0x20 && length == 183 {
                    if !self.reported {
                        eprintln!("omitted damaged transport metadata");
                        self.reported = true;
                    }
                    continue;
                }
                let pid = u16::from_be_bytes([h & 31, l]);
                if pid != 8191 && marks.selected.is_none_or(|id| pid == id) {
                    // Before selection no marks have been consumed. Share
                    // one budget across PIDs, always allowing the first
                    // exclusion on each. Afterwards only video remains.
                    let discovering = marks.selected.is_none();
                    let track = marks.tracks.entry(pid).or_default();
                    let other = if discovering {
                        self.queued - track.faults.len()
                    } else {
                        0
                    };
                    track.observe(&packets[i], self.position, FAULTS.saturating_sub(other));
                    self.queued = other + track.faults.len();
                }
                self.position = self
                    .position
                    .checked_add(188)
                    .ok_or_else(|| invalid("transport too long"))?;
                if kept != i {
                    packets[kept] = packets[i];
                }
                kept += 1;
            }
            if kept != 0 {
                return Ok(kept * 188);
            }
        }
    }
}
