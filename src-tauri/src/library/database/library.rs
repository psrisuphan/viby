use rusqlite::{Result as SqlResult, params};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use super::{CachedTrackEqOverride, Database, TrackFingerprint};
use crate::library::path_identity;
use crate::models::{Album, Artist, Track, TrackEqOverride};

pub(super) const TRACK_ID_QUERY_CHUNK_SIZE: usize = 500;

const TRACK_COLUMNS: &str = "id,title,artist,album,album_artist,genre,year,track_number,
                    disc_number,duration_secs,file_path,file_size,replaygain_track_gain,
                    replaygain_track_peak,normalization_source,file_modified_unix,date_added";

struct ReconcileGroup {
    survivor: Track,
    duplicates: Vec<Track>,
}

pub(crate) struct DuplicateAliasPlan {
    groups: Vec<ReconcileGroup>,
    aliases: HashMap<String, String>,
    merged_tracks: HashMap<String, Track>,
}

pub(crate) struct DuplicateAliasMerge {
    pub(crate) removed_tracks: usize,
    /// Duplicate track ID to the freshly merged survivor row committed by the
    /// transaction, so live playback references use the persisted metadata.
    pub(crate) replacements: HashMap<String, Track>,
}

impl DuplicateAliasPlan {
    pub(crate) fn aliases(&self) -> &HashMap<String, String> {
        &self.aliases
    }

    /// Map each duplicate track ID to the survivor's fully merged row so live
    /// playback references can be rekeyed before the merge transaction writes
    /// the surviving metadata.
    pub(crate) fn replacements(&self) -> HashMap<String, Track> {
        let mut replacements = HashMap::with_capacity(self.aliases.len());
        for (duplicate, survivor) in &self.aliases {
            if let Some(track) = self.merged_tracks.get(survivor) {
                replacements.insert(duplicate.clone(), track.clone());
            }
        }
        replacements
    }

    pub(crate) fn removed_count(&self) -> usize {
        self.aliases.len()
    }
}

struct EqOverrideRow {
    enabled: i64,
    preamp_db: f64,
    gains_json: String,
    updated_at: String,
}

fn load_eq_override(
    conn: &rusqlite::Connection,
    track_id: &str,
) -> SqlResult<Option<EqOverrideRow>> {
    let mut stmt = conn.prepare(
        "SELECT enabled, preamp_db, gains_json, updated_at
         FROM track_eq_overrides WHERE track_id=?1",
    )?;
    let mut rows = stmt.query_map(params![track_id], |row| {
        Ok(EqOverrideRow {
            enabled: row.get(0)?,
            preamp_db: row.get(1)?,
            gains_json: row.get(2)?,
            updated_at: row.get(3)?,
        })
    })?;
    match rows.next() {
        Some(row) => Ok(Some(row?)),
        None => Ok(None),
    }
}

fn normalization_completeness(track: &Track) -> (bool, bool, bool, bool) {
    (
        track.replaygain_track_gain.is_some() && track.normalization_source.is_some(),
        track.replaygain_track_gain.is_some(),
        track.replaygain_track_peak.is_some(),
        track.normalization_source.is_some(),
    )
}

fn normalization_changed_since_plan(fresh: &Track, planned: &Track) -> bool {
    fresh.replaygain_track_gain != planned.replaygain_track_gain
        || fresh.replaygain_track_peak != planned.replaygain_track_peak
        || fresh.normalization_source != planned.normalization_source
}

