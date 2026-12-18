use rusqlite::{Result as SqlResult, params};
use std::collections::{HashMap, HashSet};

use super::{Database, TrackFingerprint};
use crate::library::path_identity;
use crate::models::{Album, Artist, Track, TrackEqOverride};

pub(super) const TRACK_ID_QUERY_CHUNK_SIZE: usize = 500;

const TRACK_COLUMNS: &str = "id,title,artist,album,album_artist,genre,year,track_number,
                    disc_number,duration_secs,file_path,file_size,replaygain_track_gain,
                    replaygain_track_peak,normalization_source,file_modified_unix,date_added";

const UPSERT_TRACK: &str = "INSERT INTO tracks
             (id, title, artist, album, album_artist, genre, year, track_number,
              disc_number, duration_secs, file_path, file_size, replaygain_track_gain,
              replaygain_track_peak, normalization_source, file_modified_unix, date_added)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17)
             ON CONFLICT(id) DO UPDATE SET
                title=excluded.title,
                artist=excluded.artist,
                album=excluded.album,
                album_artist=excluded.album_artist,
                genre=excluded.genre,
                year=excluded.year,
                track_number=excluded.track_number,
                disc_number=excluded.disc_number,
                duration_secs=excluded.duration_secs,
                file_path=excluded.file_path,
                file_size=excluded.file_size,
                replaygain_track_gain=excluded.replaygain_track_gain,
                replaygain_track_peak=excluded.replaygain_track_peak,
                normalization_source=excluded.normalization_source,
                file_modified_unix=excluded.file_modified_unix";

impl Database {
    // =========================================================================
    // Track operations
    // =========================================================================

    pub fn upsert_track(&self, track: &Track) -> SqlResult<()> {
        self.writer().execute(
            UPSERT_TRACK,
            params![
                track.id,
                track.title,
                track.artist,
                track.album,
                track.album_artist,
                track.genre,
                track.year,
                track.track_number,
                track.disc_number,
                track.duration_secs,
                track.file_path,
                track.file_size,
                track.replaygain_track_gain,
                track.replaygain_track_peak,
                track.normalization_source,
                track.file_modified_unix,
                track.date_added,
            ],
        )?;
        Ok(())
    }

    /// Insert a batch of tracks inside a single transaction — much faster than
    /// calling `upsert_track` in a loop for large libraries.
    pub fn upsert_tracks_batch(&self, tracks: &[Track]) -> SqlResult<()> {
        let conn = self.writer();
        let tx =
            rusqlite::Transaction::new_unchecked(&conn, rusqlite::TransactionBehavior::Immediate)?;
        {
            let mut stmt = tx.prepare(UPSERT_TRACK)?;
            for track in tracks {
                stmt.execute(params![
                    track.id,
                    track.title,
                    track.artist,
                    track.album,
                    track.album_artist,
                    track.genre,
                    track.year,
                    track.track_number,
                    track.disc_number,
                    track.duration_secs,
                    track.file_path,
                    track.file_size,
                    track.replaygain_track_gain,
                    track.replaygain_track_peak,
                    track.normalization_source,
                    track.file_modified_unix,
                    track.date_added,
                ])?;
            }
        }
        tx.commit()
    }

    pub fn get_all_file_paths(&self) -> SqlResult<Vec<String>> {
        let conn = self.reader();
        let mut stmt = conn.prepare("SELECT file_path FROM tracks")?;
        Ok(stmt
            .query_map([], |row| row.get(0))?
            .collect::<SqlResult<Vec<_>>>()?)
    }

    pub fn get_track_fingerprints(&self) -> SqlResult<Vec<TrackFingerprint>> {
        let conn = self.reader();
        let mut stmt = conn
            .prepare("SELECT id,file_path,file_size,file_modified_unix,date_added FROM tracks")?;
        Ok(stmt
            .query_map([], |row| {
                Ok(TrackFingerprint {
                    id: row.get(0)?,
                    file_path: row.get(1)?,
                    file_size: row.get(2)?,
                    file_modified_unix: row.get(3)?,
                    date_added: row.get(4)?,
                })
            })?
            .collect::<SqlResult<Vec<_>>>()?)
    }

