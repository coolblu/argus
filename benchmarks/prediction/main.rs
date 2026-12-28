//! Compare complete, pre-split Annex B access units with an independent pixel oracle.
mod predict;
use predict::{Chain, Result};
use rusty_h264_common::nal::find_start_code;
use std::{
    env, fs,
    io::{self, Write},
    sync::mpsc,
    thread,
    time::Instant,
};

fn parse(mut bytes: &[u8]) -> Result<Vec<&[u8]>> {
    let mut packets = Vec::new();
    while !bytes.is_empty() {
        let head = bytes.first_chunk::<12>().ok_or("short header")?;
        let n = u32::from_le_bytes(head[..4].try_into()?) as usize;
        let pts = i64::from_le_bytes(head[4..].try_into()?);
        if pts != i64::try_from(packets.len())? * 9_000 {
            return Err("discontinuous 10 fps test input".into());
        }
        let (body, tail) = bytes[12..].split_at_checked(n).ok_or("bad length")?;
        packets.push(body);
        bytes = tail;
    }
    if packets.is_empty() {
        return Err("empty input".into());
    }
    Ok(packets)
}

fn decode(
    packets: &[&[u8]],
    mut observe: impl FnMut([&[u8]; 3]) -> Result<()>,
) -> Result<(u64, u64)> {
    let mut decoder = Chain::default();
    for au in packets {
        let (f, height) = decoder.picture(au)?;
        let n = f.width * height;
        observe([&f.y[..n], &f.u[..n / 4], &f.v[..n / 4]])?;
    }
    Ok((decoder.moved, decoder.residuals))
}

// Stop at the first slice header. Scanning the rest of each payload
// here would serialize part of the work that the workers already do.
fn au_is_idr(au: &[u8]) -> bool {
    let mut at = 0;
    while let Some(prefix) = find_start_code(au, at) {
        let Some(&header) = au.get(prefix + 3) else {
            break;
        };
        match header & 31 {
            5 => return true,
            1 => return false,
            _ => at = prefix + 4,
        }
    }
    false
}

// Split the backlog only at independent refresh pictures. Each shard still
// validates its opener and every reference. Never split an inter chain.
fn parallel(
    packets: &[&[u8]],
    workers: usize,
    emit: bool,
    out: &mut impl Write,
) -> Result<(u64, u64)> {
    let mut starts = vec![0];
    for (index, au) in packets.iter().enumerate().skip(1) {
        if au_is_idr(au) {
            starts.push(index);
        }
    }
    let groups = starts.len();
    starts.push(packets.len());
    let lanes = workers.min(groups);
    thread::scope(|scope| {
        let mut jobs = Vec::with_capacity(lanes);
        for lane in 0..lanes {
            let shard =
                &packets[starts[lane * groups / lanes]..starts[(lane + 1) * groups / lanes]];
            // The byte oracle consumes shards in order with at most one
            // pending picture per thread. Timing mode never stages pixels.
            let (send, recv) = mpsc::sync_channel::<Vec<u8>>(0);
            let job = scope.spawn(move || {
                decode(shard, |f| {
                    if emit {
                        let mut frame = Vec::with_capacity(f.iter().map(|p| p.len()).sum());
                        for plane in f {
                            frame.extend_from_slice(plane);
                        }
                        send.send(frame)?;
                    } else {
                        std::hint::black_box(f);
                    }
                    Ok(())
                })
            });
            jobs.push((recv, job));
        }
        let mut totals = (0, 0);
        for (recv, job) in jobs {
            for frame in recv {
                out.write_all(&frame)?;
            }
            let (moved, residuals) = job.join().map_err(|_| "decoder thread failed")??;
            totals.0 += moved;
            totals.1 += residuals;
        }
        Ok(totals)
    })
}

fn main() -> Result<()> {
    let mut args = env::args().skip(1);
    let wire = fs::read(args.next().ok_or("missing input")?)?;
    let packets = parse(&wire)?;
    let emit = match args.next().as_deref() {
        Some("pixels") => true,
        Some("time") => false,
        _ => return Err("expected pixels or time".into()),
    };
    let workers = args
        .next()
        .map(|s| s.parse::<usize>())
        .transpose()?
        .unwrap_or(1);
    if workers == 0
        || workers > thread::available_parallelism()?.get().max(2)
        || args.next().is_some()
    {
        return Err("expected a positive worker count within the CPU budget".into());
    }
    let mut out = io::BufWriter::new(io::stdout().lock());
    let start = Instant::now();
    let (moved, residuals) = if workers > 1 {
        parallel(&packets, workers, emit, &mut out)?
    } else {
        decode(&packets, |f| {
            if emit {
                for p in f {
                    out.write_all(p)?;
                }
            } else {
                std::hint::black_box(f);
            }
            Ok(())
        })?
    };
    out.flush()?;
    eprintln!(
        "{} {} {moved} {residuals}",
        packets.len(),
        start.elapsed().as_micros(),
    );
    Ok(())
}
