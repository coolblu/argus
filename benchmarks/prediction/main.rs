//! Compare complete, pre-split Annex B access units with an independent pixel oracle.
mod predict;
use predict::{Chain, Result};
use std::{
    env, fs,
    io::{self, Write},
    time::Instant,
};

fn main() -> Result<()> {
    let mut args = env::args().skip(1);
    let wire = fs::read(args.next().ok_or("missing input")?)?;
    let mut bytes = &wire[..];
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
    let emit = match args.next().as_deref() {
        Some("pixels") => true,
        Some("time") => false,
        _ => return Err("expected pixels or time".into()),
    };
    let mut out = io::BufWriter::new(io::stdout().lock());
    let start = Instant::now();
    let mut decoder = Chain::default();
    for au in &packets {
        let f = decoder.picture(au)?;
        if emit {
            for p in [&f.y, &f.u, &f.v] {
                out.write_all(p)?;
            }
        } else {
            std::hint::black_box(f);
        }
    }
    out.flush()?;
    eprintln!(
        "{} {} {} {}",
        packets.len(),
        start.elapsed().as_micros(),
        decoder.moved,
        decoder.residuals
    );
    Ok(())
}
