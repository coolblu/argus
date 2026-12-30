use super::super::invalid;
use super::{decode, readable_i420};
use ffmpeg_next::{self as av, frame::Video};
use std::fs::File;
use std::io::{self, Seek};
use std::ops::Range;
use std::os::fd::AsRawFd;
use std::path::Path;
use std::time::{Duration, Instant};

use crate::fragment::native::{Native, Picture};

fn compare_row(source: &[u16], expected: &[u8]) -> bool {
    if source.len() != expected.len() {
        return false;
    }
    let (words, tail) = source.as_chunks::<32>();
    let (bytes, rest) = expected.as_chunks::<32>();
    for (wide, narrow) in words.iter().zip(bytes) {
        let mut difference = 0;
        for i in 0..32 {
            difference |= wide[i] ^ u16::from(narrow[i]);
        }
        if difference != 0 {
            return false;
        }
    }
    tail.iter().zip(rest).all(|(&a, &b)| a == u16::from(b))
}

fn compare_hevc(frame: &rusty_h265::Frame, reference: &Video) -> io::Result<()> {
    let picture = &frame.picture;
    if (frame.width, frame.height) != (reference.width() as usize, reference.height() as usize) {
        return Err(invalid("shadow HEVC size differs"));
    }
    let (x, y, _, _) = picture.crop;
    for (i, plane) in picture.planes.iter().enumerate() {
        let scale = if i == 0 { 1 } else { 2 };
        let width = reference.plane_width(i) as usize;
        let left = x / scale;
        for (n, row) in rows(reference, i).enumerate() {
            let offset = (y / scale + n) * plane.stride + left;
            if !plane
                .data
                .get(offset..offset + width)
                .is_some_and(|data| compare_row(data, row))
            {
                return Err(invalid("shadow HEVC pixels differ"));
            }
        }
    }
    Ok(())
}

fn rows(frame: &Video, i: usize) -> impl Iterator<Item = &[u8]> {
    frame
        .data(i)
        .chunks_exact(frame.stride(i))
        .take(frame.plane_height(i) as usize)
        .map(move |row| &row[..frame.plane_width(i) as usize])
}

fn compare_avc(planes: [&[u8]; 3], reference: &Video) -> io::Result<()> {
    for (i, data) in planes.into_iter().enumerate() {
        let width = reference.plane_width(i) as usize;
        if data.len() != width * reference.plane_height(i) as usize
            || !data.chunks_exact(width).eq(rows(reference, i))
        {
            return Err(invalid("shadow H.264 pixels differ"));
        }
    }
    Ok(())
}

fn compare(
    path: &Path,
    receive: std::sync::mpsc::Receiver<(Video, u64)>,
) -> io::Result<(Range<u64>, u64, Duration)> {
    let input = File::open(path)?;
    let mut native = Native::open(&input)?;
    let mut count = 0_u64;
    let mut cost = Duration::ZERO;
    for (picture, pts) in receive {
        let begin = Instant::now();
        let (frame, time) = native
            .next()?
            .ok_or_else(|| invalid("missing shadow picture"))?;
        if time != pts {
            return Err(invalid("shadow timestamp differs"));
        }
        match &frame {
            Picture::Avc(f) => {
                if (f.width, f.height) != (picture.width() as usize, picture.height() as usize) {
                    return Err(invalid("shadow AVC size differs"));
                }
                compare_avc([&f.y, &f.u, &f.v], &picture)?;
            }
            Picture::Hevc(f) => compare_hevc(f, &picture)?,
        }
        native.recycle(frame);
        cost += begin.elapsed();
        count += 1;
    }

    if native.next()?.is_some() {
        return Err(invalid("extra shadow picture"));
    }
    Ok((native.span(), count, cost))
}

pub(super) fn checked(
    path: &Path,
    frame: &mut Video,
    mut observe: impl FnMut(&mut Video, u64, bool) -> io::Result<()>,
) -> Result<Range<u64>, Box<dyn std::error::Error>> {
    let (send, receive) = std::sync::mpsc::sync_channel(1);
    let (reference, comparison) = std::thread::scope(|scope| {
        let reader = scope.spawn(move || compare(path, receive));
        let mut sender = Some(send);
        let result = decode(path, frame, Some(1), move |picture, pts, first| {
            if !readable_i420(picture) {
                return Err(io::Error::other("shadow requires I420"));
            }
            observe(picture, pts, first)?;
            if let Some(tx) = &sender
                && tx
                    .send((std::mem::replace(picture, Video::empty()), pts))
                    .is_err()
            {
                sender = None;
            }
            Ok(())
        });
        (result, reader.join())
    });
    let span = reference?;
    let (actual, count, cost) = comparison
        .map_err(|_| io::Error::other("shadow reader failed"))?
        .map_err(io::Error::other)?;
    if actual != span {
        return Err(io::Error::other("shadow span differs").into());
    }
    eprintln!("shadow_frames={count} compare_us={}", cost.as_micros());
    Ok(span)
}

pub(in crate::archive) fn export(mut input: File, expected: &Range<u64>) -> io::Result<()> {
    av::init().map_err(io::Error::other)?;
    let path = format!("/proc/self/fd/{}", input.as_raw_fd());
    let span = checked(Path::new(&path), &mut Video::empty(), |_, _, _| Ok(()))
        .map_err(|e| invalid(&e.to_string()))?;
    if &span != expected {
        return Err(invalid("shadow time mismatch"));
    }
    input.rewind()?;
    io::copy(&mut input, &mut io::stdout().lock())?;
    Ok(())
}

#[test]
fn row_comparison_checks_upper_bits_and_tail() {
    for len in [0, 1, 31, 32, 33, 64, 65, 127, 128, 129, 1920] {
        let expected = vec![91_u8; len];
        let mut source = vec![91_u16; len];
        assert!(compare_row(&source, &expected));
        for i in 0..len {
            source[i] += 256;
            assert!(!compare_row(&source, &expected));
            source[i] -= 256;
        }
        source.push(91);
        assert!(!compare_row(&source, &expected));
    }
}
