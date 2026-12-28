//! Session-boundary tests. No vendor account, network or real identifiers.
use argus_ingest::{
    Camera, Inbox, homebase3,
    vivint::{Notice, notice},
};
use std::{fs, io, path::Path};

#[test]
fn hints_respect_identity_precedence_and_the_exact_update_shape() -> io::Result<()> {
    for (message, expected) in [
        (r#"{"_id":7,"vdt":true}"#, Some(Notice::Motion)),
        (r#"{"_id":7,"act":"camera","s":0}"#, Some(Notice::Motion)),
        (r#"{"_id":7,"dng":1,"vdt":true}"#, Some(Notice::Ding)),
        (
            r#"{"_id":7,"ctd":"2026-01-01","dng":1}"#,
            Some(Notice::Thumbnail),
        ),
        (r#"{"t":9,"_id":7}"#, Some(Notice::Video)),
        (r#"{"t":9,"_id":8}"#, None),
        (r#"{"_id":7,"vdt":false}"#, None),
        (r#"{"_id":7,"act":"camera","s":0,"ol":true}"#, None),
    ] {
        assert_eq!(notice(7, message.as_bytes())?, expected);
    }
    assert!(notice(7, br#"{"vdt":true}"#).is_err());
    Ok(())
}

#[test]
fn unavailable_history_is_distinct_from_an_empty_page() -> io::Result<()> {
    let mut inbox = Inbox::open(
        Path::new(":memory:"),
        Camera::Vivint {
            panel: "fixture",
            device: 7,
        },
    )?;
    assert!(inbox.reconcile(br#"{"his":null}"#).is_err());
    assert_eq!(inbox.reconcile(br#"{"his":[]}"#)?.queued, 0);
    Ok(())
}

#[test]
fn panel_context_identifies_a_clip_only_when_the_primary_id_is_blank() -> io::Result<()> {
    let mut inbox = Inbox::open(
        Path::new(":memory:"),
        Camera::Vivint {
            panel: "fixture",
            device: 7,
        },
    )?;
    let page = br#"{"his":[{"_id":"other","did":"8","pnlctx":{"did":7}},
                     {"_id":"ours","did":"","pnlctx":{"did":"7"}},null]}"#;
    let merged = inbox.reconcile(page)?;
    assert_eq!(merged.queued, 1);
    assert_eq!(merged.rejected, 1);
    let pending = inbox
        .next_due(0)?
        .ok_or_else(|| io::Error::other("lost camera event"))?;
    assert_eq!(pending.reference(), "ours");
    Ok(())
}

#[test]
fn an_interrupted_download_and_a_late_event_survive_restart() -> io::Result<()> {
    let parent = std::env::temp_dir().join(format!("argus-history-{}", std::process::id()));
    fs::create_dir(&parent)?;
    let db = parent.join("jobs.sqlite");
    let camera = Camera::Vivint {
        panel: "fixture",
        device: 7,
    };
    let page = br#"{"his":[{"_id":"other","did":8},{"_id":"new","did":"7","thu":"never-store-me"},
                         {"_id":"new","did":7},{"icon":"system"}]}"#;
    {
        let mut inbox = Inbox::open(&db, camera)?;
        assert_eq!(inbox.reconcile(page)?.queued, 1);
        let job = inbox
            .next_due(0)?
            .ok_or_else(|| io::Error::other("lost new clip"))?;
        assert_eq!(job.reference(), "new");
        // Simulate a worker exit before any playback receipt.
    }
    assert!(!fs::read(&db)?.windows(14).any(|s| s == b"never-store-me"));
    assert!(
        Inbox::open(
            &db,
            Camera::Vivint {
                panel: "different",
                device: 7
            }
        )
        .is_err()
    );
    let mut inbox = Inbox::open(&db, camera)?;
    let new = inbox
        .next_due(1)?
        .ok_or_else(|| io::Error::other("missing retry"))?;
    assert_eq!(new.reference(), "new");
    new.defer(100)?;
    assert_eq!(inbox.reconcile(page)?.queued, 0);
    assert_eq!(
        inbox
            .reconcile(br#"{"his":[{"_id":"older","pnlctx":{"did":7}}]}"#)?
            .queued,
        1
    );
    let older = inbox
        .next_due(2)?
        .ok_or_else(|| io::Error::other("late clip blocked"))?;
    assert_eq!(older.reference(), "older");
    older.confirm_verified()?;
    assert!(inbox.next_due(99)?.is_none());
    let due = inbox
        .next_due(100)?
        .ok_or_else(|| io::Error::other("retry lost"))?;
    assert_eq!(due.reference(), "new");
    due.confirm_verified()?;
    drop(inbox);
    let mut restored = Inbox::open(&db, camera)?;
    assert_eq!(restored.reconcile(page)?.queued, 0);
    assert!(restored.next_due(101)?.is_none());
    drop(restored);
    fs::remove_dir_all(parent)
}

const CLIP: &str = "/zx/hdd_data0/Camera02/202612/20261210121212/20261210121212.zxvideo";
fn page(frames: u32) -> serde_json::Result<Vec<u8>> {
    serde_json::to_vec(
        &serde_json::json!([{"table_name":"history_record_info","payload":[
            {"device_sn":"other","frame_num":5},{"device_sn":"fixture","frame_num":frames,"storage_path":CLIP}
        ]}]),
    )
}

#[test]
fn a_longer_station_copy_invalidates_an_earlier_receipt() -> io::Result<()> {
    let path = std::env::temp_dir().join(format!("argus-station-{}.sqlite", std::process::id()));
    let camera = Camera::HomeBase3 {
        station: "base",
        device: "fixture",
        channel: 2,
    };
    let mut input = Inbox::open(&path, camera)?;
    let worker = Inbox::open(&path, camera)?;
    assert_eq!(input.reconcile(&page(0)?)?.queued, 0);
    assert_eq!(input.reconcile(&page(20)?)?.queued, 1);
    let job = worker
        .next_due(0)?
        .ok_or_else(|| io::Error::other("no initial clip"))?;
    assert_eq!(job.frames(), Some(20));
    assert_eq!(input.reconcile(&page(30)?)?.queued, 1);
    assert!(job.confirm_verified().is_err());
    let job = worker
        .next_due(1)?
        .ok_or_else(|| io::Error::other("lost extension"))?;
    assert_eq!(job.reference(), CLIP);
    assert_eq!(job.frames(), Some(30));
    job.confirm_verified()?;
    assert_eq!(input.reconcile(&page(20)?)?.queued, 0);
    assert!(worker.next_due(2)?.is_none());
    assert_eq!(input.reconcile(&page(40)?)?.queued, 1);
    drop(input);
    drop(worker);
    fs::remove_file(path)
}

#[test]
fn a_bad_station_reference_cannot_block_a_valid_neighbor() -> io::Result<()> {
    let mut inbox = Inbox::open(
        Path::new(":memory:"),
        Camera::HomeBase3 {
            station: "base",
            device: "fixture",
            channel: 2,
        },
    )?;
    for bad in [
        CLIP.replace("Camera02", "Camera01"),
        CLIP.replace("202612/", "202611/"),
        CLIP.replace("hdd_data0", "unknown"),
    ] {
        let rows = serde_json::json!([{"table_name":"history_record_info","payload":[
            {"device_sn":"fixture","storage_path":CLIP,"frame_num":20},
            {"device_sn":"fixture","storage_path":bad,"frame_num":20}
        ]}]);
        assert_eq!(inbox.reconcile(&serde_json::to_vec(&rows)?)?.rejected, 1);
        let job = inbox
            .next_due(1)?
            .ok_or_else(|| io::Error::other("lost adjacent valid recording"))?;
        assert_eq!(job.reference(), CLIP);
    }
    Ok(())
}

fn frame(seq: u16, stamp: u64, key: bool, body: &[u8]) -> io::Result<Vec<u8>> {
    let mut msg = vec![0; 22];
    msg[..4].copy_from_slice(
        &u32::try_from(body.len())
            .map_err(io::Error::other)?
            .to_le_bytes(),
    );
    msg[4] = u8::from(key);
    msg[6..8].copy_from_slice(&seq.to_le_bytes());
    msg[14..].copy_from_slice(&stamp.to_le_bytes());
    msg.extend_from_slice(body);
    Ok(msg)
}

#[test]
fn split_picture_wrap_and_original_clock_are_preserved() -> io::Result<()> {
    let mut body = vec![0, 0, 1, 0x40, 1];
    body.resize(400_000, 42);
    let start = frame(65535, 2000, true, &body)?;
    let tail = frame(65535, 2030, true, &[5, 6, 7])?;
    let next = frame(0, 2100, false, &[0, 0, 0, 1, 2, 8])?;
    let chunks = [start.as_slice(), &tail, &next];
    let output = homebase3::assemble(&chunks, 2)?;
    assert_eq!(output.codec(), homebase3::Codec::Hevc);
    assert_eq!(output.pictures()[0].stamp_ms, 2000);
    assert_eq!(output.pictures()[1].offset, 400_003);
    assert_eq!(output.pictures()[1].stamp_ms, 2100);
    body.extend_from_slice(&[5, 6, 7, 0, 0, 0, 1, 2, 8]);
    assert!(output.video() == body);
    assert!(homebase3::assemble(&[&start, &next], 2).is_err());
    assert!(homebase3::assemble(&[&start, &tail], 2).is_err());
    assert!(homebase3::assemble(&[&tail, &next], 2).is_err());
    assert!(homebase3::assemble(&[&start], 1).is_err());
    Ok(())
}

#[test]
fn reject_sequence_loss_and_never_publish_a_synthetic_clock() -> io::Result<()> {
    let key = frame(12, 5000, true, &[0, 0, 0, 1, 0x67, 1])?;
    let p = frame(13, 5067, false, &[0, 0, 1, 0x41, 2])?;
    let gap = frame(15, 5200, false, &[0, 0, 1, 0x41, 3])?;
    let mut wire = Vec::new();
    let chunks = [key.as_slice(), &p];
    let video = homebase3::assemble(&chunks, 2)?;
    assert_eq!(video.pictures()[1].stamp_ms, 5067);
    assert!(video.write_source(&mut wire, 6000).is_err());
    assert!(video.write_source(&mut wire, 9000).is_err());
    assert_eq!(wire, [] as [u8; 0]);
    assert!(homebase3::assemble(&[&key, &p, &gap], 3).is_err());
    assert!(homebase3::assemble(&[&key, &p, &p], 3).is_err());
    assert!(homebase3::assemble(&[&key, &p[..p.len() - 1]], 2).is_err());
    Ok(())
}
