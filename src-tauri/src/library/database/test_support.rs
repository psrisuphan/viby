use rusqlite::{Result as SqlResult, params};

use super::Database;
use crate::library::path_identity;

impl Database {
    pub(crate) fn get_all_file_paths(&self) -> SqlResult<Vec<String>> {
        let conn = self.reader();
        let mut stmt = conn.prepare("SELECT file_path FROM tracks")?;
        Ok(stmt
            .query_map([], |row| row.get(0))?
            .collect::<SqlResult<Vec<_>>>()?)
    }

    pub(crate) fn record_play(&self, track_id: &str) -> SqlResult<()> {
        self.record_play_at(track_id, crate::utils::current_unix_timestamp_seconds())
    }

    pub(crate) fn delete_track(&self, id: &str) -> SqlResult<()> {
        let conn = self.writer();
        let _write = self.begin_track_rows_write();
        conn.execute("DELETE FROM tracks WHERE id=?1", params![id])?;
        self.track_eq_profiles
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(id);
        Ok(())
    }

    /// Merge duplicate-legacy tracks that resolve to the same physical file.
    ///
    /// Existing lexical track paths and IDs are identity (see
    /// [`crate::library::path_identity`]); when a database already contains
    /// several spellings for one physical file, keep the direct spelling if
    /// present (otherwise the oldest track) and move playlist entries, play
    /// history and EQ overrides onto that survivor before deleting duplicates.
    pub(crate) fn reconcile_duplicate_alias_tracks(&self) -> SqlResult<usize> {
        let mut canonical_targets = path_identity::CanonicalTargetCache::default();
        let plan = self.plan_duplicate_alias_reconciliation(&mut canonical_targets)?;
        Ok(self
            .apply_duplicate_alias_reconciliation(&plan)?
            .removed_tracks)
    }
}

thread_local! {
    static AFTER_TRACK_EQ_WRITE_HOOK: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::RefCell::new(None) };
    static BEFORE_TRACK_READ_HOOK: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::RefCell::new(None) };
    static AFTER_TRACK_READ_HOOK: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::RefCell::new(None) };
}

pub(crate) fn set_after_track_eq_write_hook_for_test(hook: Box<dyn FnOnce()>) {
    AFTER_TRACK_EQ_WRITE_HOOK.with(|slot| *slot.borrow_mut() = Some(hook));
}

pub(crate) fn run_after_track_eq_write_hook() {
    if let Some(hook) = AFTER_TRACK_EQ_WRITE_HOOK.with(|slot| slot.borrow_mut().take()) {
        hook();
    }
}

pub(crate) fn set_before_track_read_hook_for_test(hook: Box<dyn FnOnce()>) {
    BEFORE_TRACK_READ_HOOK.with(|slot| *slot.borrow_mut() = Some(hook));
}

pub(crate) fn run_before_track_read_hook() {
    if let Some(hook) = BEFORE_TRACK_READ_HOOK.with(|slot| slot.borrow_mut().take()) {
        hook();
    }
}

pub(crate) fn set_after_track_read_hook_for_test(hook: Box<dyn FnOnce()>) {
    AFTER_TRACK_READ_HOOK.with(|slot| *slot.borrow_mut() = Some(hook));
}

pub(crate) fn run_after_track_read_hook() {
    if let Some(hook) = AFTER_TRACK_READ_HOOK.with(|slot| slot.borrow_mut().take()) {
        hook();
    }
}

pub(crate) fn clear_track_read_hooks_for_test() {
    BEFORE_TRACK_READ_HOOK.with(|slot| {
        slot.borrow_mut().take();
    });
    AFTER_TRACK_READ_HOOK.with(|slot| {
        slot.borrow_mut().take();
    });
}
