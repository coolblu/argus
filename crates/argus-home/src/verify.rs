use crate::{
    fault::{Fault, Result},
    media::{Format, Movie},
    motion, observe,
};
use axum::body::Bytes;
use jpeg_encoder::{Encoder, ImageBuffer, JpegColorType};
use rustix::fs::{MemfdFlags, memfd_create};
use std::{
    fs::File,
    io::{Seek, Write},
    path::Path,
    process::Stdio,
    time::Duration,
};
use tokio::{process::Command, time::timeout};

const FAILED: Fault = Fault("verification");

fn channel(v: u8, center: i32, extent: i32) -> u8 {
    let base = if center == 16 { 0 } else { 128 };
    u8::try_from(((i32::from(v) - center) * 255 / extent + base).clamp(0, 255)).unwrap_or_default()
}

fn channel_levels(center: i32, extent: i32) -> [u8; 256] {
    let mut table = [0; 256];
    for v in 0..=u8::MAX {
        table[usize::from(v)] = channel(v, center, extent);
    }
    table
}

struct Thumbnail<'a> {
    pixels: &'a [u8],
    area: usize,
    ten: bool,
    width: u16,
    height: u16,
    luma: [u8; 256],
    chroma: [u8; 256],
    columns: Vec<(usize, usize)>,
    rows: Vec<(usize, usize)>,
}

impl Thumbnail<'_> {
    fn line<const TEN: bool>(&self, row: usize, buffers: &mut [Vec<u8>; 4]) {
        let (top, uv) = self.rows[row];
        let sample = |i: usize| {
            usize::from(if TEN {
                self.pixels[2 * i] >> 2 | self.pixels[2 * i + 1] << 6
            } else {
                self.pixels[i]
            })
        };
        let [ys, cb, cr, _] = buffers;
        ys.extend(
            self.columns
                .iter()
                .map(|&(x, _)| self.luma[sample(top + x)]),
        );
        cb.extend(
            self.columns
                .iter()
                .map(|&(_, x)| self.chroma[sample(self.area + uv + x)]),
        );
        cr.extend(
            self.columns
                .iter()
                .map(|&(_, x)| self.chroma[sample(self.area + self.area / 4 + uv + x)]),
        );
    }
}

impl ImageBuffer for Thumbnail<'_> {
    fn get_jpeg_color_type(&self) -> JpegColorType {
        JpegColorType::Ycbcr
    }
    fn width(&self) -> u16 {
        self.width
    }
    fn height(&self) -> u16 {
        self.height
    }
    fn fill_buffers(&self, row: u16, buffers: &mut [Vec<u8>; 4]) {
        if self.ten {
            self.line::<true>(usize::from(row), buffers);
        } else {
            self.line::<false>(usize::from(row), buffers);
        }
    }
}

fn thumbnail(
    pixels: &[u8],
    width: u16,
    height: u16,
    ten: bool,
    matrix: &[u32; 9],
) -> Result<Vec<u8>> {
    let w = usize::from(width);
    let h = usize::from(height);
    let area = w * h;
    if area == 0 || pixels.len() != area * 3 / 2 * if ten { 2 } else { 1 } {
        return Err(FAILED);
    }
    let [xx, xy, _, yx, yy, _, _, _, _] = *matrix;
    let rotated = xx == 0;
    let (dw, dh, across, down) = if rotated {
        (h, w, yx, xy)
    } else {
        (w, h, xx, yy)
    };
    let ow = dw.min(640).min(720 * dw / dh).max(1);
    let oh = (dh * ow / dw).clamp(1, 720);
    let axis = |count: usize, length: usize, sign: u32, vertical: bool| {
        (0..count)
            .map(|i| {
                let p = i * length / count;
                let p = if sign == 65536 { p } else { length - 1 - p };
                if vertical {
                    (p * w, p / 2 * (w / 2))
                } else {
                    (p, p / 2)
                }
            })
            .collect()
    };
    let image = Thumbnail {
        pixels,
        area,
        ten,
        width: u16::try_from(ow)?,
        height: u16::try_from(oh)?,
        luma: channel_levels(16, 219),
        chroma: channel_levels(128, 224),
        columns: axis(ow, dw, across, rotated),
        rows: axis(oh, dh, down, !rotated),
    };
    let mut jpeg = Vec::new();
    Encoder::new(&mut jpeg, 84)
        .encode_image(image)
        .map_err(|_| FAILED)?;
    Ok(jpeg)
}

