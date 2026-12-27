use super::{RECORDER, recover, scratch, stop_with_buffered_input, success};
use std::fs;
use std::process::Command;

#[test]
fn fractional_gops_survive_capture_scrub_and_native_review()
-> Result<(), Box<dyn std::error::Error>> {
    let dir = scratch("ticks")?;
    let video = success(
        Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=black:size=160x90:rate=15",
                "-frames:v",
                "87",
                "-threads",
                "1",
                "-c:v",
                "libx264",
                "-g",
                "29",
                "-bf",
                "0",
                "-mpegts_copyts",
                "1",
                "-f",
                "mpegts",
                "pipe:1",
            ])
            .output()?,
    );
    assert!(stop_with_buffered_input(&dir, &video)?);
    let query = |action: &str, args: &[&str]| {
        Command::new(RECORDER)
            .arg(action)
            .arg(&dir)
            .args(args)
            .output()
    };
    // All 87 pictures are contiguous. Project the merged run, never the
    // individual 1933 1/3 ms GOPs, onto the millisecond grid.
    assert_eq!(
        success(query("history", &["0", "5801"])?),
        b"indexed 0..5800 ms\nunknown 5800..5801 ms\n"
    );
    for action in ["verify", "coverage"] {
        let report = String::from_utf8(success(query(action, &["--ticks90k", "0", "522001"])?))?;
        let mut rows = report.lines();
        for expected in [" 0 174000", " 174000 348000", " 348000 522000"] {
            let row = rows.next().ok_or("missing GOP")?;
            assert!(
                row.starts_with("fragment90k archive/") && row.ends_with(expected),
                "{row}"
            );
        }
        assert_eq!(
            rows.collect::<Vec<_>>(),
            ["unknown 522000..522001 ticks90k"]
        );
        let ms = query(action, &["0", "5800"])?;
        assert!(!ms.status.success());
        assert!(String::from_utf8_lossy(&ms.stderr).contains("--ticks90k"));
    }
    let pixels = success(query("review", &["--ticks90k", "174000", "348000"])?);
    let frame = pixels
        .strip_prefix(b"frames90k 1 160 90\n")
        .ok_or("expected one picture")?;
    assert_eq!(&frame[..8], &174_000_u64.to_le_bytes());
    assert_eq!(frame.len(), 8 + 160 * 90 * 3 / 2);
    assert!(frame[8..8 + 160 * 90].iter().all(|&y| y == 16));
    let wrong = query("review", &["--ticks90k", "174000", "348001"])?;
    assert!(!wrong.status.success());
    assert_eq!(wrong.stdout, b"");
    fs::remove_dir_all(dir)?;
    Ok(())
}

#[test]
fn one_missing_tick_costs_a_whole_millisecond_in_coarse_history()
-> Result<(), Box<dyn std::error::Error>> {
    let dir = scratch("narrow-gap")?;
    fs::create_dir(dir.join("archive"))?;
    recover(&dir)?;
    let db = rusqlite::Connection::open(dir.join("archive/index.sqlite"))?;
    db.execute_batch(
        "INSERT INTO fragments VALUES (NULL,1,1,1,1,1,0,3000),(NULL,2,1,1,1,1,3001,9001),
                     (NULL,3,1,1,1,1,9100,9110);",
    )?;
    let history = |args: &[&str]| {
        Command::new(RECORDER)
            .arg("history")
            .arg(&dir)
            .args(args)
            .output()
    };
    assert_eq!(
        success(history(&["0", "102"])?),
        b"indexed 0..33 ms\nunknown 33..34 ms\nindexed 34..100 ms\nunknown 100..102 ms\n"
    );
    assert_eq!(
        success(history(&["--ticks90k", "2999", "3002"])?),
        b"indexed 2999..3000 ticks90k\nunknown 3000..3001 ticks90k\nindexed 3001..3002 ticks90k\n"
    );
    for args in [
        &["0", "102481911520608621"][..],
        &["--ticks90k", "0", "9223372036854775808"],
    ] {
        let result = history(args)?;
        assert!(!result.status.success());
        assert_eq!(result.stdout, b"");
    }
    drop(db);
    fs::remove_dir_all(dir)?;
    Ok(())
}

