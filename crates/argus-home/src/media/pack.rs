use super::{
    Frame, Movie, TIME,
    sound::{CONFIG, RATE, Sound},
};
use crate::fault::{Fault, Result};
use std::ops::Range;

#[derive(Default)]
struct Writer(Vec<u8>);

impl Writer {
    fn words(&mut self, words: &[u32]) {
        for word in words {
            self.0.extend(word.to_be_bytes());
        }
    }

    fn start(&mut self, tag: [u8; 4]) -> usize {
        let pos = self.0.len();
        self.words(&[0]);
        self.0.extend_from_slice(&tag);
        pos
    }

    fn set(&mut self, at: usize, n: u32) {
        self.0[at..at + 4].copy_from_slice(&n.to_be_bytes());
    }

    fn end(&mut self, at: usize) -> Result<()> {
        self.set(at, u32::try_from(self.0.len() - at)?);
        Ok(())
    }

    fn atom(&mut self, tag: [u8; 4], words: &[u32]) -> Result<()> {
        let start = self.start(tag);
        self.words(words);
        self.end(start)
    }

    fn sample_info(&mut self, movie: &Movie) -> Result<()> {
        let desc = self.start(*b"stsd");
        self.words(&[0, 1]);
        let f = &movie.format;
        let hevc = f.codec == "hevc";
        let entry = self.start(if hevc { *b"hvc1" } else { *b"avc1" });
        self.words(&[0, 1, 0, 0, 0, 0]);
        self.0.extend(f.width.to_be_bytes());
        self.0.extend(f.height.to_be_bytes());
        self.words(&[0x0048_0000, 0x0048_0000, 0]);
        self.0.extend(1u16.to_be_bytes());
        self.0.extend([0; 32]);
        self.words(&[0x0018_ffff]);
        let config = self.start(if hevc { *b"hvcC" } else { *b"avcC" });
        self.0.extend_from_slice(&f.config);
        self.end(config)?;
        self.end(entry)?;
        self.end(desc)
    }

    fn headers(
        &mut self,
        movie: &Movie,
        scale: u32,
        length: u32,
        delay: u32,
        with_sound: bool,
    ) -> Result<(usize, usize, usize, usize, usize)> {
        let brand = self.start(*b"ftyp");
        self.0.extend(b"iso6\0\0\0\x01isomiso6mp41");
        self.end(brand)?;
        let moov = self.start(*b"moov");
        let mv = self.start(*b"mvhd");
        self.words(&[0, 0, 0, scale, length, 65536, 0x0100_0000, 0, 0]);
        self.words(&super::IDENTITY);
        self.words(&[0, 0, 0, 0, 0, 0, if with_sound { 3 } else { 2 }]);
        self.end(mv)?;
        let track = self.start(*b"trak");
        let tk = self.start(*b"tkhd");
        self.words(&[3, 0, 0, 1, 0, length, 0, 0, 0, 0]);
        self.words(&movie.format.matrix);
        self.words(&[
            u32::from(movie.format.width) << 16,
            u32::from(movie.format.height) << 16,
        ]);
        self.end(tk)?;
        let edit = self.start(*b"edts");
        self.atom(*b"elst", &[0, 1, length, delay, 65536])?;
        self.end(edit)?;
        let media = self.start(*b"mdia");
        self.atom(*b"mdhd", &[0, 0, 0, scale, length, 0x55c4_0000])?;
        let h = self.start(*b"hdlr");
        self.words(&[0, 0, u32::from_be_bytes(*b"vide"), 0, 0, 0]);
        self.0.extend(b"Video\0");
        self.end(h)?;
        let info = self.start(*b"minf");
        self.atom(*b"vmhd", &[1, 0, 0])?;
        self.data_reference()?;
        let table = self.start(*b"stbl");
        self.sample_info(movie)?;
        Ok((moov, track, media, info, table))
    }

    fn data_reference(&mut self) -> Result<()> {
        let dinf = self.start(*b"dinf");
        let dref = self.start(*b"dref");
        self.words(&[0, 1]);
        self.atom(*b"url ", &[1])?;
        self.end(dref)?;
        self.end(dinf)
    }

    fn timing(&mut self, lengths: &[u32]) -> Result<()> {
        let rates = self.start(*b"stts");
        self.words(&[0, 0]);
        let mut count = 0;
        for run in lengths.chunk_by(|a, b| a == b) {
            count += 1;
            self.words(&[u32::try_from(run.len())?, run[0]]);
        }
        self.set(rates + 12, count);
        self.end(rates)
    }

