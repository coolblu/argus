use super::{Frame, Movie, TIME};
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
    ) -> Result<(usize, usize, usize, usize, usize)> {
        let brand = self.start(*b"ftyp");
        self.0.extend(b"iso6\0\0\0\x01isomiso6mp41");
        self.end(brand)?;
        let moov = self.start(*b"moov");
        let mv = self.start(*b"mvhd");
        self.words(&[0, 0, 0, scale, length, 65536, 0x0100_0000, 0, 0]);
        self.words(&super::IDENTITY);
        self.words(&[0, 0, 0, 0, 0, 0, 2]);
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
        let dinf = self.start(*b"dinf");
        let dref = self.start(*b"dref");
        self.words(&[0, 1]);
        self.atom(*b"url ", &[1])?;
        self.end(dref)?;
        self.end(dinf)?;
        let table = self.start(*b"stbl");
        self.sample_info(movie)?;
        Ok((moov, track, media, info, table))
    }

    fn payload(mut self, frames: &[Frame]) -> Result<Vec<u8>> {
        let start = self.start(*b"mdat");
        self.0
            .reserve_exact(frames.iter().map(|f| f.data.len()).sum());
        for f in frames {
            self.0.extend_from_slice(&f.data);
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
        let (moov, track, media, info, table) = out.headers(self, self.scale, self.total, delay)?;
        let rates = out.start(*b"stts");
        out.words(&[0, 0]);
        let mut count = 0;
        for run in self.lengths.chunk_by(|a, b| a == b) {
            count += 1;
            out.words(&[u32::try_from(run.len())?, run[0]]);
        }
        out.set(rates + 12, count);
        out.end(rates)?;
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
        out.atom(*b"stsc", &[0, 1, 1, n, 1])?;
        let sizes = out.start(*b"stsz");
        out.words(&[0, 0, n]);
        for frame in &self.frames {
            out.words(&[u32::try_from(frame.data.len())?]);
        }
        out.end(sizes)?;
        let chunks = out.start(*b"stco");
        out.words(&[0, 1, 0]);
        out.end(chunks)?;
        for at in [table, info, media, track, moov] {
            out.end(at)?;
        }
        out.set(chunks + 16, u32::try_from(out.0.len() + 8)?);
        let bytes = out.payload(&self.frames)?;
        if bytes.len() > super::LIMIT {
            return Err(Fault("size"));
        }
        Ok(bytes)
    }

    pub(crate) fn indexed(&self, group: Range<usize>) -> Result<Vec<u8>> {
        self.fragment(group, true)
    }

    pub(crate) fn stream(&self) -> Result<Vec<u8>> {
        self.fragment(0..self.frames.len(), false)
    }

    fn fragment(&self, group: Range<usize>, indexed: bool) -> Result<Vec<u8>> {
        let frames = self
            .frames
            .get(group.clone())
            .filter(|f| !f.is_empty())
            .ok_or(Fault("format"))?;
        let mut out = Writer::default();
        let (moov, track, media, info, table) =
            out.headers(self, if indexed { 90000 } else { self.scale }, 0, 0)?;
        out.atom(*b"stts", &[0, 0])?;
        out.atom(*b"stsc", &[0, 0])?;
        out.atom(*b"stsz", &[0, 0, 0])?;
        out.atom(*b"stco", &[0, 0])?;
        for at in [table, info, media, track] {
            out.end(at)?;
        }
        let ext = out.start(*b"mvex");
        let step = if indexed {
            1
        } else {
            self.lengths[group.start]
        };
        out.atom(*b"trex", &[0, 1, 1, step, 0, 0x0101_0000])?;
        out.end(ext)?;
        out.end(moov)?;
        let fragment = out.start(*b"moof");
        out.atom(*b"mfhd", &[0, 1])?;
        let traf = out.start(*b"traf");
        out.atom(*b"tfhd", &[0x0002_0000, 1])?;
        out.atom(*b"tfdt", &[0, 0])?;
        let run = out.start(*b"trun");
        let shifts = if indexed { &self.ranks } else { &self.offsets };
        let reordered = shifts[group.clone()].iter().any(|&v| v != 0);
        let varying = !indexed && self.lengths[group.clone()].iter().any(|&d| d != step);
        let mut flags = 0x205;
        if reordered {
            flags |= 0x0100_0800;
        }
        if varying {
            flags |= 0x100;
        }
        out.words(&[flags, u32::try_from(frames.len())?, 0, 0x0200_0000]);
        for i in group {
            if varying {
                out.words(&[self.lengths[i]]);
            }
            out.words(&[u32::try_from(self.frames[i].data.len())?]);
            if reordered {
                out.0.extend(shifts[i].to_be_bytes());
            }
        }
        for at in [run, traf, fragment] {
            out.end(at)?;
        }
        out.set(run + 16, u32::try_from(out.0.len() + 8 - fragment)?);
        out.payload(frames)
    }
}