    pub fn get_tracks_missing_normalization(&self) -> SqlResult<Vec<Track>> {
        let sql = format!(
            "SELECT {TRACK_COLUMNS}
             FROM tracks
             WHERE replaygain_track_gain IS NULL
             ORDER BY artist COLLATE NOCASE, album COLLATE NOCASE, disc_number, track_number"
        );
        let conn = self.reader();
        let mut stmt = conn.prepare(&sql)?;
        Ok(stmt
            .query_map([], Self::row_to_track)?
            .collect::<SqlResult<Vec<_>>>()?)
    }

    pub fn update_track_normalization(
        &self,
        id: &str,
        gain_db: f32,
        peak: f32,
        source: &str,
    ) -> SqlResult<()> {
        self.writer().execute(
            "UPDATE tracks
             SET replaygain_track_gain=?1,
                 replaygain_track_peak=?2,
                 normalization_source=?3
             WHERE id=?4",
            params![gain_db, peak, source, id],
        )?;
        Ok(())
    }

    pub fn get_track_eq_override(&self, track_id: &str) -> SqlResult<Option<TrackEqOverride>> {
        let conn = self.reader();
        let mut stmt = conn.prepare(
            "SELECT track_id, enabled, preamp_db, gains_json, updated_at
             FROM track_eq_overrides
             WHERE track_id=?1",
        )?;
        let mut rows = stmt.query_map(params![track_id], |row| {
            let gains_json: String = row.get(3)?;
            let gains = serde_json::from_str::<Vec<f32>>(&gains_json).unwrap_or_default();
            Ok(TrackEqOverride {
                track_id: row.get(0)?,
                enabled: row.get::<_, i64>(1)? != 0,
                preamp_db: row.get(2)?,
                gains,
                updated_at: row.get(4)?,
            })
        })?;
        match rows.next() {
            Some(r) => Ok(Some(r?)),
            None => Ok(None),
        }
    }

    pub fn save_track_eq_override(&self, override_: &TrackEqOverride) -> SqlResult<()> {
        let gains_json =
            serde_json::to_string(&override_.gains).unwrap_or_else(|_| "[]".to_string());
        self.writer().execute(
            "INSERT INTO track_eq_overrides
             (track_id, enabled, preamp_db, gains_json, updated_at)
             VALUES (?1,?2,?3,?4,?5)
             ON CONFLICT(track_id) DO UPDATE SET
                enabled=excluded.enabled,
                preamp_db=excluded.preamp_db,
                gains_json=excluded.gains_json,
                updated_at=excluded.updated_at",
            params![
                override_.track_id,
                if override_.enabled { 1 } else { 0 },
                override_.preamp_db,
                gains_json,
                override_.updated_at,
            ],
        )?;
        Ok(())
    }

    pub fn delete_track_eq_override(&self, track_id: &str) -> SqlResult<()> {
        self.writer().execute(
            "DELETE FROM track_eq_overrides WHERE track_id=?1",
            params![track_id],
        )?;
        Ok(())
    }

    pub fn get_track(&self, id: &str) -> SqlResult<Option<Track>> {
        let sql = format!("SELECT {TRACK_COLUMNS} FROM tracks WHERE id=?1");
        let conn = self.reader();
        let mut stmt = conn.prepare(&sql)?;
        let mut rows = stmt.query_map(params![id], Self::row_to_track)?;
        match rows.next() {
            Some(r) => Ok(Some(r?)),
            None => Ok(None),
        }
    }