    fn chunk(&mut self, sizes: impl ExactSizeIterator<Item = usize>) -> Result<usize> {
        let n = u32::try_from(sizes.len())?;
        self.atom(*b"stsc", &[0, 1, 1, n, 1])?;
        let table = self.start(*b"stsz");
        self.words(&[0, 0, n]);
        for size in sizes {
            self.words(&[u32::try_from(size)?]);
        }
        self.end(table)?;
        let at = self.0.len() + 16;
        self.atom(*b"stco", &[0, 1, 0])?;
        Ok(at)
    }

    fn empty_chunk(&mut self) -> Result<()> {
        self.atom(*b"stts", &[0, 0])?;
        self.atom(*b"stsc", &[0, 0])?;
        self.atom(*b"stsz", &[0, 0, 0])?;
        self.atom(*b"stco", &[0, 0])
    }

    fn sound_track(&mut self, sound: &Sound, length: u32) -> Result<Option<usize>> {
        let track = self.start(*b"trak");
        let tk = self.start(*b"tkhd");
        self.words(&[3, 0, 0, 2, 0, length, 0, 0, 0, 0x0100_0000]);
        self.words(&super::IDENTITY);
        self.words(&[0, 0]);
        self.end(tk)?;
        let media = self.start(*b"mdia");
        let ticks = if length == 0 { 0 } else { sound.ticks() };
        self.atom(*b"mdhd", &[0, 0, 0, RATE, ticks, 0x55c4_0000])?;
        let h = self.start(*b"hdlr");
        self.words(&[0, 0, u32::from_be_bytes(*b"soun"), 0, 0, 0]);
        self.0.extend(b"Sound\0");
        self.end(h)?;
        let info = self.start(*b"minf");
        self.atom(*b"smhd", &[0, 0])?;
        self.data_reference()?;
        let table = self.start(*b"stbl");
        let desc = self.start(*b"stsd");
        self.words(&[0, 1]);
        let entry = self.start(*b"Opus");
        self.words(&[0, 1, 0, 0, 0x0002_0010, 0, RATE << 16]);
        let config = self.start(*b"dOps");
        self.0.extend_from_slice(CONFIG);
        self.end(config)?;
        self.end(entry)?;
        self.end(desc)?;
        let offset = if length == 0 {
            self.empty_chunk()?;
            None
        } else {
            self.timing(&sound.lengths)?;
            Some(self.chunk(sound.packets.iter().map(axum::body::Bytes::len))?)
        };
        for at in [table, info, media, track] {
            self.end(at)?;
        }
        Ok(offset)
    }

    fn sound_run(&mut self, sound: &Sound, time: u32) -> Result<usize> {
        let traf = self.start(*b"traf");
        self.atom(*b"tfhd", &[0x0002_0000, 2])?;
        self.atom(*b"tfdt", &[0, time])?;
        let run = self.start(*b"trun");
        self.words(&[0x301, u32::try_from(sound.packets.len())?, 0]);
        for (p, &ticks) in sound.packets.iter().zip(&sound.lengths) {
            self.words(&[ticks, u32::try_from(p.len())?]);
        }
        self.end(run)?;
        self.end(traf)?;
        Ok(run + 16)
    }

    fn offsets(
        &mut self,
        base: usize,
        video: usize,
        audio: Option<usize>,
        frames: &[Frame],
    ) -> Result<()> {
        let start = self.0.len() + 8 - base;
        self.set(video, u32::try_from(start)?);
        if let Some(at) = audio {
            let size = frames.iter().map(|f| f.data.len()).sum::<usize>();
            self.set(at, u32::try_from(start + size)?);
        }
        Ok(())
    }

    fn payload(mut self, frames: &[Frame], audio: Option<&Sound>) -> Result<Vec<u8>> {
        let start = self.start(*b"mdat");
        let size =
            frames.iter().map(|f| f.data.len()).sum::<usize>() + audio.map_or(0, Sound::bytes);
        if self.0.len() + size > super::LIMIT {
            return Err(Fault("size"));
        }
        self.0.reserve_exact(size);
        for f in frames {
            self.0.extend_from_slice(&f.data);
        }
        if let Some(sound) = audio {
            for packet in &sound.packets {
                self.0.extend_from_slice(packet);
            }
        }
        self.end(start)?;
        Ok(self.0)
    }
}

