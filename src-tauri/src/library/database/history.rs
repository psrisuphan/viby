use rusqlite::{Result as SqlResult, params};

use super::{Database, library::prefixed_track_columns};
use crate::models::{TopArtist, Track};

impl Database {
    pub fn record_play(&self, track_id: &str) -> SqlResult<()> {
        self.record_play_at(track_id, crate::utils::current_unix_timestamp_seconds())
    }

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

    #[cfg(test)]
    pub(crate) fn play_history_track_ids_for_test(&self) -> SqlResult<Vec<String>> {
        let conn = self.reader();
        let mut stmt = conn.prepare("SELECT track_id FROM play_history ORDER BY id")?;
        Ok(stmt
            .query_map([], |row| row.get(0))?
            .collect::<SqlResult<Vec<_>>>()?)
    }

    #[cfg(test)]
    pub(crate) fn play_history_entries_for_test(&self) -> SqlResult<Vec<(String, i64)>> {
        let conn = self.reader();
        let mut stmt = conn.prepare("SELECT track_id, played_at FROM play_history ORDER BY id")?;
        Ok(stmt
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<SqlResult<Vec<_>>>()?)
    }

    pub fn clear_play_history(&self) -> SqlResult<()> {
        self.writer().execute("DELETE FROM play_history", [])?;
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