    /// Resolve a list of IDs in input order while preparing at most one query
    /// per bounded chunk. Missing IDs remain `None` so command boundaries can
    /// reject the full request before mutating playback state.
    pub fn get_tracks_by_ids(&self, ids: &[String]) -> SqlResult<Vec<Option<Track>>> {
        let conn = self.reader();
        let mut tracks_by_id = HashMap::with_capacity(ids.len());
        for chunk in ids.chunks(TRACK_ID_QUERY_CHUNK_SIZE) {
            let placeholders = (1..=chunk.len())
                .map(|index| format!("?{index}"))
                .collect::<Vec<_>>()
                .join(",");
            let sql = format!("SELECT {TRACK_COLUMNS} FROM tracks WHERE id IN ({placeholders})");
            let mut statement = conn.prepare_cached(&sql)?;
            let tracks = statement
                .query_map(rusqlite::params_from_iter(chunk.iter()), Self::row_to_track)?
                .collect::<SqlResult<Vec<_>>>()?;
            tracks_by_id.extend(tracks.into_iter().map(|track| (track.id.clone(), track)));
        }

        Ok(ids.iter().map(|id| tracks_by_id.get(id).cloned()).collect())
    }

    pub fn get_track_by_path(&self, file_path: &str) -> SqlResult<Option<Track>> {
        let sql = format!("SELECT {TRACK_COLUMNS} FROM tracks WHERE file_path=?1");
        let conn = self.reader();
        let mut stmt = conn.prepare(&sql)?;
        let mut rows = stmt.query_map(params![file_path], Self::row_to_track)?;
        match rows.next() {
            Some(r) => Ok(Some(r?)),
            None => Ok(None),
        }
    }

    pub fn get_all_tracks(&self) -> SqlResult<Vec<Track>> {
        let sql = format!(
            "SELECT {TRACK_COLUMNS}
             FROM tracks
             ORDER BY artist COLLATE NOCASE, album COLLATE NOCASE, disc_number, track_number"
        );
        let conn = self.reader();
        let mut stmt = conn.prepare(&sql)?;
        Ok(stmt
            .query_map([], Self::row_to_track)?
            .collect::<SqlResult<Vec<_>>>()?)
    }

    pub fn get_tracks_by_album(&self, album: &str) -> SqlResult<Vec<Track>> {
        let sql = format!(
            "SELECT {TRACK_COLUMNS}
             FROM tracks WHERE album=?1
             ORDER BY disc_number, track_number"
        );
        let conn = self.reader();
        let mut stmt = conn.prepare(&sql)?;
        Ok(stmt
            .query_map(params![album], Self::row_to_track)?
            .collect::<SqlResult<Vec<_>>>()?)
    }

    pub fn get_tracks_by_album_and_artist(
        &self,
        album: &str,
        album_artist: &str,
    ) -> SqlResult<Vec<Track>> {
        let sql = format!(
            "SELECT {TRACK_COLUMNS}
             FROM tracks WHERE album=?1 AND album_artist=?2
             ORDER BY disc_number, track_number"
        );
        let conn = self.reader();
        let mut stmt = conn.prepare(&sql)?;
        Ok(stmt
            .query_map(params![album, album_artist], Self::row_to_track)?
            .collect::<SqlResult<Vec<_>>>()?)
    }

    pub fn get_tracks_by_artist(&self, artist: &str) -> SqlResult<Vec<Track>> {
        let sql = format!(
            "SELECT {TRACK_COLUMNS}
             FROM tracks WHERE artist=?1
             ORDER BY album COLLATE NOCASE, disc_number, track_number"
        );
        let conn = self.reader();
        let mut stmt = conn.prepare(&sql)?;
        Ok(stmt
            .query_map(params![artist], Self::row_to_track)?
            .collect::<SqlResult<Vec<_>>>()?)
    }

