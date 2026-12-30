use crate::{
    fault::{Fault, Result},
    media::{Format, Movie},
    observe,
};
use axum::body::Bytes;
use jpeg_encoder::{ColorType, Encoder};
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
    let sample = |index: usize| {
        if ten {
            pixels[index * 2] >> 2 | (pixels[index * 2 + 1] << 6)
        } else {
            pixels[index]
        }
    };
    let [xx, xy, _, yx, yy, _, _, _, _] = *matrix;
    let (dw, dh) = if xx == 0 { (h, w) } else { (w, h) };
    let ow = dw.min(640).min(720 * dw / dh).max(1);
    let oh = (dh * ow / dw).clamp(1, 720);
    let axis = |col, row, v1, v2, len| {
        let (p, sign) = if v1 == 0 { (row, v2) } else { (col, v1) };
        if sign == 65536 { p } else { len - 1 - p }
    };
    let mut packed = Vec::with_capacity(ow * oh * 3);
    for row in 0..oh {
        let dy = row * dh / oh;
        for col in 0..ow {
            let dx = col * dw / ow;
            let x = axis(dx, dy, xx, xy, w);
            let y = axis(dx, dy, yx, yy, h);
            let ci = area + (y / 2) * (w / 2) + (x / 2);
            packed.extend([
                channel(sample(y * w + x), 16, 219),
                channel(sample(ci), 128, 224),
                channel(sample(ci + area / 4), 128, 224),
            ]);
        }
    }
    let mut jpeg = Vec::new();
    Encoder::new(&mut jpeg, 84)
        .encode(
            &packed,
            u16::try_from(ow)?,
            u16::try_from(oh)?,
            ColorType::Ycbcr,
        )
        .map_err(|_| FAILED)?;
    Ok(jpeg)
}

async fn run(exe: &Path, data: Bytes, poster: bool) -> Result<std::process::Output> {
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
    pub(super) video: Bytes,
    pub(super) poster: Bytes,
    pub(super) duration: u64,
    pub(super) width: u16,
    pub(super) height: u16,
    pub(super) codec: &'static str,
    pub(super) depth: u8,
    pub(super) frames: usize,
}

pub(super) struct Preview {
    pub(super) poster: Bytes,
    pub(super) depth: u8,
}

impl Preview {
    pub(super) fn archive(&self, movie: &Movie) -> Result<Checked> {
        Ok(Checked {
            video: observe::start("pack").result(movie.mp4())?.into(),
            poster: self.poster.clone(),
            duration: movie.duration(),
            width: movie.format.width,
            height: movie.format.height,
            codec: movie.format.codec,
            depth: self.depth,
            frames: movie.frames.len(),
        })
    }
}

pub(super) async fn check(exe: &Path, movie: &Movie, mut poster: Option<Bytes>) -> Result<Preview> {
    let mut depth = None;
    for group in &movie.groups {
        let data = Bytes::from(observe::start("index").result(movie.indexed(group.clone()))?);
        let weight = data.len() as u64;
        let stage = observe::start(if movie.format.codec == "hevc" {
            "verify_hevc"
        } else {
            "verify_h264"
        });
        let result = run(exe, data, poster.is_none()).await.and_then(|out| {
            let ten = summary(&out.stderr, &movie.format, group.len())?;
            if *depth.get_or_insert(ten) != ten || (poster.is_some() && !out.stdout.is_empty()) {
                return Err(FAILED);
            }
            Ok((out, ten))
        });
        stage.end(result.as_ref().err().map(|e| e.0), weight);
        let (out, ten) = result?;
        if poster.is_none() {
            poster = Some(
                observe::start("thumbnail")
                    .result(thumbnail(
                        &out.stdout,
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
        poster: poster.ok_or(FAILED)?,
        depth: if depth == Some(true) { 10 } else { 8 },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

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
