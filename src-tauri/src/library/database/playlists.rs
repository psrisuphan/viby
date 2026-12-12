use rusqlite::{Result as SqlResult, params};
use std::collections::HashSet;

use super::{Database, library::prefixed_track_columns};
#[cfg(test)]
use crate::models::Track;
use crate::models::{Playlist, PlaylistEntry};

impl Database {
    pub fn create_playlist(&self, playlist: &Playlist) -> SqlResult<()> {
        self.writer().execute(
            "INSERT INTO playlists (id, name, created_at, updated_at) VALUES (?1,?2,?3,?4)",
            params![
                playlist.id,
                playlist.name,
                playlist.created_at,
                playlist.updated_at
            ],
        )?;
        Ok(())
    }

    pub fn get_playlists(&self) -> SqlResult<Vec<Playlist>> {
        let conn = self.reader();
        let mut stmt = conn.prepare(
            "SELECT p.id, p.name, p.created_at, p.updated_at, COUNT(pt.id) as track_count
             FROM playlists p
             LEFT JOIN playlist_tracks pt ON p.id = pt.playlist_id
             GROUP BY p.id
             ORDER BY p.name COLLATE NOCASE",
        )?;
        Ok(stmt
            .query_map([], |row| {
                Ok(Playlist {
                    id: row.get(0)?,
                    name: row.get(1)?,
                    created_at: row.get(2)?,
                    updated_at: row.get(3)?,
                    track_count: row.get(4)?,
                })
            })?
            .collect::<SqlResult<Vec<_>>>()?)
    }

    pub fn delete_playlist(&self, id: &str) -> SqlResult<()> {
        self.writer()
            .execute("DELETE FROM playlists WHERE id=?1", params![id])?;
        Ok(())
    }

    pub fn rename_playlist(&self, id: &str, new_name: &str) -> SqlResult<()> {
        let now = crate::utils::current_timestamp();
        self.writer().execute(
            "UPDATE playlists SET name=?1, updated_at=?2 WHERE id=?3",
            params![new_name, now, id],
        )?;
        Ok(())
    }

    #[cfg(test)]
    pub fn get_playlist_tracks(&self, playlist_id: &str) -> SqlResult<Vec<Track>> {
        Ok(self
            .get_playlist_entries(playlist_id)?
            .into_iter()
            .map(|entry| entry.track)
            .collect())
    }

    pub fn get_playlist_entries(&self, playlist_id: &str) -> SqlResult<Vec<PlaylistEntry>> {
        let sql = format!(
            "SELECT {}, pt.id AS entry_id, pt.position AS entry_position
             FROM tracks t
             INNER JOIN playlist_tracks pt ON t.id = pt.track_id
             WHERE pt.playlist_id=?1
             ORDER BY pt.position, pt.id",
            prefixed_track_columns("t")
        );
        let conn = self.reader();
        let mut stmt = conn.prepare(&sql)?;
        Ok(stmt
            .query_map(params![playlist_id], |row| {
                Ok(PlaylistEntry {
                    id: row.get("entry_id")?,
                    track: Self::row_to_track(row)?,
                    position: row.get::<_, u32>("entry_position")?,
                })
            })?
            .collect::<SqlResult<Vec<_>>>()?)
    }

    pub fn add_tracks_to_playlist(&self, playlist_id: &str, track_ids: &[String]) -> SqlResult<()> {
        let conn = self.writer();
        let tx = conn.unchecked_transaction()?;
        let max_pos: i64 = tx.query_row(
            "SELECT COALESCE(MAX(position), -1) FROM playlist_tracks WHERE playlist_id=?1",
            params![playlist_id],
            |row| row.get(0),
        )?;
        {
            let mut stmt = tx.prepare(
                "INSERT INTO playlist_tracks (id, playlist_id, track_id, position)
                 VALUES (?1,?2,?3,?4)",
            )?;
            for (position, track_id) in (max_pos + 1..).zip(track_ids) {
                stmt.execute(params![
                    uuid::Uuid::new_v4().to_string(),
                    playlist_id,
                    track_id,
                    position
                ])?;
            }
        }
        let now = crate::utils::current_timestamp();
        tx.execute(
            "UPDATE playlists SET updated_at=?1 WHERE id=?2",
            params![now, playlist_id],
        )?;
        tx.commit()
    }

    pub fn remove_playlist_entry(&self, playlist_id: &str, entry_id: &str) -> SqlResult<()> {
        let conn = self.writer();
        let tx = conn.unchecked_transaction()?;
        if tx.execute(
            "DELETE FROM playlist_tracks WHERE playlist_id=?1 AND id=?2",
            params![playlist_id, entry_id],
        )? != 1
        {
            return Err(rusqlite::Error::InvalidQuery);
        }
        let now = crate::utils::current_timestamp();
        tx.execute(
            "UPDATE playlists SET updated_at=?1 WHERE id=?2",
            params![now, playlist_id],
        )?;
        tx.commit()
    }

    pub fn reorder_playlist(&self, playlist_id: &str, entry_ids: &[String]) -> SqlResult<()> {
        let conn = self.writer();
        let tx = conn.unchecked_transaction()?;
        let current = {
            let mut stmt = tx.prepare("SELECT id FROM playlist_tracks WHERE playlist_id=?1")?;
            stmt.query_map(params![playlist_id], |row| row.get::<_, String>(0))?
                .collect::<SqlResult<HashSet<_>>>()?
        };
        let requested: HashSet<&String> = entry_ids.iter().collect();
        if requested.len() != entry_ids.len()
            || requested.len() != current.len()
            || !entry_ids.iter().all(|id| current.contains(id))
        {
            return Err(rusqlite::Error::InvalidQuery);
        }

        {
            let mut stmt = tx
                .prepare("UPDATE playlist_tracks SET position=?1 WHERE playlist_id=?2 AND id=?3")?;
            for (position, entry_id) in entry_ids.iter().enumerate() {
                stmt.execute(params![position as i64, playlist_id, entry_id])?;
            }
        }
        let now = crate::utils::current_timestamp();
        if tx.execute(
            "UPDATE playlists SET updated_at=?1 WHERE id=?2",
            params![now, playlist_id],
        )? != 1
        {
            return Err(rusqlite::Error::InvalidQuery);
        }
        tx.commit()
    }
}
