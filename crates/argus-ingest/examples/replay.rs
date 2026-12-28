//! Offline comparison harness. See benchmarks/adapters for the fixture generator.
use argus_ingest::{
    homebase3,
    vivint::{self, Notice},
};
use std::hint::black_box;
use std::io::{self, Read, Write};
use std::time::Instant;

fn run<T>(warm: u32, rounds: u32, mut stage: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    for _ in 0..warm {
        black_box(stage()?);
    }
    let start = Instant::now();
    for _ in 1..rounds {
        black_box(stage()?);
    }
    let last = stage()?;
    eprintln!("{}", start.elapsed().as_nanos());
    let status = std::fs::read_to_string("/proc/self/status")?;
    let peak = status
        .lines()
        .find_map(|s| s.strip_prefix("VmHWM:"))
        .and_then(|line| line.split_whitespace().next())
        .ok_or_else(|| io::Error::other("missing peak RSS"))?;
    eprintln!("{peak}");
    Ok(last)
}

fn main() -> io::Result<()> {
    let mut args = std::env::args().skip(1);
    let mode = args.next().unwrap_or_default();
    let mut number = || {
        args.next()
            .unwrap_or_default()
            .parse::<u32>()
            .map_err(io::Error::other)
    };
    let (warm, rounds, count) = (number()?, number()?, number()?);
    let mut input = Vec::new();
    io::stdin().read_to_end(&mut input)?;
    let mut out = io::stdout().lock();
    if mode == "vivint" {
        let messages: Vec<_> = input
            .split(|&c| c == b'\n')
            .filter(|s| !s.is_empty())
            .collect();
        let result = run(warm, rounds, || {
            messages
                .iter()
                .map(|m| {
                    Ok(match vivint::notice(7, m)? {
                        None => 0,
                        Some(Notice::Motion) => 1,
                        Some(Notice::Ding) => 2,
                        Some(Notice::Thumbnail) => 3,
                        Some(Notice::Video) => 4,
                    })
                })
                .collect::<io::Result<Vec<u8>>>()
        })?;
        return out.write_all(&result);
    }
    let mut raw = input.as_slice();
    let mut frames = Vec::new();
    while !raw.is_empty() {
        let mut length = [0; 4];
        raw.read_exact(&mut length)?;
        let (frame, remaining) = raw
            .split_at_checked(u32::from_le_bytes(length) as usize)
            .ok_or_else(|| io::Error::other("short fixture"))?;
        frames.push(frame);
        raw = remaining;
    }
    if mode == "source" {
        return homebase3::assemble(&frames, count)?.write_source(out, 9000);
    }
    let (record, video) = run(warm, rounds, || {
        let record = homebase3::assemble(&frames, count)?;
        let video = record.video();
        Ok((record, video))
    })?;
    let codec = match record.codec() {
        homebase3::Codec::H264 => "h264",
        homebase3::Codec::Hevc => "h265",
    };
    let samples = record.pictures();
    eprintln!(
        "{codec} {} {}",
        samples.len(),
        samples[samples.len() - 1].stamp_ms - samples[0].stamp_ms
    );
    out.write_all(&video)
}