fn merge_track_rows(
    survivor: &Track,
    group: &[Track],
    changed_since_plan: &HashSet<String>,
) -> Track {
    let mut merged = survivor.clone();
    for row in group {
        if row.date_added < merged.date_added {
            merged.date_added = row.date_added.clone();
        }
        if row.file_modified_unix.is_some_and(|modified| {
            merged
                .file_modified_unix
                .is_none_or(|current| modified > current)
        }) {
            merged.file_modified_unix = row.file_modified_unix;
        }
    }

    // Normalization gain, peak and provenance describe one measurement and
    // must stay together. Pick the most complete row's triple instead of
    // filling missing fields independently. Equally complete triples prefer a
    // row whose normalization changed after the plan snapshot was taken (for
    // example an analysis update); otherwise the first row in the sorted group
    // wins ties.
    let mut selected_normalization: Option<(&Track, bool)> = None;
    for row in group {
        let has_normalization = row.replaygain_track_gain.is_some()
            || row.replaygain_track_peak.is_some()
            || row.normalization_source.is_some();
        if !has_normalization {
            continue;
        }
        let changed = changed_since_plan.contains(&row.id);
        if selected_normalization.is_none_or(|(best, best_changed)| {
            (normalization_completeness(row), changed)
                > (normalization_completeness(best), best_changed)
        }) {
            selected_normalization = Some((row, changed));
        }
    }
    if let Some((selected, _)) = selected_normalization {
        merged.replaygain_track_gain = selected.replaygain_track_gain;
        merged.replaygain_track_peak = selected.replaygain_track_peak;
        merged.normalization_source = selected.normalization_source.clone();
    }
    merged
}