#[test]
fn migration_is_offline_atomic_and_preserves_the_source_clock()
-> Result<(), Box<dyn std::error::Error>> {
    for (old, new) in [(1, 3), (2, 4)] {
        let dir = scratch("clock-migration")?;
        fs::create_dir(dir.join("archive"))?;
        let stage = dir.join(".capture-watch");
        fs::create_dir(&stage)?;
        let db = rusqlite::Connection::open(dir.join("archive/index.sqlite"))?;
        db.execute_batch(
            "CREATE TABLE fragments(id INTEGER,init INTEGER,pos INTEGER,len INTEGER,crc INTEGER,
                start INTEGER,end INTEGER, PRIMARY KEY(id,pos)) WITHOUT ROWID;
            CREATE TABLE history_ranges(start INTEGER PRIMARY KEY,end INTEGER);
            INSERT INTO history_ranges VALUES(0,5000);
            INSERT INTO fragments VALUES(8,25,175,35,7,1000,2000),(8,25,210,43,8,2500,3000);",
        )?;
        db.pragma_update(None, "user_version", old)?;
        let run = |cmd| Command::new(RECORDER).arg(cmd).arg(&dir).output();
        assert!(!run("recover")?.status.success());
        let lock = fs::File::open(&stage)?;
        lock.lock()?;
        let blocked = run("migrate")?;
        assert!(!blocked.status.success());
        assert!(String::from_utf8_lossy(&blocked.stderr).contains("camera lock"));
        drop(lock);
        let version = || db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0));
        for mutation in [
            "end=102481911520608621",
            "end=3000.25",
            "end=2500",
            "start=-1",
            "len='bad'",
        ] {
            db.execute(
                &format!("UPDATE fragments SET {mutation} WHERE pos=210"),
                [],
            )?;
            assert!(!run("migrate")?.status.success(), "{mutation}");
            assert_eq!(version()?, old);
            // The invalid length fails during the copy, after schema edits.
            assert_eq!(
                db.query_row("SELECT end FROM history_ranges", [], |r| r.get::<_, i64>(0))?,
                5000
            );
            db.execute(
                "UPDATE fragments SET start=2500,end=3000,len=43 WHERE pos=210",
                [],
            )?;
        }
        success(run("migrate")?);
        assert_eq!(version()?, new);
        assert_eq!(
            db.query_row(
                "SELECT id,init,pos,len,crc,start90,end90 FROM fragments WHERE pos=210",
                [],
                |r| Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, i64>(3)?,
                    r.get::<_, i64>(4)?,
                    r.get::<_, i64>(5)?,
                    r.get::<_, i64>(6)?
                ))
            )?,
            (8, 25, 210, 43, 8, 225_000, 270_000)
        );
        let out = Command::new(RECORDER)
            .arg("history")
            .arg(&dir)
            .args(["1000", "3000"])
            .output()?;
        assert_eq!(
            success(out),
            b"indexed 1000..2000 ms\nunknown 2000..2500 ms\nindexed 2500..3000 ms\n"
        );
        assert!(!run("migrate")?.status.success());
        drop(db);
        fs::remove_dir_all(dir)?;
    }
    Ok(())
}

#[test]
fn version_zero_with_unrelated_tables_is_not_an_empty_archive()
-> Result<(), Box<dyn std::error::Error>> {
    let dir = scratch("unrelated-db")?;
    fs::create_dir(dir.join("archive"))?;
    let path = dir.join("archive/index.sqlite");
    rusqlite::Connection::open(&path)?
        .execute_batch("CREATE TABLE witness(n); INSERT INTO witness VALUES(42);")?;
    let before = fs::read(&path)?;
    for action in ["migrate", "recover"] {
        let result = Command::new(RECORDER).arg(action).arg(&dir).output()?;
        assert!(!result.status.success(), "{action}");
        assert!(fs::read(&path)? == before);
    }
    fs::remove_dir_all(dir)?;
    Ok(())
}
