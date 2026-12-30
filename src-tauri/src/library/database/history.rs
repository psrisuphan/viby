use rusqlite::{Result as SqlResult, params};

use super::{Database, library::prefixed_track_columns};
use crate::models::{TopArtist, Track};

impl Database {
    pub(crate) fn record_play_at(&self, track_id: &str, played_at: i64) -> SqlResult<()> {
        let conn = self.writer();
        conn.execute(
            "INSERT INTO play_history (track_id, played_at) VALUES (?1, ?2)",
            params![track_id, played_at],
        )?;
        // Keep only the most recent 5,000 rows to prevent unbounded growth.
        conn.execute(
            "DELETE FROM play_history WHERE id NOT IN (
                 SELECT id FROM play_history ORDER BY played_at DESC LIMIT 5000
             )",
            [],
        )?;
        Ok(())
    }

    pub fn clear_play_history(&self) -> SqlResult<()> {
        let mut conn = self.writer();
        let tx = conn.transaction()?;
        tx.execute("DELETE FROM play_history", [])?;
        tx.execute("DELETE FROM listens", [])?;
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn history_preferences(&self) -> SqlResult<(bool, bool)> {
        self.reader().query_row(
            "SELECT recording, disclosed FROM history_preferences WHERE id=1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
    }

    pub(crate) fn save_history_preferences(&self, recording: bool) -> SqlResult<()> {
        self.writer().execute(
            "UPDATE history_preferences SET recording=?1, disclosed=1 WHERE id=1",
            [recording],
        )?;
        Ok(())
    }

    pub(crate) fn checkpoint_listen(
        &self,
        id: &str,
        track: &Track,
        started_ms: i64,
        heard_ms: i64,
        reason: &str,
    ) -> SqlResult<()> {
        // SQLite applies the local rules for the start instant, including DST.
        // Freeze that offset and metadata on first insert, even across a move.
        self.writer().execute(
            "INSERT INTO listens (id, track_id, started_ms, offset_seconds, heard_ms, end_reason,
                                  title, artist, album, genre, year, duration_ms)
             VALUES (?1, ?2, ?3, unixepoch(?3/1000,'unixepoch','localtime') - ?3/1000,
                     ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
             ON CONFLICT(id) DO UPDATE SET heard_ms=excluded.heard_ms, end_reason=excluded.end_reason",
            params![id,track.id,started_ms,heard_ms,reason,track.title,track.artist,
                    track.album,track.genre,track.year,(track.duration_secs * 1000.).round() as i64],
        )?;
        Ok(())
    }

    /// Return the N most recently played distinct tracks (one entry per track).
    pub fn get_recently_played(&self, limit: usize) -> SqlResult<Vec<Track>> {
        let sql = format!(
            "SELECT {}
             FROM tracks t
             INNER JOIN play_history ph ON t.id = ph.track_id
             GROUP BY t.id
             ORDER BY MAX(ph.played_at) DESC
             LIMIT ?1",
            prefixed_track_columns("t")
        );
        let conn = self.reader();
        let mut stmt = conn.prepare(&sql)?;
        Ok(stmt
            .query_map(params![limit as i64], Self::row_to_track)?
            .collect::<SqlResult<Vec<_>>>()?)
    }

    /// Return the N artists with the most plays, with a sample track ID for artwork.
    pub fn get_top_artists_played(&self, limit: usize) -> SqlResult<Vec<TopArtist>> {
        let conn = self.reader();
        let mut stmt = conn.prepare(
            "SELECT t.artist, COUNT(*) as play_count, MIN(t.id) as artwork_track_id,
                    t.album as artwork_album, t.album_artist as artwork_album_artist
             FROM play_history ph
             INNER JOIN tracks t ON t.id = ph.track_id
             GROUP BY t.artist
             ORDER BY play_count DESC
             LIMIT ?1",
        )?;
        Ok(stmt
            .query_map(params![limit as i64], |row| {
                Ok(TopArtist {
                    name: row.get(0)?,
                    play_count: row.get(1)?,
                    artwork_track_id: row.get(2)?,
                    artwork_album: row.get(3)?,
                    artwork_album_artist: row.get(4)?,
                })
            })?
            .collect::<SqlResult<Vec<_>>>()?)
    }
}
