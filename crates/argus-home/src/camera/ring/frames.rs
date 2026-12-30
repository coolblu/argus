use super::super::{Fault, Format, Group, MAX_FRAME, Pending, Result, mpsc};

const START: &[u8] = &[0, 0, 0, 1];

#[derive(Default)]
pub(super) struct Video {
    group: Group,
    sps: Vec<u8>,
    pps: Vec<u8>,
}

#[derive(PartialEq, Eq, Debug)]
pub(super) enum Step {
    Waiting,
    Frame,
    Preview,
}

#[derive(Default)]
struct Picture {
    sample: Vec<u8>,
    key: Option<bool>,
    changed: bool,
}

impl Video {
    fn picture(&mut self, mut data: &[u8]) -> Result<Picture> {
        if data.len() > MAX_FRAME {
            return Err(Fault("size"));
        }
        let mut picture = Picture::default();
        while !data.is_empty() {
            let body = data.strip_prefix(START).ok_or(Fault("format"))?;
            let len = body
                .windows(4)
                .position(|v| v == START)
                .unwrap_or(body.len());
            let (unit, rest) = body.split_at(len);
            data = rest;
            let kind = unit.first().ok_or(Fault("format"))? & 0x9f;
            match kind {
                7 | 8 => {
                    if len > usize::from(u16::MAX) || picture.key.is_some() {
                        return Err(Fault("format"));
                    }
                    let slot = if kind == 7 {
                        &mut self.sps
                    } else {
                        &mut self.pps
                    };
                    if slot.as_slice() != unit {
                        picture.changed = true;
                        slot.clear();
                        slot.extend(unit);
                    }
                }
                1 | 5 | 6 => {
                    if kind != 6
                        && picture
                            .key
                            .replace(kind == 5)
                            .is_some_and(|key| key != (kind == 5))
                    {
                        return Err(Fault("format"));
                    }
                    picture.sample.extend(u32::try_from(len)?.to_be_bytes());
                    picture.sample.extend(unit);
                }
                9..=12 => {}
                _ => return Err(Fault("codec")),
            }
        }
        Ok(picture)
    }

    pub(super) fn accept(
        &mut self,
        data: &[u8],
        time: i64,
        contiguous: bool,
        preview: bool,
        tx: &mpsc::Sender<Pending>,
    ) -> Result<Step> {
        let started = !self.group.frames.is_empty();
        if !contiguous && started {
            return Err(Fault("loss"));
        }
        let picture = self.picture(data)?;
        if picture.changed && started && picture.key != Some(true) {
            return Err(Fault("changed_profile"));
        }
        let Some(key) = picture.key else {
            return Ok(Step::Waiting);
        };
        if !started && !key {
            return Ok(Step::Waiting);
        }
        if preview && started && (key || self.group.enough(time)) {
            self.group.finish(tx, Some(time))?;
            return Ok(Step::Preview);
        }
        if key {
            self.group.finish(tx, Some(time))?;
            self.group.format = Some(Format::h264(&self.sps, &self.pps)?);
        }
        self.group.push(time, key, picture.sample.into())?;
        Ok(Step::Frame)
    }

    pub(super) fn finish(&mut self, tx: &mpsc::Sender<Pending>) -> Result<()> {
        self.group.finish(tx, None)
    }
}

#[cfg(test)]
pub(super) const FIRST: &[u8] = &[
    0, 0, 0, 1, 0x67, 0x42, 0xc0, 0x0a, 0xa6, 0x9e, 0x84, 0x00, 0x00, 0x03, 0x00, 0x04, 0x00, 0x00,
    0x03, 0x00, 0x52, 0x10, 0, 0, 0, 1, 0x68, 0xce, 0x3c, 0x80, 0, 0, 0, 1, 0x65, 0xb8, 0x25, 0x13,
    0xc0,
];

#[cfg(test)]
mod tests {
    use super::*;

    const NEXT: &[u8] = &[0, 0, 0, 1, 0x41, 0xe1, 0x14, 0xa0];

    #[test]
    fn preview_begins_at_idr_and_preserves_capture_times() -> Result<()> {
        let (tx, mut rx) = mpsc::channel(1);
        let mut video = Video::default();
        assert_eq!(video.accept(NEXT, 0, false, true, &tx)?, Step::Waiting);
        assert_eq!(video.accept(FIRST, 9000, true, true, &tx)?, Step::Frame);
        assert_eq!(video.accept(NEXT, 18000, true, true, &tx)?, Step::Frame);
        assert!(rx.is_empty());
        assert_eq!(video.accept(FIRST, 30000, true, true, &tx)?, Step::Preview);
        let clip = rx.try_recv().map_err(|_| Fault("no_video"))?;
        clip.waiting.end(None, 0);
        let movie = clip.movie;
        assert_eq!(movie.lengths, [9000, 12000]);
        assert_eq!(
            movie.frames[0].data.as_ref(),
            &[0, 0, 0, 5, 0x65, 0xb8, 0x25, 0x13, 0xc0]
        );
        assert_eq!(movie.frames[1].time, 9000);
        assert!(!movie.frames[1].key);
        assert_eq!((movie.format.width, movie.format.height), (16, 16));
        assert_eq!(movie.format.mime(), "avc1.42c00a");
        let packed = crate::media::parse(&movie.mp4()?.into())?;
        assert_eq!(packed.lengths, [9000, 12000]);
        assert_eq!(packed.frames.len(), 2);
        assert_eq!(&movie.stream()?[4..8], b"ftyp");
        Ok(())
    }

    #[test]
    fn missing_parameter_sets_and_packet_loss_cannot_produce_a_clip() -> Result<()> {
        let (tx, rx) = mpsc::channel(1);
        let mut video = Video::default();
        assert_eq!(
            video.accept(&FIRST[FIRST.len() - 9..], 0, true, false, &tx),
            Err(Fault("format"))
        );
        assert_eq!(video.accept(FIRST, 9000, true, false, &tx)?, Step::Frame);
        assert_eq!(
            video.accept(NEXT, 18000, false, false, &tx),
            Err(Fault("loss"))
        );
        assert_eq!(
            video.accept(&[0, 0, 0, 1, 0x68, 3], 18000, true, false, &tx),
            Err(Fault("changed_profile"))
        );
        assert!(rx.is_empty());
        Ok(())
    }
}