    /// Full-text search using the FTS5 index. Each whitespace-separated token
    /// must prefix-match at least one of: title, artist, album, album_artist, genre.
    pub fn search_tracks(&self, query: &str) -> SqlResult<Vec<Track>> {
        let fts_query = build_fts_query(query);
        if fts_query.is_empty() {
            return Ok(Vec::new());
        }
        let sql = format!(
            "SELECT {}
             FROM tracks t
             JOIN tracks_fts ON t.rowid = tracks_fts.rowid
             WHERE tracks_fts MATCH ?1
             ORDER BY rank
             LIMIT 200",
            prefixed_track_columns("t")
        );
        let conn = self.reader();
        let mut stmt = conn.prepare(&sql)?;
        Ok(stmt
            .query_map(params![fts_query], Self::row_to_track)?
            .collect::<SqlResult<Vec<_>>>()?)
    }

    pub fn delete_track(&self, id: &str) -> SqlResult<()> {
        self.writer()
            .execute("DELETE FROM tracks WHERE id=?1", params![id])?;
        Ok(())
    }

    pub fn get_all_track_paths(&self) -> SqlResult<Vec<(String, String)>> {
        let conn = self.reader();
        let mut stmt = conn.prepare("SELECT id, file_path FROM tracks")?;
        Ok(stmt
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<SqlResult<Vec<_>>>()?)
    }

