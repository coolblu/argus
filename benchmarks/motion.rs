#![forbid(unsafe_code)]

#[path = "../crates/argus-home/src/motion_grid.rs"]
mod grid;

use grid::{CELLS, Grid};
use std::{
    hint::black_box,
    io::{self, Read, Write},
    time::Instant,
};

fn main() -> io::Result<()> {
    let mut bytes = Vec::new();
    io::stdin().take(128 << 20).read_to_end(&mut bytes)?;
    let (images, rest) = bytes.as_chunks::<CELLS>();
    assert!(!images.is_empty() && rest.is_empty());
    let args = std::env::args()
        .skip(1)
        .map(|v| v.parse::<usize>().expect("integer"))
        .collect::<Vec<_>>();
    let [period, passes, batch] = args[..] else {
        panic!("sequence, iterations, batch")
    };
    assert!(period > 0 && batch > 0 && (1..=200).contains(&passes));
    assert!(period.is_multiple_of(batch) && images.len().is_multiple_of(period));
    let mut values = Vec::with_capacity(images.len() / batch * passes);
    let mut decisions = Vec::with_capacity(images.len());
    let mut checksum = 0_u64;
    for pass in 0..=passes {
        for seq in images.chunks_exact(period) {
            let mut grid = Grid::default();
            grid.clear();
            for frames in seq.chunks_exact(batch) {
                let start = Instant::now();
                let mut bits = 0_u64;
                for frame in frames {
                    let decision = grid.changed(black_box(frame), 4500);
                    bits = bits.wrapping_mul(3).wrapping_add(u64::from(decision));
                    if pass == 0 {
                        decisions.push(u8::from(decision));
                    }
                }
                checksum = checksum.wrapping_add(black_box(bits));
                let ns = start.elapsed().as_nanos();
                if pass != 0 {
                    values.push(u32::try_from(ns).unwrap_or(u32::MAX));
                }
            }
        }
    }
    black_box(checksum);
    let mut out = io::BufWriter::new(io::stdout().lock());
    out.write_all(&decisions)?;
    for value in values {
        out.write_all(&value.to_le_bytes())?;
    }
    out.flush()
}
