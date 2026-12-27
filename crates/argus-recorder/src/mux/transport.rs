//! libavformat can lose an error at a PES start or report it one or
//! two pictures early. Match damaged byte ranges before writing packets.
use super::{Packet, StreamIo, WRAP, format, invalid};
use std::collections::{BTreeMap, VecDeque};
use std::io::{self, BufReader, Read};
use std::sync::{Arc, Mutex};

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
        };
        // Even a small AVIO request must let us inspect a whole packet.
        let input = StreamIo::from_read(BufReader::with_capacity(188, transport))?;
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
        Ok(marks
            .tracks
            .get(&pid)
            .is_some_and(|track| !track.faults.is_empty()))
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
        // Never let an unrelated flag further ahead in the read buffer
        // justify resuming *before* that fault. Keep the original PES start
        // even if the parser flags more than one preceding picture.
        if packet.is_corrupt() {
            let next = queue
                .iter_mut()
                .find(|m| m.start > pos)
                .ok_or_else(|| invalid("corrupt video packet"))?;
            next.earlier = true;
        }
        let mut action = Action::Copy;
        while queue.front().is_some_and(|f| f.end <= pos) {
            queue.pop_front();
            action = Action::Restart;
        }
        let Some(fault) = queue.front() else {
            return Ok(action);
        };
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
    remaining: usize,
    next_counter: Option<u8>,
    faults: VecDeque<Fault>,
}

impl Track {
    fn mark(&mut self, boundary: bool) {
        // Keep the queue bounded during discovery or a long error burst.
        // Extra errors extend the last exclusion to the next PES.
        let full = self.faults.len() >= 32;
        if let Some(last) = self.faults.back_mut()
            && (last.end == usize::MAX || full)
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

    fn observe(&mut self, packet: &[u8; 188], position: usize) {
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
        // An unfinished sized PES can account for the counter gap at
        // the *next* start. Do not charge that loss to a new clean IDR.
        let short = start && skipped != 0 && (skipped..=skipped * 184).contains(&self.remaining);
        if short {
            self.mark(false);
        }
        if start {
            self.start = position;
            if let Some(last) = self.faults.back_mut()
                && last.end == usize::MAX
            {
                last.end = position;
            }
            self.remaining = super::video_length(payload)
                .filter(|&n| n > 0)
                .map_or(0, |n| usize::from(n) + 6);
        }
        if damaged || (skipped != 0 && !short) {
            // An untrusted length cannot explain the next counter jump.
            self.remaining = 0;
            self.mark(start && !damaged);
        } else {
            self.remaining = self.remaining.saturating_sub(payload.len());
        }
    }
}

struct Transport {
    marks: Arc<Mutex<Marks>>,
    position: usize,
    reported: bool,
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
                    marks
                        .tracks
                        .entry(pid)
                        .or_default()
                        .observe(&packets[i], self.position);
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