fn load_track_row(conn: &rusqlite::Connection, id: &str) -> SqlResult<Option<Track>> {
    let sql = format!("SELECT {TRACK_COLUMNS} FROM tracks WHERE id=?1");
    let mut stmt = conn.prepare(&sql)?;
    let mut rows = stmt.query_map(params![id], Database::row_to_track)?;
    match rows.next() {
        Some(row) => Ok(Some(row?)),
        None => Ok(None),
    }
}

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
        let conn = self.writer();
        let _write = self.begin_track_rows_write();
        conn.execute(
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
        let _write = self.begin_track_rows_write();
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
        tx.commit()?;
        Ok(())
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

    /// Write an analysis result only if the row still matches `expected`
    /// exactly as it was read (the snapshot from
    /// [`Self::get_tracks_missing_normalization`]).
    ///
    /// The `IS` comparisons cover the row version: the scan fingerprint
    /// (`file_path`, `file_size`, nanosecond `file_modified_unix`) plus the
    /// normalization triple. Analysis snapshots have a NULL gain, so the
    /// gain comparison also enforces "gain is still NULL". A rescan between
    /// read and write (new tag gain, changed fingerprint) or a deleted row
    /// therefore changes no rows and returns `Ok(false)` — the caller counts
    /// that as skipped, not as a successful analysis.
    pub fn update_track_normalization(
        &self,
        expected: &Track,
        gain_db: f32,
        peak: f32,
        source: &str,
    ) -> SqlResult<bool> {
        let conn = self.writer();
        let _write = self.begin_track_rows_write();
        let updated = conn.execute(
            "UPDATE tracks
             SET replaygain_track_gain=?1,
                 replaygain_track_peak=?2,
                 normalization_source=?3
             WHERE id=?4
               AND file_path IS ?5
               AND file_size IS ?6
               AND file_modified_unix IS ?7
               AND replaygain_track_gain IS ?8
               AND replaygain_track_peak IS ?9
               AND normalization_source IS ?10",
            params![
                gain_db,
                peak,
                source,
                expected.id,
                expected.file_path,
                expected.file_size,
                expected.file_modified_unix,
                expected.replaygain_track_gain,
                expected.replaygain_track_peak,
                expected.normalization_source,
            ],
        )?;
        Ok(updated == 1)
    }

    fn row_to_track_eq_override(row: &rusqlite::Row<'_>) -> SqlResult<TrackEqOverride> {
        let gains_json: String = row.get(3)?;
        let gains = serde_json::from_str::<Vec<f32>>(&gains_json).unwrap_or_default();
        Ok(TrackEqOverride {
            track_id: row.get(0)?,
            enabled: row.get::<_, i64>(1)? != 0,
            preamp_db: row.get(2)?,
            gains,
            updated_at: row.get(4)?,
        })
    }

    pub(super) fn reload_track_eq_overrides(&self) -> SqlResult<()> {
        let conn = self.writer();
        let mut stmt = conn.prepare(
            "SELECT track_id, enabled, preamp_db, gains_json, updated_at
             FROM track_eq_overrides",
        )?;
        let rows = stmt.query_map([], Self::row_to_track_eq_override)?;
        let mut profiles = HashMap::new();
        for row in rows {
            let override_ = row?;
            profiles.insert(
                override_.track_id.clone(),
                CachedTrackEqOverride::from_override(override_),
            );
        }
        *self
            .track_eq_profiles
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = profiles;
        Ok(())
    }

    pub fn get_track_eq_override(&self, track_id: &str) -> SqlResult<Option<TrackEqOverride>> {
        #[cfg(test)]
        super::test_support::run_before_track_read_hook();
        let conn = self.reader();
        let mut stmt = conn.prepare(
            "SELECT track_id, enabled, preamp_db, gains_json, updated_at
             FROM track_eq_overrides
             WHERE track_id=?1",
        )?;
        let mut rows = stmt.query_map(params![track_id], Self::row_to_track_eq_override)?;
        match rows.next() {
            Some(r) => Ok(Some(r?)),
            None => Ok(None),
        }
    }

    pub fn save_track_eq_override(&self, override_: &TrackEqOverride) -> SqlResult<()> {
        let gains_json =
            serde_json::to_string(&override_.gains).unwrap_or_else(|_| "[]".to_string());
        // Keep the in-memory mirror serialized with SQLite writes: both the
        // row write and the mirror update happen while holding one writer
        // lock, so concurrent save/delete callers cannot reorder them.
        let conn = self.writer();
        conn.execute(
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
        #[cfg(test)]
        super::test_support::run_after_track_eq_write_hook();
        self.track_eq_profiles
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(
                override_.track_id.clone(),
                CachedTrackEqOverride::from_override(override_.clone()),
            );
        Ok(())
    }

    pub fn delete_track_eq_override(&self, track_id: &str) -> SqlResult<()> {
        let conn = self.writer();
        conn.execute(
            "DELETE FROM track_eq_overrides WHERE track_id=?1",
            params![track_id],
        )?;
        #[cfg(test)]
        super::test_support::run_after_track_eq_write_hook();
        self.track_eq_profiles
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(track_id);
        Ok(())
    }

    pub fn get_track(&self, id: &str) -> SqlResult<Option<Track>> {
        #[cfg(test)]
        super::test_support::run_before_track_read_hook();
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
        #[cfg(test)]
        super::test_support::run_before_track_read_hook();
        let tracks_by_id = {
            let conn = self.reader();
            let mut tracks_by_id = HashMap::with_capacity(ids.len());
            for chunk in ids.chunks(TRACK_ID_QUERY_CHUNK_SIZE) {
                let placeholders = (1..=chunk.len())
                    .map(|index| format!("?{index}"))
                    .collect::<Vec<_>>()
                    .join(",");
                let sql =
                    format!("SELECT {TRACK_COLUMNS} FROM tracks WHERE id IN ({placeholders})");
                let mut statement = conn.prepare_cached(&sql)?;
                let tracks = statement
                    .query_map(rusqlite::params_from_iter(chunk.iter()), Self::row_to_track)?
                    .collect::<SqlResult<Vec<_>>>()?;
                tracks_by_id.extend(tracks.into_iter().map(|track| (track.id.clone(), track)));
            }
            tracks_by_id
        };

        #[cfg(test)]
        super::test_support::run_after_track_read_hook();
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

    pub fn get_tracks_by_album_and_artist(
        &self,
        album: &str,
        album_artist: &str,
    ) -> SqlResult<Vec<Track>> {
        let sql = format!(
            "SELECT {TRACK_COLUMNS}
             FROM tracks WHERE album=?1 AND album_artist=?2
             ORDER BY disc_number, track_number, id"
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
             ORDER BY album COLLATE NOCASE, disc_number, track_number, id"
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

    /// Plan duplicate-legacy track merges that resolve to the same physical
    /// file without writing to the database.
    ///
    /// Existing lexical track paths and IDs are identity (see
    /// [`crate::library::path_identity`]); keep the direct spelling if present
    /// (otherwise the oldest track) and merge duplicate metadata, relations and
    /// EQ overrides onto that survivor. The caller can install the returned
    /// duplicate-to-survivor aliases in background writers before applying the
    /// plan, then apply it in one transaction.
    pub(crate) fn plan_duplicate_alias_reconciliation(
        &self,
        canonical_targets: &mut path_identity::CanonicalTargetCache,
    ) -> SqlResult<DuplicateAliasPlan> {
        use std::path::{Path, PathBuf};

        let rows = {
            let conn = self.reader();
            let sql = format!("SELECT {TRACK_COLUMNS} FROM tracks");
            let mut stmt = conn.prepare(&sql)?;
            stmt.query_map([], Self::row_to_track)?
                .collect::<SqlResult<Vec<_>>>()?
        };
        let mut groups: HashMap<PathBuf, Vec<Track>> = HashMap::new();
        for track in rows {
            if let Some(target) = canonical_targets.target(Path::new(&track.file_path)) {
                groups.entry(target).or_default().push(track);
            }
        }

        let mut plans = Vec::new();
        let mut aliases = HashMap::new();
        let mut merged_tracks = HashMap::new();
        for (target, mut group) in groups {
            if group.len() < 2 {
                continue;
            }
            group.sort_by(|left, right| {
                let left_direct =
                    path_identity::is_direct_spelling(Path::new(&left.file_path), &target);
                let right_direct =
                    path_identity::is_direct_spelling(Path::new(&right.file_path), &target);
                right_direct
                    .cmp(&left_direct)
                    .then_with(|| left.date_added.cmp(&right.date_added))
                    .then_with(|| left.id.cmp(&right.id))
                    .then_with(|| left.file_path.cmp(&right.file_path))
            });
            let survivor = group[0].clone();
            let duplicates = group[1..].to_vec();
            for duplicate in &duplicates {
                aliases.insert(duplicate.id.clone(), survivor.id.clone());
            }
            let merged = merge_track_rows(&survivor, &group, &HashSet::new());
            merged_tracks.insert(survivor.id.clone(), merged.clone());
            plans.push(ReconcileGroup {
                survivor,
                duplicates,
            });
        }
        plans.sort_by(|left, right| left.survivor.id.cmp(&right.survivor.id));
        Ok(DuplicateAliasPlan {
            groups: plans,
            aliases,
            merged_tracks,
        })
    }

    /// Apply a previously planned duplicate merge in one transaction.
    ///
    /// EQ overrides prefer the newer `updated_at`; equal timestamps keep the
    /// survivor's override (or the first duplicate in stable sorted order).
    /// The survivor keeps its lexical path and ID while inheriting the earliest
    /// `date_added`, the latest `file_modified_unix`, and the most complete
    /// normalization triple from the group. Each group is sorted with the direct
    /// spelling first, then by `date_added`, `id`, and `file_path`; the first row
    /// in that sorted group wins ties unless another row's normalization changed
    /// after the plan snapshot (such as an analysis update), which takes
    /// precedence even when both triples are equally complete.
    pub(crate) fn apply_duplicate_alias_reconciliation(
        &self,
        plan: &DuplicateAliasPlan,
    ) -> SqlResult<DuplicateAliasMerge> {
        if plan.groups.is_empty() {
            return Ok(DuplicateAliasMerge {
                removed_tracks: 0,
                replacements: HashMap::new(),
            });
        }
        let mut replacements = HashMap::new();
        let mut mirror_removals = Vec::new();
        let mut mirror_updates = Vec::new();
        let conn = self.writer();
        let _write = self.begin_track_rows_write();
        let tx =
            rusqlite::Transaction::new_unchecked(&conn, rusqlite::TransactionBehavior::Immediate)?;
        for group in &plan.groups {
            let survivor = &group.survivor;
            // Re-read the affected rows inside the immediate writer transaction.
            // A normalization analysis may have updated a duplicate after the
            // plan was computed; merge the freshest triples instead of
            // overwriting them with the stale plan snapshot.
            let Some(fresh_survivor) = load_track_row(&tx, &survivor.id)? else {
                continue;
            };
            let mut changed_since_plan = HashSet::new();
            if normalization_changed_since_plan(&fresh_survivor, survivor) {
                changed_since_plan.insert(fresh_survivor.id.clone());
            }
            let mut fresh_group = vec![fresh_survivor];
            for duplicate in &group.duplicates {
                if let Some(row) = load_track_row(&tx, &duplicate.id)? {
                    if normalization_changed_since_plan(&row, duplicate) {
                        changed_since_plan.insert(row.id.clone());
                    }
                    fresh_group.push(row);
                }
            }
            let merged = merge_track_rows(&fresh_group[0], &fresh_group, &changed_since_plan);
            tx.execute(
                "UPDATE tracks
                 SET date_added=?1,
                     replaygain_track_gain=?2,
                     replaygain_track_peak=?3,
                     normalization_source=?4,
                     file_modified_unix=?5
                 WHERE id=?6",
                params![
                    &merged.date_added,
                    merged.replaygain_track_gain,
                    merged.replaygain_track_peak,
                    &merged.normalization_source,
                    merged.file_modified_unix,
                    &survivor.id,
                ],
            )?;
            let mut survivor_override = load_eq_override(&tx, &survivor.id)?;
            for duplicate in &group.duplicates {
                replacements.insert(duplicate.id.clone(), merged.clone());
                tx.execute(
                    "UPDATE playlist_tracks SET track_id=?1 WHERE track_id=?2",
                    params![&survivor.id, &duplicate.id],
                )?;
                tx.execute(
                    "UPDATE play_history SET track_id=?1 WHERE track_id=?2",
                    params![&survivor.id, &duplicate.id],
                )?;
                if let Some(duplicate_override) = load_eq_override(&tx, &duplicate.id)? {
                    match survivor_override.as_ref() {
                        None => {
                            tx.execute(
                                "UPDATE track_eq_overrides SET track_id=?1 WHERE track_id=?2",
                                params![&survivor.id, &duplicate.id],
                            )?;
                            survivor_override = Some(duplicate_override);
                        }
                        Some(current) if duplicate_override.updated_at > current.updated_at => {
                            tx.execute(
                                "UPDATE track_eq_overrides
                                 SET enabled=?1, preamp_db=?2, gains_json=?3, updated_at=?4
                                 WHERE track_id=?5",
                                params![
                                    duplicate_override.enabled,
                                    duplicate_override.preamp_db,
                                    duplicate_override.gains_json,
                                    duplicate_override.updated_at,
                                    &survivor.id,
                                ],
                            )?;
                            survivor_override = Some(duplicate_override);
                        }
                        Some(_) => {
                            tx.execute(
                                "DELETE FROM track_eq_overrides WHERE track_id=?1",
                                params![&duplicate.id],
                            )?;
                        }
                    }
                }
                tx.execute("DELETE FROM tracks WHERE id=?1", params![&duplicate.id])?;
            }
            let final_override = survivor_override.map(|row| {
                let gains = serde_json::from_str::<Vec<f32>>(&row.gains_json).unwrap_or_default();
                CachedTrackEqOverride::from_override(TrackEqOverride {
                    track_id: survivor.id.clone(),
                    enabled: row.enabled != 0,
                    preamp_db: row.preamp_db as f32,
                    gains,
                    updated_at: row.updated_at,
                })
            });
            mirror_updates.push((survivor.id.clone(), final_override));
            for duplicate in &group.duplicates {
                mirror_removals.push(duplicate.id.clone());
            }
        }
        tx.commit()?;
        let mut profiles = self
            .track_eq_profiles
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for id in mirror_removals {
            profiles.remove(&id);
        }
        for (id, cached) in mirror_updates {
            match cached {
                Some(cached) => {
                    profiles.insert(id, cached);
                }
                None => {
                    profiles.remove(&id);
                }
            }
        }
        Ok(DuplicateAliasMerge {
            removed_tracks: plan.removed_count(),
            replacements,
        })
    }

    /// Remove tracks absent from successfully walked, non-empty library roots.
    ///
    /// A root is represented by its path and the audio paths found during its
    /// completed walk. The caller supplies audio-empty subtrees and empty
    /// roots as protections because offline volumes can appear empty. Failed
    /// roots protect their unseen paths, except portions covered by a
    /// completed successful descendant root. Deletions run in one transaction
    /// so a failure cannot leave only part of a scan's removals applied.
    ///
    /// `seen_canonical_targets` carries the physical files confirmed during
    /// this scan round's admission phase. A lexically unseen row is still
    /// retained when its stored path resolves to one of those targets at
    /// prune time (verified per otherwise-stale row), e.g. after a
    /// case-only rename on a case-insensitive filesystem. Root containment
    /// and subtree/failure protections above still gate eligibility.
    pub fn remove_missing_tracks_from_scanned_roots(
        &self,
        scanned_roots: &[(String, Vec<String>)],
        audio_empty_subtrees: &[String],
        failed_roots: &[String],
        seen_canonical_targets: &HashSet<PathBuf>,
    ) -> SqlResult<usize> {
        // Prepare scan scope indexes before taking the writer lock. Every
        // containment decision uses the same lexical path rules.
        let mut protected_candidates: Vec<&str> =
            audio_empty_subtrees.iter().map(String::as_str).collect();
        protected_candidates.extend(
            scanned_roots
                .iter()
                .filter(|(_, paths)| paths.is_empty())
                .map(|(root, _)| root.as_str()),
        );
        let non_empty_roots: Vec<_> = scanned_roots
            .iter()
            .filter(|(_, paths)| !paths.is_empty())
            .collect();
        if non_empty_roots.is_empty() {
            return Ok(0);
        }
        let scanned_root_scope =
            LexicalPathRoots::new(non_empty_roots.iter().map(|(root, _)| root.as_str()));
        // Only non-empty successful roots are pruning-eligible; empty roots
        // are protected subtrees and file-error roots are filtered out by the
        // caller, so they must not waive failed-ancestor protection either.
        let completed_root_paths: Vec<&str> = non_empty_roots
            .iter()
            .map(|(root, _)| root.as_str())
            .collect();
        let failed_root_paths: Vec<&str> = failed_roots.iter().map(String::as_str).collect();
        let seen_paths: HashSet<&str> = non_empty_roots
            .iter()
            .flat_map(|(_, paths)| paths.iter().map(String::as_str))
            .collect();
        let protected_subtrees = LexicalPathRoots::new(protected_candidates);

        let conn = self.writer();
        let _write = self.begin_track_rows_write();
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
                let covered_by_scanned_root = scanned_root_scope.contains(file_path);
                let protected_by_subtree = protected_subtrees.contains(file_path);
                // A failed ancestor no longer hides paths that a successful
                // descendant walk completed and proved missing.
                let protected_by_failed_root = failed_root_paths.iter().any(|failed| {
                    path_is_same_or_within(failed, file_path)
                        && !completed_root_paths.iter().any(|completed| {
                            !paths_are_lexically_same(completed, failed)
                                && path_is_same_or_within(failed, completed)
                                && path_is_same_or_within(completed, file_path)
                        })
                });
                covered_by_scanned_root
                    && !protected_by_subtree
                    && !protected_by_failed_root
                    && !seen_paths.contains(file_path.as_str())
                    // Short-circuit: only otherwise-stale rows pay for a
                    // canonicalize, and only protect when the stored path
                    // still resolves to a target seen in this scan round.
                    && path_identity::canonical_target(Path::new(file_path.as_str()))
                        .is_none_or(|target| !seen_canonical_targets.contains(&target))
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
        let mut profiles = self
            .track_eq_profiles
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for id in &stale_ids {
            profiles.remove(id);
        }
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
        // Count distinct (album, album_artist) pairs, matching get_albums:
        // the same artist on two owners' same-named albums is two albums.
        // SQLite has no COUNT(DISTINCT a, b), so group by the pair in a
        // subquery and count its rows per artist.
        let mut stmt = conn.prepare(
            "SELECT artist,
                    COUNT(*) as album_count,
                    SUM(track_count) as track_count
             FROM (
                 SELECT artist, COUNT(*) as track_count
                 FROM tracks
                 GROUP BY artist, album, album_artist
             )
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
        let _write = self.begin_track_rows_write();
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
        let tracks = {
            let mut stmt = tx.prepare("SELECT id,file_path FROM tracks")?;
            stmt.query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?
            .collect::<SqlResult<Vec<_>>>()?
        };

        let tracks_to_remove = tracks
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
            for id in &tracks_to_remove {
                stmt.execute(params![id])?;
            }
        }
        tx.execute("DELETE FROM library_folders WHERE path=?1", params![path])?;
        tx.commit()?;
        let mut profiles = self
            .track_eq_profiles
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for id in &tracks_to_remove {
            profiles.remove(id);
        }
        Ok(())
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

fn normalized_lexical_path(path: &str) -> &str {
    path.trim_end_matches(['/', '\\'])
}

fn paths_are_lexically_same(left: &str, right: &str) -> bool {
    normalized_lexical_path(left) == normalized_lexical_path(right)
}

/// Whether `candidate` is the same path as `root` or lexically inside it.
///
/// Both `/` and `\` are accepted as separators at the root boundary, while
/// sibling prefixes such as `/music` vs `/music-old` do not match. Trailing
/// separators are ignored for equality and containment.
pub(super) fn path_is_same_or_within(root: &str, candidate: &str) -> bool {
    let normalized_root = normalized_lexical_path(root);
    let normalized_candidate = normalized_lexical_path(candidate);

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

/// Pre-indexed lexical roots using the same containment rules as
/// [`path_is_same_or_within`]. Candidate checks scale with path depth instead
/// of the number of registered roots or protected subtrees.
pub(super) struct LexicalPathRoots<'a> {
    roots: HashSet<&'a str>,
    has_empty_lexical_root: bool,
    matches_posix_separator_root: bool,
    matches_backslash_separator_root: bool,
}

impl<'a> LexicalPathRoots<'a> {
    pub(super) fn new(roots: impl IntoIterator<Item = &'a str>) -> Self {
        let mut indexed = Self {
            roots: HashSet::new(),
            has_empty_lexical_root: false,
            matches_posix_separator_root: false,
            matches_backslash_separator_root: false,
        };
        for root in roots {
            let normalized = normalized_lexical_path(root);
            if normalized.is_empty() {
                indexed.has_empty_lexical_root = true;
                match root.chars().next() {
                    Some('/') => indexed.matches_posix_separator_root = true,
                    Some('\\') => indexed.matches_backslash_separator_root = true,
                    _ => {}
                }
            } else {
                indexed.roots.insert(normalized);
            }
        }
        indexed
    }

    pub(super) fn contains(&self, candidate: &str) -> bool {
        let normalized_candidate = normalized_lexical_path(candidate);
        if normalized_candidate.is_empty() {
            return self.has_empty_lexical_root;
        }
        if self.matches_posix_separator_root && candidate.starts_with('/') {
            return true;
        }
        if self.matches_backslash_separator_root && candidate.starts_with('\\') {
            return true;
        }
        if self.roots.contains(normalized_candidate) {
            return true;
        }
        normalized_candidate
            .char_indices()
            .any(|(index, character)| {
                index > 0
                    && matches!(character, '/' | '\\')
                    && self.roots.contains(&normalized_candidate[..index])
            })
    }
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
