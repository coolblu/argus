use super::{RECORDER, scratch, stop_with_buffered_input, video};
use rusqlite::Connection;
use std::fs;
use std::process::Command;

#[test]
fn admission_confirms_the_stored_row_and_history_before_sealing()
-> Result<(), Box<dyn std::error::Error>> {
    let dir = scratch("schema-admission")?;
    assert!(stop_with_buffered_input(
        &dir,
        &super::super::video_for("0", 2)?
    )?);
    let db = Connection::open(dir.join("archive/index.sqlite"))?;
    let id: u64 = db.query_row("SELECT id FROM fragments", [], |r| r.get(0))?;
    let pending = dir.join(format!(".capture-watch/{id}.pending"));
    fs::hard_link(dir.join(format!("archive/{id}.mp4")), &pending)?;
    assert_eq!(db.execute("DELETE FROM fragments", [])?, 1);
    for (table, change) in [
        ("fragments", "DELETE FROM fragments"),
        ("fragments", "UPDATE fragments SET end90=end90+1"),
        ("history_ranges", "DELETE FROM history_ranges"),
    ] {
        db.execute_batch(&format!(
            "CREATE TRIGGER change AFTER INSERT ON {table} BEGIN {change}; END;"
        ))?;
        let result = Command::new(RECORDER).arg("recover").arg(&dir).output()?;
        assert!(!result.status.success(), "{change}");
        assert!(result.stdout.is_empty() && pending.is_file());
        assert_eq!(
            db.query_row(
                "SELECT (SELECT count(*) FROM fragments)+(SELECT count(*) FROM history_ranges)",
                [],
                |r| r.get::<_, u64>(0)
            )?,
            0
        );
        db.execute_batch("DROP TRIGGER change;")?;
    }
    super::recover(&dir)?;
    assert!(!pending.exists());
    assert_eq!(
        super::ranges(&super::coverage(&dir, "0", "2000")?),
        ["0-2000"]
    );
    drop(db);
    fs::remove_dir_all(dir)?;
    Ok(())
}

#[test]
fn migration_preserves_unrecognized_tables_and_extensions() -> Result<(), Box<dyn std::error::Error>>
{
    let dir = scratch("schema-legacy")?;
    fs::create_dir(dir.join("archive"))?;
    let path = dir.join("archive/index.sqlite");
    let legacy = "CREATE TABLE fragments(id INTEGER, init INTEGER, pos INTEGER, len INTEGER,
         crc INTEGER, start INTEGER, end INTEGER, PRIMARY KEY(id,pos)) WITHOUT ROWID;
         INSERT INTO fragments VALUES(1,1,1,1,0,0,2000);";
    for (base, change) in [
        (
            "",
            "CREATE TABLE fragments(id,init,pos,len,crc,start,end);
              INSERT INTO fragments VALUES(1,1,1,1,0,0,2000);",
        ),
        (
            legacy,
            "PRAGMA user_version=1;
              CREATE TABLE history_ranges(start INTEGER PRIMARY KEY,end INTEGER,notes TEXT);
              INSERT INTO history_ranges VALUES(0,2000,'witness');",
        ),
        (
            legacy,
            "CREATE TRIGGER custom AFTER INSERT ON fragments BEGIN SELECT 1; END;",
        ),
        (legacy, "UPDATE fragments SET pos=0;"),
        (
            "",
            "PRAGMA user_version=1;
             CREATE TABLE history_ranges(start INTEGER PRIMARY KEY, end INTEGER);
             CREATE TABLE fragments(id INTEGER, init INTEGER, pos INTEGER, len INTEGER, crc INTEGER,
                start INTEGER REFERENCES history_ranges(start) ON DELETE CASCADE, end INTEGER,
                PRIMARY KEY(id,pos)) WITHOUT ROWID;
             INSERT INTO history_ranges VALUES(17,18);
             INSERT INTO fragments VALUES(1,10,10,15,666,17,18);",
        ),
    ] {
        let db = Connection::open(&path)?;
        db.execute_batch(base)?;
        db.execute_batch(change)?;
        drop(db);
        let before = fs::read(&path)?;
        let result = Command::new(RECORDER).arg("migrate").arg(&dir).output()?;
        assert!(!result.status.success(), "{change}");
        assert_eq!(result.stdout, b"");
        assert!(fs::read(&path)? == before);
        fs::remove_file(&path)?;
    }
    fs::remove_dir_all(dir)?;
    Ok(())
}

#[test]
fn a_projection_alone_cannot_claim_coverage() -> Result<(), Box<dyn std::error::Error>> {
    let dir = scratch("schema-projection")?;
    fs::create_dir(dir.join("archive"))?;
    Connection::open(dir.join("archive/index.sqlite"))?.execute_batch(
        "PRAGMA user_version=3;
         CREATE TABLE history_ranges(start90 INTEGER PRIMARY KEY,end90 INTEGER) STRICT;
         INSERT INTO history_ranges VALUES(0,90000);",
    )?;
    let query = Command::new(RECORDER)
        .arg("history")
        .arg(&dir)
        .args(["0", "1000"])
        .output()?;
    assert!(!query.status.success());
    assert_eq!(query.stdout, b"");
    fs::remove_dir_all(dir)?;
    Ok(())
}

#[test]
fn recovery_needs_the_history_insert_trigger_before_sealing()
-> Result<(), Box<dyn std::error::Error>> {
    let dir = scratch("schema-trigger")?;
    assert!(stop_with_buffered_input(&dir, &video("0")?)?);
    let db = Connection::open(dir.join("archive/index.sqlite"))?;
    let id = db.query_row("SELECT id FROM fragments LIMIT 1", [], |r| {
        r.get::<_, u64>(0)
    })?;
    let pending = dir.join(format!(".capture-watch/{id}.pending"));
    fs::hard_link(dir.join(format!("archive/{id}.mp4")), &pending)?;
    db.execute_batch("DELETE FROM fragments; DROP TRIGGER history_insert;")?;
    let result = Command::new(RECORDER).arg("recover").arg(&dir).output()?;
    assert!(!result.status.success());
    assert_eq!(result.stdout, b"");
    assert!(pending.is_file());
    assert_eq!(
        db.query_row("SELECT count(*) FROM fragments", [], |r| r.get::<_, u64>(0))?,
        0
    );
    drop(db);
    fs::remove_dir_all(dir)?;
    Ok(())
}
