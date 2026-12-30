use super::*;
use crate::library::play_history::{End, PlayHistoryWriter};
use std::process::Command;

impl Database {
    pub(crate) fn listens_for_test(&self) -> Vec<(i64, bool, String)> {
        self.reader()
            .prepare("SELECT heard_ms, qualifies, end_reason FROM listens ORDER BY rowid")
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
            .unwrap()
            .collect::<SqlResult<_>>()
            .unwrap()
    }
}

#[test]
fn v10_upgrade_preserves_home_views_and_listens_survive_rescan_and_removal() {
    let dir = test_database_dir();
    let path = dir.join("library.db");
    let mut track = sample_track("A", "/music/a.flac");
    {
        let db = Database::open(&path).unwrap();
        db.upsert_track(&track).unwrap();
        db.record_play(&track.id).unwrap();
        db.execute_batch_for_test(
            "DROP TABLE listens; DROP TABLE history_preferences; PRAGMA user_version=10;",
        )
        .unwrap();
    }
    {
        let db = Database::open(&path).unwrap();
        assert_eq!(db.get_recently_played(10).unwrap()[0].id, "A");
        assert_eq!(db.get_top_artists_played(10).unwrap()[0].play_count, 1);
        assert!(db.listens_for_test().is_empty());
        db.checkpoint_listen("one", &track, 1700000000000, 1000, "interrupted")
            .unwrap();
        track.title = "Retagged".into();
        db.upsert_track(&track).unwrap();
        db.delete_track("A").unwrap();
        db.checkpoint_listen("one", &track, 1700000000000, 30000, "finished")
            .unwrap();
        let count: i64 = db
            .reader()
            .query_row(
                "SELECT count(*) FROM listens
             WHERE title='Track A' AND artist='Test Artist' AND album='Test Album'
               AND genre='Rock' AND year=2024 AND duration_ms=200000 AND qualifies",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(count, 1);
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn threshold_repeat_privacy_clear_and_nonblocking_recording() {
    let db = open_in_memory();
    let mut track = sample_track("A", "/music/a.flac");
    db.upsert_track(&track).unwrap();
    let writer = PlayHistoryWriter::new(db.clone()).unwrap();
    assert_eq!(writer.preferences(), (true, false, false));
    db.with_writer_lock_for_test(|| {
        for (length, ms, reason) in [
            (200., 29999, End::Skipped),
            (200., 30000, End::Stopped),
            (25., 12499, End::Skipped),
            (25., 12500, End::Finished),
        ] {
            track.duration_secs = length;
            let meter = writer.meter(&track).unwrap();
            for _ in 0..ms {
                meter.sample(1000);
            }
            meter.finish(reason);
        }
    });
    writer.flush_for_test();
    assert_eq!(
        db.listens_for_test(),
        [
            (29999, false, "skipped".into()),
            (30000, true, "stopped".into()),
            (12499, false, "skipped".into()),
            (12500, true, "finished".into())
        ]
    );
    let active = writer.meter(&track).unwrap();
    active.sample(1);
    writer.configure(true, true).unwrap();
    active.sample(1);
    writer.try_record_play("A", "private").unwrap();
    let hidden = writer.meter(&track).unwrap();
    hidden.sample(1);
    writer.configure(true, false).unwrap();
    hidden.sample(1);
    writer.flush_for_test();
    assert!(db.get_recently_played(1).unwrap().is_empty());
    assert_eq!(db.listens_for_test().len(), 5);
    assert_eq!(
        db.listens_for_test()[4],
        (1000, false, "recording_disabled".into())
    );
    let current = writer.meter(&track).unwrap();
    current.sample(1);
    writer.try_record_play("A", "public").unwrap();
    writer.flush_for_test();
    assert_eq!(db.listens_for_test().len(), 6);
    writer.clear_history().unwrap();
    current.sample(1);
    current.finish(End::Finished);
    writer.configure(false, true).unwrap();
    writer.shutdown();
    let writer = PlayHistoryWriter::new(db.clone()).unwrap();
    assert_eq!(writer.preferences(), (false, false, true));
    writer.meter(&track).unwrap().sample(1);
    writer.try_record_play("A", "off").unwrap();
    writer.shutdown();
    assert!(db.listens_for_test().is_empty());
    assert!(db.get_recently_played(1).unwrap().is_empty());
}

#[test]
fn abrupt_exit_recovers_periodic_checkpoint() {
    const CHILD: &str = "VIBY_LISTEN_CHILD";
    if let Some(path) = std::env::var_os(CHILD) {
        let db = Database::open(path).unwrap();
        let writer = PlayHistoryWriter::new(db.clone()).unwrap();
        let meter = writer.meter(&sample_track("A", "/music/a.flac")).unwrap();
        for seconds in [1, 32] {
            for _ in 0..seconds {
                meter.sample(1);
            }
            let deadline = std::time::Instant::now() + Duration::from_secs(8);
            while db
                .listens_for_test()
                .first()
                .is_none_or(|row| row.0 < seconds * 1000)
            {
                assert!(std::time::Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        for _ in 0..9 {
            meter.sample(1);
        }
        std::process::exit(42);
    }
    let dir = test_database_dir();
    let path = dir.join("library.db");
    let status = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", std::thread::current().name().unwrap()])
        .env(CHILD, &path)
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(42));
    let rows = Database::open(path).unwrap().listens_for_test();
    assert_eq!(rows, [(33000, true, "interrupted".into())]);
    std::fs::remove_dir_all(dir).unwrap();
}

#[cfg(unix)]
#[test]
fn captures_both_local_hours_across_dst() {
    if std::env::var_os("VIBY_DST_TEST").is_none() {
        assert!(
            Command::new(std::env::current_exe().unwrap())
                .args(["--exact", std::thread::current().name().unwrap()])
                .env("VIBY_DST_TEST", "1")
                .env("TZ", "America/New_York")
                .status()
                .unwrap()
                .success()
        );
        return;
    }
    let db = open_in_memory();
    for (time, offset) in [
        ("2025-11-02 05:30:00", -14400),
        ("2025-11-02 06:30:00", -18000),
    ] {
        let start: i64 = db
            .reader()
            .query_row("SELECT unixepoch(?1)*1000", [time], |r| r.get(0))
            .unwrap();
        db.checkpoint_listen(time, &sample_track("a", "a"), start, 1, "finished")
            .unwrap();
        let result: (i32, String) = db
            .reader()
            .query_row(
                "SELECT offset_seconds,time(started_ms/1000+offset_seconds,'unixepoch')
             FROM listens WHERE id=?1",
                [time],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(result, (offset, "01:30:00".into()));
    }
}

#[test]
#[ignore = "storage measurement for 365 days at 50 songs per day"]
fn simulated_listening_year() {
    let db = open_in_memory();
    let size = || {
        db.reader()
            .query_row(
                "SELECT page_count*page_size FROM pragma_page_count(),pragma_page_size()",
                [],
                |r| r.get::<_, i64>(0),
            )
            .unwrap()
    };
    let before = size();
    for day in 0..365 {
        for song in 0..50 {
            let id = uuid::Uuid::new_v4().to_string();
            let track = sample_track(&format!("song-{}", (day * 50 + song) % 1500), "a");
            db.checkpoint_listen(
                &id,
                &track,
                1700000000000 + day * 86400000 + song * 240000,
                200000,
                "finished",
            )
            .unwrap();
        }
    }
    assert_eq!(db.listens_for_test().len(), 18250);
    println!(
        "Incremental SQLite bytes for 18,250 listens: {}",
        size() - before
    );
}