async fn run(exe: &Path, data: Bytes, poster: bool, sample: bool) -> Result<std::process::Output> {
    let input = tokio::task::spawn_blocking(move || -> Result<File> {
        let mut file = File::from(
            memfd_create("argus-check", MemfdFlags::CLOEXEC).map_err(|_| Fault("storage"))?,
        );
        file.write_all(&data)?;
        file.rewind()?;
        Ok(file)
    })
    .await??;
    let mut cmd = Command::new("/usr/bin/prlimit");
    cmd.env_clear()
        .kill_on_drop(true)
        .args(["--core=0", "--as=1610612736", "--cpu=45", "--"])
        .arg(exe)
        .arg(if poster {
            "index-poster"
        } else {
            "index-check"
        })
        .arg("/proc/self/fd/0")
        .stdin(Stdio::from(input));
    if sample {
        cmd.env("ARGUS_POSTER_GRID", "48x27");
    }
    let out = timeout(Duration::from_secs(48), cmd.output())
        .await
        .map_err(|_| Fault("timeout"))?
        .map_err(|_| Fault("reader"))?;
    if !out.status.success() {
        return Err(FAILED);
    }
    Ok(out)
}

fn summary(out: &[u8], format: &Format, count: usize) -> Result<bool> {
    let ten = out.starts_with(b"depth=10 ");
    let line = out.strip_prefix(b"depth=10 ").unwrap_or(out);
    let expected = format!(
        "frames={count} width={} height={} indexed\n",
        format.width, format.height
    );
    if line != expected.as_bytes() || (ten && format.codec != "hevc") {
        return Err(FAILED);
    }
    Ok(ten)
}

pub(super) struct Checked {
    pub(super) timing: Option<crate::library::Timing>,
    pub(super) video: Bytes,
    pub(super) poster: Bytes,
    pub(super) duration: u64,
    pub(super) width: u16,
    pub(super) height: u16,
    pub(super) codec: &'static str,
    pub(super) depth: u8,
    pub(super) frames: usize,
    pub(super) motion: Option<motion::Events>,
}

pub(super) struct Preview {
    pub(super) samples: Bytes,
    pub(super) poster: Bytes,
    pub(super) depth: u8,
}

impl Preview {
    pub(super) fn archive(&self, movie: &Movie) -> Result<Checked> {
        Ok(Checked {
            timing: None,
            video: observe::start("pack").result(movie.mp4())?.into(),
            poster: self.poster.clone(),
            duration: movie.duration(),
            width: movie.format.width,
            height: movie.format.height,
            codec: movie.format.codec,
            depth: self.depth,
            frames: movie.frames.len(),
            motion: None,
        })
    }
}

fn split_samples(data: &mut Bytes, size: usize, count: usize) -> Result<Bytes> {
    if data.len() == size {
        return Ok(Bytes::new());
    }
    if data
        .get(size..)
        .and_then(|tail| tail.strip_prefix(b"AGLUMA01"))
        .is_none_or(|cells| cells.len() != count * motion::CELLS)
    {
        return Err(FAILED);
    }
    let mut tail = data.split_off(size);
    Ok(tail.split_off(8))
}

