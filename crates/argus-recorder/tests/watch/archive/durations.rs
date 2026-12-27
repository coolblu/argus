use super::{RECORDER, coverage, ranges, recover, scratch, success};
use std::fs;
use std::io;
use std::path::Path;
use std::process::Command;

// The last sample has no successor to corroborate its end. FFmpeg can
// return the nominal 9000 ticks when the file explicitly declares one.
fn short_tail(count: u32, epoch: &str) -> io::Result<Vec<u8>> {
    Ok(success(
        Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=160x96:rate=10",
                "-frames:v",
                &count.to_string(),
                "-threads",
                "1",
                "-c:v",
                "libx264",
                "-g",
                "20",
                "-bf",
                "0",
                "-sc_threshold",
                "0",
                "-bsf:v",
                &format!(r"setts=time_base=1/90000:pts=PTS*9000:dts=DTS*9000:duration=if(eq(N\,{}\)\,1\,9000)", count - 1),
                "-movie_timescale", "90000",
                "-output_ts_offset", epoch,
                "-video_track_timescale",
                "90000",
                "-movflags",
                "+frag_keyframe+delay_moov+default_base_moof+skip_trailer",
                "-f",
                "mp4",
                "pipe:1",
            ])
            .output()?,
    ))
}

fn stage(dir: &Path, id: u8, bytes: &[u8]) -> io::Result<()> {
    let path = dir.join(format!("archive/{id}.mp4"));
    fs::write(&path, bytes)?;
    fs::hard_link(path, dir.join(format!(".capture-watch/{id}.pending")))?;
    recover(dir)
}

#[test]
fn explicit_durations_override_the_default_even_on_the_last_picture()
-> Result<(), Box<dyn std::error::Error>> {
    let dir = scratch("explicit-duration")?;
    fs::create_dir(dir.join("archive"))?;
    recover(&dir)?;
    let mut bytes = short_tail(40, "0")?;
    let field = |name: &[u8]| bytes.windows(4).rposition(|w| w == name);
    let sample = field(b"mdat").ok_or("missing mdat")? - 12;
    let default = field(b"tfhd").ok_or("missing tfhd")? + 12;
    assert_eq!(&bytes[sample..sample + 4], &1_u32.to_be_bytes());
    assert_eq!(&bytes[default..default + 4], &9000_u32.to_be_bytes());
    stage(&dir, 1, &bytes)?;
    assert_eq!(
        ranges(&coverage(&dir, "0", "4000")?),
        ["0-2000", "unknown 2000..4000 ms"]
    );

    bytes[sample..sample + 4].copy_from_slice(&9000_u32.to_be_bytes());
    bytes[default..default + 4].copy_from_slice(&1_u32.to_be_bytes());
    stage(&dir, 2, &bytes)?;
    assert_eq!(ranges(&coverage(&dir, "2000", "4000")?), ["2000-4000"]);
    fs::remove_dir_all(dir)?;
    Ok(())
}

#[test]
fn fresh_decode_refuses_a_conflicting_single_picture_with_a_matching_index_checksum()
-> Result<(), Box<dyn std::error::Error>> {
    let dir = scratch("default-duration")?;
    fs::create_dir(dir.join("archive"))?;
    recover(&dir)?;
    let short = short_tail(21, "0")?;
    let field = short
        .windows(4)
        .rposition(|w| w == b"tfhd")
        .ok_or("missing tfhd")?
        + 12;
    assert_eq!(&short[field..field + 4], &1_u32.to_be_bytes());
    let mut intact = short.clone();
    intact[field..field + 4].copy_from_slice(&9000_u32.to_be_bytes());
    stage(&dir, 1, &intact)?;
    let query = |action| {
        Command::new(RECORDER)
            .arg(action)
            .arg(&dir)
            .args(["2000", "2100"])
            .output()
    };
    assert!(success(query("review")?).starts_with(b"frames 1 160 96\n"));

    // Reproduce an index built before the duration check. CRC-only coverage
    // still sees the stored bytes, but neither fresh decode may attest to them.
    let db = rusqlite::Connection::open(dir.join("archive/index.sqlite"))?;
    let (init, pos): (usize, usize) =
        db.query_row("SELECT init,pos FROM fragments WHERE pos>init", [], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })?;
    fs::write(dir.join("archive/1.mp4"), &short)?;
    let crc = crc32fast::hash(&[&short[..init], &short[pos..]].concat());
    assert_eq!(
        db.execute("UPDATE fragments SET crc=? WHERE pos>init", [crc])?,
        1
    );
    drop(db);
    assert_eq!(ranges(&coverage(&dir, "2000", "2100")?), ["2000-2100"]);
    let verify = query("verify")?;
    assert!(!verify.status.success());
    assert_eq!(verify.stdout, b"unknown 2000..2100 ms\n");
    let review = query("review")?;
    assert!(!review.status.success());
    assert_eq!(review.stdout, [] as [u8; 0]);
    fs::remove_dir_all(dir)?;
    Ok(())
}

#[test]
fn a_movie_edit_and_unsigned_decode_start_must_survive_the_decoder_clock()
-> Result<(), Box<dyn std::error::Error>> {
    let dir = scratch("edit-clock")?;
    fs::create_dir(dir.join("archive"))?;
    recover(&dir)?;
    let mut bytes = short_tail(1, "1770000000")?;
    let field = |name: &[u8]| bytes.windows(4).position(|w| w == name);
    let duration = field(b"tfhd").ok_or("missing tfhd")? + 12;
    let time = field(b"tfdt").ok_or("missing tfdt")? + 8;
    let edit = field(b"elst").ok_or("missing elst")?;
    let origin = 159_300_000_000_000_u64;
    assert_eq!(&bytes[edit + 12..edit + 20], &origin.to_be_bytes());
    assert_eq!(&bytes[duration..duration + 4], &1_u32.to_be_bytes());
    bytes[duration..duration + 4].copy_from_slice(&9_000_u32.to_be_bytes());
    bytes[time..time + 8].copy_from_slice(&1_u64.to_be_bytes());
    stage(&dir, 1, &bytes)?;

    // The high-bit decode time becomes -1 in a signed demuxer. An
    // unsupported edit version can drop the entire Unix offset.
    let mut high = bytes.clone();
    high[time..time + 8].copy_from_slice(&u64::MAX.to_be_bytes());
    stage(&dir, 2, &high)?;
    let mut unknown = bytes.clone();
    unknown[edit + 4] = 2;
    stage(&dir, 3, &unknown)?;
    let mut shifted = bytes.clone();
    shifted[edit + 40..edit + 48].copy_from_slice(&1_u64.to_be_bytes());
    stage(&dir, 4, &shifted)?;
    // At this valid boundary some demuxers silently wrap the timestamp.
    // Admit it only if the decoder actually preserved the full clock.
    let end = i64::MAX.unsigned_abs();
    bytes[time..time + 8].copy_from_slice(&(end - origin - 9_000).to_be_bytes());
    stage(&dir, 5, &bytes)?;
    let db = rusqlite::Connection::open(dir.join("archive/index.sqlite"))?;
    let actual = db
        .prepare("SELECT id,start90,end90 FROM fragments ORDER BY id")?
        .query_map([], |r| {
            Ok((
                r.get::<_, u64>(0)?,
                r.get::<_, u64>(1)?,
                r.get::<_, u64>(2)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let control = (1, origin + 1, origin + 9_001);
    assert!(
        actual == [control] || actual == [control, (5, end - 9_000, end)],
        "{actual:?}"
    );
    drop(db);
    fs::remove_dir_all(dir)?;
    Ok(())
}