impl Movie {
    pub(crate) fn mp4(&self) -> Result<Vec<u8>> {
        let n = u32::try_from(self.frames.len())?;
        let mut out = Writer::default();
        let delay = self.offsets.iter().min().ok_or(TIME)?.unsigned_abs();
        let (moov, track, media, info, table) =
            out.headers(self, self.scale, self.total, delay, self.sound.is_some())?;
        out.timing(&self.lengths)?;
        if self.offsets.iter().any(|&v| v != 0) {
            let at = out.start(*b"ctts");
            out.words(&[0, n]);
            for &delta in &self.offsets {
                out.words(&[1, u32::try_from(i64::from(delay) + i64::from(delta))?]);
            }
            out.end(at)?;
        }
        let keys = out.start(*b"stss");
        out.words(&[0, u32::try_from(self.groups.len())?]);
        for g in &self.groups {
            out.words(&[u32::try_from(g.start)? + 1]);
        }
        out.end(keys)?;
        let video = out.chunk(self.frames.iter().map(|f| f.data.len()))?;
        for at in [table, info, media, track] {
            out.end(at)?;
        }
        let audio = if let Some(sound) = &self.sound {
            out.sound_track(sound, self.total)?
        } else {
            None
        };
        out.end(moov)?;
        out.offsets(0, video, audio, &self.frames)?;
        let bytes = out.payload(&self.frames, self.sound.as_ref())?;
        if bytes.len() > super::LIMIT {
            return Err(Fault("size"));
        }
        Ok(bytes)
    }

    pub(crate) fn indexed(&self, group: Range<usize>) -> Result<Vec<u8>> {
        self.fragment(group, true, (0, 0))
    }

    pub(crate) fn stream(&self) -> Result<Vec<u8>> {
        self.stream_at((0, 0))
    }

    pub(crate) fn stream_at(&self, decode: (u32, u32)) -> Result<Vec<u8>> {
        self.fragment(0..self.frames.len(), false, decode)
    }

    fn fragment(&self, group: Range<usize>, indexed: bool, decode: (u32, u32)) -> Result<Vec<u8>> {
        let frames = self
            .frames
            .get(group.clone())
            .filter(|f| !f.is_empty())
            .ok_or(Fault("format"))?;
        let mut out = Writer::default();
        let sound = self.sound.as_ref().filter(|_| !indexed);
        let (moov, track, media, info, table) = out.headers(
            self,
            if indexed { 90000 } else { self.scale },
            0,
            0,
            sound.is_some(),
        )?;
        out.empty_chunk()?;
        for at in [table, info, media, track] {
            out.end(at)?;
        }
        if let Some(audio) = sound {
            out.sound_track(audio, 0)?;
        }
        let ext = out.start(*b"mvex");
        let step = if indexed {
            1
        } else {
            self.lengths[group.start]
        };
        out.atom(*b"trex", &[0, 1, 1, step, 0, 0x0101_0000])?;
        if sound.is_some() {
            out.atom(*b"trex", &[0, 2, 1, 0, 0, 0x0200_0000])?;
        }
        out.end(ext)?;
        out.end(moov)?;
        let shifts = if indexed { &self.ranks } else { &self.offsets };
        out.run(
            frames,
            &self.lengths[group.clone()],
            &shifts[group],
            sound,
            (!indexed).then_some(step),
            decode,
        )
    }

    pub(crate) fn continuation(
        frames: &[Frame],
        lengths: &[u32],
        sound: Option<&Sound>,
        decode: (u32, u32),
    ) -> Result<Vec<u8>> {
        if frames.is_empty() || frames.iter().any(|f| f.key) || frames.len() != lengths.len() {
            return Err(Fault("format"));
        }
        Writer::default().run(frames, lengths, &[], sound, Some(0), decode)
    }
}

impl Writer {
    fn run(
        mut self,
        frames: &[Frame],
        lengths: &[u32],
        shifts: &[i32],
        sound: Option<&Sound>,
        step: Option<u32>,
        decode: (u32, u32),
    ) -> Result<Vec<u8>> {
        let fragment = self.start(*b"moof");
        self.atom(*b"mfhd", &[0, 1])?;
        let traf = self.start(*b"traf");
        self.atom(*b"tfhd", &[0x0002_0000, 1])?;
        self.atom(*b"tfdt", &[0, decode.0])?;
        let run = self.start(*b"trun");
        let reordered = shifts.iter().any(|&v| v != 0);
        let varying = step.is_some_and(|step| lengths.iter().any(|&d| d != step));
        let mut flags = 0x205;
        if reordered {
            flags |= 0x0100_0800;
        }
        if varying {
            flags |= 0x100;
        }
        let first = if frames[0].key {
            0x0200_0000
        } else {
            0x0101_0000
        };
        self.words(&[flags, u32::try_from(frames.len())?, 0, first]);
        for (i, frame) in frames.iter().enumerate() {
            if varying {
                self.words(&[lengths[i]]);
            }
            self.words(&[u32::try_from(frame.data.len())?]);
            if reordered {
                self.0.extend(shifts[i].to_be_bytes());
            }
        }
        self.end(run)?;
        self.end(traf)?;
        let audio = sound.map(|s| self.sound_run(s, decode.1)).transpose()?;
        self.end(fragment)?;
        self.offsets(fragment, run + 16, audio, frames)?;
        self.payload(frames, sound)
    }
}