pub(super) async fn check(
    exe: &Path,
    movie: &Movie,
    mut poster: Option<Bytes>,
    capture: bool,
) -> Result<Preview> {
    let mut depth = None;
    let mut samples = Bytes::new();
    let sample = capture && poster.is_none() && movie.groups.len() == 1 && movie.scale == 90_000;
    for group in &movie.groups {
        let data = Bytes::from(observe::start("index").result(movie.indexed(group.clone()))?);
        let weight = data.len() as u64;
        let stage = observe::start(if movie.format.codec == "hevc" {
            "verify_hevc"
        } else {
            "verify_h264"
        });
        let result = run(exe, data, poster.is_none(), sample)
            .await
            .and_then(|out| {
                let ten = summary(&out.stderr, &movie.format, group.len())?;
                if *depth.get_or_insert(ten) != ten || (poster.is_some() && !out.stdout.is_empty())
                {
                    return Err(FAILED);
                }
                Ok((out, ten))
            });
        stage.end(result.as_ref().err().map(|e| e.0), weight);
        let (out, ten) = result?;
        if poster.is_none() {
            let mut pixels = Bytes::from(out.stdout);
            if sample {
                let size = usize::from(movie.format.width) * usize::from(movie.format.height) * 3
                    / 2
                    * if ten { 2 } else { 1 };
                samples = split_samples(&mut pixels, size, group.len())?;
            }
            poster = Some(
                observe::start("thumbnail")
                    .result(thumbnail(
                        &pixels,
                        movie.format.width,
                        movie.format.height,
                        ten,
                        &movie.format.matrix,
                    ))?
                    .into(),
            );
        }
    }
    Ok(Preview {
        samples,
        poster: poster.ok_or(FAILED)?,
        depth: if depth == Some(true) { 10 } else { 8 },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn poster_trailer_is_optional_but_must_match_the_grid_and_picture_count() -> Result<()> {
        let mut poster = Bytes::from_static(&[30; 6]);
        assert!(split_samples(&mut poster, 6, 2)?.is_empty());
        let mut bytes = vec![30; 6];
        bytes.extend_from_slice(b"AGLUMA01");
        bytes.extend_from_slice(&[80; 1296]);
        bytes.extend_from_slice(&[12; 1296]);
        let data = Bytes::from(bytes);
        assert_eq!(split_samples(&mut data.clone(), 6, 1), Err(FAILED));
        assert_eq!(split_samples(&mut data.clone(), 7, 2), Err(FAILED));
        assert_eq!(
            split_samples(&mut data.slice(..data.len() - 1), 6, 2),
            Err(FAILED)
        );
        let mut combined = data;
        let samples = split_samples(&mut combined, 6, 2)?;
        assert_eq!(combined, poster);
        assert_eq!(&samples[..1296], &[80; 1296]);
        assert_eq!(&samples[1296..], &[12; 1296]);
        Ok(())
    }

    #[test]
    fn thumbnail_preserves_the_limited_range_conversion_and_chroma_orientation() -> Result<()> {
        for (center, extent, offset) in [(16, 219, 0), (128, 224, 128)] {
            for (i, v) in channel_levels(center, extent).into_iter().enumerate() {
                let expected = ((i32::try_from(i)? - center) * 255 / extent + offset).clamp(0, 255);
                assert_eq!(i32::from(v), expected);
            }
        }
        let pixels = [16, 235, 126, 17, 36, 122, 203, 56, 42, 83, 132, 218];
        let turned = [36, 16, 122, 235, 203, 126, 56, 17, 42, 83, 132, 218];
        let rotate = [0, 65536, 0, 0xffff_0000, 0, 0, 0, 0, 0x4000_0000];
        assert_eq!(
            thumbnail(&pixels, 4, 2, false, &rotate)?,
            thumbnail(&turned, 2, 4, false, &crate::media::IDENTITY)?
        );
        Ok(())
    }

    #[test]
    fn preview_rejects_short_buffers_and_preserves_ten_bit_values() -> Result<()> {
        assert_eq!(
            thumbnail(&[0; 5], 2, 2, false, &crate::media::IDENTITY),
            Err(FAILED)
        );
        assert_eq!(
            thumbnail(&[0; 11], 2, 2, true, &crate::media::IDENTITY),
            Err(FAILED)
        );
        let bytes = [16u8, 64, 180, 235, 91, 139];
        let words = bytes
            .iter()
            .flat_map(|v| (u16::from(*v) << 2).to_le_bytes())
            .collect::<Vec<_>>();
        let jpeg = thumbnail(&bytes, 2, 2, false, &crate::media::IDENTITY)?;
        assert_eq!(jpeg[..2], [255, 216]);
        assert_eq!(
            jpeg,
            thumbnail(&words, 2, 2, true, &crate::media::IDENTITY)?
        );
        Ok(())
    }
}