    /// Merge duplicate-legacy tracks that resolve to the same physical file.
    ///
    /// Existing lexical track paths and IDs are identity (see
    /// [`crate::library::path_identity`]); when a database already contains
    /// several spellings for one physical file, keep the direct spelling if
    /// present (otherwise the oldest track) and move playlist entries, play
    /// history and EQ overrides onto that survivor before deleting duplicates.
    pub fn reconcile_duplicate_alias_tracks(&self) -> SqlResult<usize> {
        use std::path::{Path, PathBuf};

        let rows = {
            let conn = self.reader();
            let mut stmt = conn.prepare("SELECT id, file_path, date_added FROM tracks")?;
            stmt.query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })?
            .collect::<SqlResult<Vec<_>>>()?
        };
        let mut groups: HashMap<PathBuf, Vec<(String, String, String)>> = HashMap::new();
        for row in rows {
            if let Some(target) = path_identity::canonical_target(Path::new(&row.1)) {
                groups.entry(target).or_default().push(row);
            }
        }

        let mut plans = Vec::new();
        let mut merged = 0usize;
        for (target, mut group) in groups {
            if group.len() < 2 {
                continue;
            }
            group.sort_by(|left, right| {
                let left_direct = path_identity::is_direct_spelling(Path::new(&left.1), &target);
                let right_direct = path_identity::is_direct_spelling(Path::new(&right.1), &target);
                right_direct
                    .cmp(&left_direct)
                    .then_with(|| left.2.cmp(&right.2))
                    .then_with(|| left.0.cmp(&right.0))
                    .then_with(|| left.1.cmp(&right.1))
            });
            let survivor = group[0].0.clone();
            let duplicates: Vec<String> = group.into_iter().skip(1).map(|row| row.0).collect();
            merged += duplicates.len();
            plans.push((survivor, duplicates));
        }
        if plans.is_empty() {
            return Ok(0);
        }
        plans.sort_by(|left, right| left.0.cmp(&right.0));

        let conn = self.writer();
        let tx =
            rusqlite::Transaction::new_unchecked(&conn, rusqlite::TransactionBehavior::Immediate)?;
        for (survivor, duplicates) in plans {
            for duplicate in duplicates {
                tx.execute(
                    "UPDATE playlist_tracks SET track_id=?1 WHERE track_id=?2",
                    params![&survivor, &duplicate],
                )?;
                tx.execute(
                    "UPDATE play_history SET track_id=?1 WHERE track_id=?2",
                    params![&survivor, &duplicate],
                )?;
                let survivor_has_override: bool = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM track_eq_overrides WHERE track_id=?1)",
                    params![&survivor],
                    |row| row.get(0),
                )?;
                if survivor_has_override {
                    tx.execute(
                        "DELETE FROM track_eq_overrides WHERE track_id=?1",
                        params![&duplicate],
                    )?;
                } else {
                    tx.execute(
                        "UPDATE track_eq_overrides SET track_id=?1 WHERE track_id=?2",
                        params![&survivor, &duplicate],
                    )?;
                }
                tx.execute("DELETE FROM tracks WHERE id=?1", params![&duplicate])?;
            }
        }
        tx.commit()?;
        Ok(merged)
    }

    /// Remove tracks absent from successfully walked, non-empty library roots.
    ///
    /// A root is represented by its path and the audio paths found during its
    /// completed walk. The caller supplies audio-empty subtrees and empty
    /// roots as protections because offline volumes can appear empty. Failed
    /// roots protect their unseen paths, except portions covered by a
    /// completed successful descendant root. Deletions run in one transaction
    /// so a failure cannot leave only part of a scan's removals applied.
    pub fn remove_missing_tracks_from_scanned_roots(
        &self,
        scanned_roots: &[(String, Vec<String>)],
        audio_empty_subtrees: &[String],
        failed_roots: &[String],
    ) -> SqlResult<usize> {
        use std::path::Path;

        // Prepare scan scope indexes before taking the writer lock. Test file
        // paths by walking their ancestors so the work scales with path depth
        // rather than tracks multiplied by every protected directory.
        let mut protected_candidates: Vec<&Path> =
            audio_empty_subtrees.iter().map(Path::new).collect();
        protected_candidates.extend(
            scanned_roots
                .iter()
                .filter(|(_, paths)| paths.is_empty())
                .map(|(root, _)| Path::new(root)),
        );
        let non_empty_roots: Vec<_> = scanned_roots
            .iter()
            .filter(|(_, paths)| !paths.is_empty())
            .collect();
        if non_empty_roots.is_empty() {
            return Ok(0);
        }
        let scanned_root_paths: HashSet<&Path> = non_empty_roots
            .iter()
            .map(|(root, _)| Path::new(root))
            .collect();
        let completed_root_paths: Vec<&Path> = scanned_roots
            .iter()
            .map(|(root, _)| Path::new(root))
            .collect();
        let failed_root_paths: Vec<&Path> = failed_roots.iter().map(Path::new).collect();
        let seen_paths: HashSet<&str> = non_empty_roots
            .iter()
            .flat_map(|(_, paths)| paths.iter().map(String::as_str))
            .collect();
        let mut protected_subtrees = HashSet::with_capacity(protected_candidates.len());
        for protected in protected_candidates {
            let already_covered = protected
                .ancestors()
                .any(|ancestor| protected_subtrees.contains(ancestor));
            if !already_covered {
                protected_subtrees.insert(protected);
            }
        }

        let conn = self.writer();
        let tx =
            rusqlite::Transaction::new_unchecked(&conn, rusqlite::TransactionBehavior::Immediate)?;
        let track_paths = {
            let mut stmt = tx.prepare("SELECT id, file_path FROM tracks")?;
            stmt.query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?
            .collect::<SqlResult<Vec<_>>>()?
        };
        let stale_ids: Vec<String> = track_paths
            .into_iter()
            .filter(|(_, file_path)| {
                let file = Path::new(file_path);
                let covered_by_scanned_root = file
                    .ancestors()
                    .any(|ancestor| scanned_root_paths.contains(ancestor));
                let protected_by_subtree = file
                    .ancestors()
                    .any(|ancestor| protected_subtrees.contains(ancestor));
                // A failed ancestor no longer hides paths that a successful
                // descendant walk completed and proved missing.
                let protected_by_failed_root = failed_root_paths.iter().any(|failed| {
                    file.starts_with(failed)
                        && !completed_root_paths.iter().any(|completed| {
                            completed != failed
                                && completed.starts_with(failed)
                                && file.starts_with(completed)
                        })
                });
                covered_by_scanned_root
                    && !protected_by_subtree
                    && !protected_by_failed_root
                    && !seen_paths.contains(file_path.as_str())
            })
            .map(|(id, _)| id)
            .collect();

        if stale_ids.is_empty() {
            tx.commit()?;
            return Ok(0);
        }

        for id in &stale_ids {
            tx.execute("DELETE FROM tracks WHERE id=?1", params![id])?;
        }
        tx.commit()?;
        Ok(stale_ids.len())
    }

    // =========================================================================
    // Album & Artist aggregation
    // =========================================================================

    pub fn get_albums(&self) -> SqlResult<Vec<Album>> {
        let conn = self.reader();
        let mut stmt = conn.prepare(
            "SELECT album, album_artist, year, COUNT(*) as track_count, MIN(id) as first_track_id
             FROM tracks
             GROUP BY album, album_artist
             ORDER BY album_artist COLLATE NOCASE, year, album COLLATE NOCASE",
        )?;
        Ok(stmt
            .query_map([], |row| {
                Ok(Album {
                    name: row.get(0)?,
                    artist: row.get(1)?,
                    year: row.get(2)?,
                    track_count: row.get(3)?,
                    artwork_track_id: row.get(4)?,
                })
            })?
            .collect::<SqlResult<Vec<_>>>()?)
    }

    pub fn get_artists(&self) -> SqlResult<Vec<Artist>> {
        let conn = self.reader();
        let mut stmt = conn.prepare(
            "SELECT artist,
                    COUNT(DISTINCT album) as album_count,
                    COUNT(*) as track_count
             FROM tracks
             GROUP BY artist
             ORDER BY artist COLLATE NOCASE",
        )?;
        Ok(stmt
            .query_map([], |row| {
                Ok(Artist {
                    name: row.get(0)?,
                    album_count: row.get(1)?,
                    track_count: row.get(2)?,
                })
            })?
            .collect::<SqlResult<Vec<_>>>()?)
    }

    pub fn get_genres(&self) -> SqlResult<Vec<String>> {
        let conn = self.reader();
        let mut stmt = conn.prepare(
            "SELECT DISTINCT genre FROM tracks
             WHERE genre != 'Unknown'
             ORDER BY genre COLLATE NOCASE",
        )?;
        Ok(stmt
            .query_map([], |row| row.get(0))?
            .collect::<SqlResult<Vec<_>>>()?)
    }

    // =========================================================================
    // Library folder operations
    // =========================================================================

    #[cfg(test)]
    pub fn add_library_folder(&self, path: &str) -> SqlResult<()> {
        self.add_library_folders(&[path.to_owned()])
    }

    pub fn add_library_folders(&self, paths: &[String]) -> SqlResult<()> {
        let conn = self.writer();
        let tx = conn.unchecked_transaction()?;
        {
            let mut insert = tx.prepare(
                "INSERT INTO library_folders (id, path) VALUES (?1, ?2) ON CONFLICT(path) DO NOTHING",
            )?;
            for path in paths {
                insert.execute(params![uuid::Uuid::new_v4().to_string(), path])?;
            }
        }
        tx.commit()
    }

    pub fn remove_library_folder(&self, path: &str) -> SqlResult<()> {
        let conn = self.writer();
        let tx = conn.unchecked_transaction()?;
        let registered = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM library_folders WHERE path=?1)",
            params![path],
            |row| row.get::<_, bool>(0),
        )?;
        if !registered {
            return Err(rusqlite::Error::QueryReturnedNoRows);
        }

        let remaining_roots = {
            let mut stmt = tx.prepare("SELECT path FROM library_folders WHERE path<>?1")?;
            stmt.query_map(params![path], |row| row.get::<_, String>(0))?
                .collect::<SqlResult<Vec<_>>>()?
        };
        let normalized_path = path.trim_end_matches(['/', '\\']);
        let tracks_under_removed_root = {
            let mut stmt = tx.prepare(
                "SELECT id,file_path FROM tracks
                 WHERE file_path=?1
                    OR (substr(file_path, 1, length(?1))=?1
                        AND substr(file_path, length(?1) + 1, 1) IN ('/', '\\'))",
            )?;
            stmt.query_map(params![normalized_path], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?
            .collect::<SqlResult<Vec<_>>>()?
        };

        let tracks_to_remove = tracks_under_removed_root
            .into_iter()
            .filter(|(_, file_path)| path_is_same_or_within(path, file_path))
            .filter(|(_, file_path)| {
                !remaining_roots
                    .iter()
                    .any(|root| path_is_same_or_within(root, file_path))
            })
            .map(|(id, _)| id)
            .collect::<Vec<_>>();
        {
            let mut stmt = tx.prepare("DELETE FROM tracks WHERE id=?1")?;
            for id in tracks_to_remove {
                stmt.execute(params![id])?;
            }
        }
        tx.execute("DELETE FROM library_folders WHERE path=?1", params![path])?;
        tx.commit()
    }

    pub fn get_library_folders(&self) -> SqlResult<Vec<String>> {
        let conn = self.reader();
        let mut stmt = conn.prepare("SELECT path FROM library_folders ORDER BY path")?;
        Ok(stmt
            .query_map([], |row| row.get(0))?
            .collect::<SqlResult<Vec<_>>>()?)
    }

    /// Return the N most recently added tracks (by date_added).
    pub fn get_recently_added_tracks(&self, limit: usize) -> SqlResult<Vec<Track>> {
        let sql = format!(
            "SELECT {TRACK_COLUMNS}
             FROM tracks
             ORDER BY date_added DESC
             LIMIT ?1"
        );
        let conn = self.reader();
        let mut stmt = conn.prepare(&sql)?;
        Ok(stmt
            .query_map(params![limit as i64], Self::row_to_track)?
            .collect::<SqlResult<Vec<_>>>()?)
    }

    // =========================================================================
    // Internal helpers
    // =========================================================================

    pub(super) fn row_to_track(row: &rusqlite::Row<'_>) -> rusqlite::Result<Track> {
        Ok(Track {
            id: row.get(0)?,
            title: row.get(1)?,
            artist: row.get(2)?,
            album: row.get(3)?,
            album_artist: row.get(4)?,
            genre: row.get(5)?,
            year: row.get(6)?,
            track_number: row.get(7)?,
            disc_number: row.get(8)?,
            duration_secs: row.get(9)?,
            file_path: row.get(10)?,
            file_size: row.get(11)?,
            replaygain_track_gain: row.get(12)?,
            replaygain_track_peak: row.get(13)?,
            normalization_source: row.get(14)?,
            file_modified_unix: row.get(15)?,
            date_added: row.get(16)?,
        })
    }
}

pub(super) fn prefixed_track_columns(alias: &str) -> String {
    TRACK_COLUMNS
        .split(',')
        .map(|column| format!("{alias}.{}", column.trim()))
        .collect::<Vec<_>>()
        .join(",")
}

pub(super) fn path_is_same_or_within(root: &str, candidate: &str) -> bool {
    let normalized_root = root.trim_end_matches(['/', '\\']);
    let normalized_candidate = candidate.trim_end_matches(['/', '\\']);

    if normalized_root == normalized_candidate {
        return true;
    }

    if normalized_root.is_empty() {
        return root
            .chars()
            .next()
            .is_some_and(|separator| candidate.starts_with(separator));
    }

    normalized_candidate
        .strip_prefix(normalized_root)
        .and_then(|suffix| suffix.chars().next())
        .is_some_and(|separator| matches!(separator, '/' | '\\'))
}

/// Build an FTS5 MATCH query from a user search string.
/// Each whitespace-separated token becomes a quoted prefix term so that
/// "norah jones" produces `"norah"* "jones"*` (both tokens must match).
fn build_fts_query(query: &str) -> String {
    query
        .split_whitespace()
        .filter(|t| !t.is_empty())
        .map(|t| format!("\"{}\"*", t.replace('"', "")))
        .collect::<Vec<_>>()
        .join(" ")
}
