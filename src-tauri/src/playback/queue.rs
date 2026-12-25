// =============================================================================
// audio/queue.rs — Playback queue management
// =============================================================================
//
// The playback queue is like a playlist that the player works through.
// It supports:
//   - Adding/removing tracks
//   - Next/previous navigation
//   - Shuffle (Fisher-Yates algorithm)
//   - Repeat modes (off, one, all)
//
// Key Rust concepts:
//   - `Vec<T>` → like JavaScript `Array<T>`
//   - `Option<usize>` → optional index (like `number | null` in TypeScript)
//   - `&self` vs `&mut self` → read-only vs mutable access
// =============================================================================

use std::collections::{HashMap, HashSet};
use std::ops::{Deref, DerefMut};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use crate::models::{RepeatMode, Track};
use crate::playback::track_references::{
    refresh_track_from_updates, replace_track_from_map, same_track_metadata, track_updates_by_id,
};

// =============================================================================
// PlaybackQueue — the queue data structure
// =============================================================================

/// Typed queue revision captured with a preloaded occurrence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct QueueRevision(u64);

/// Validates that a preloaded occurrence still matches the queue identity and
/// order that produced it. Queue mutations invalidate this signal synchronously
/// so a queued audio source can stop before producing stale samples.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PreloadGateState {
    Audible,
    Held,
    Stale,
}

#[derive(Clone, Debug)]
pub(crate) struct PreloadToken {
    revision: QueueRevision,
    signal: Arc<AtomicU64>,
    armed: Arc<AtomicBool>,
    hold_until_promoted: Arc<AtomicBool>,
}

impl PreloadToken {
    pub(crate) fn is_current(&self) -> bool {
        self.signal.load(Ordering::Acquire) == self.revision.0
    }

    /// Replacement preloads appended behind a stale queued source must stay
    /// silent until promotion commits their cursor and player state. The flag
    /// is shared with every clone so a live runtime can silence an already
    /// appended normal preload when a pending explicit play must defer it.
    pub(crate) fn hold_until_promotion(&self) {
        self.hold_until_promoted.store(true, Ordering::Release);
    }

    pub(crate) fn is_held_until_promotion(&self) -> bool {
        self.hold_until_promoted.load(Ordering::Acquire)
    }

    pub(crate) fn gate_state(&self) -> PreloadGateState {
        if !self.armed.load(Ordering::Acquire) {
            PreloadGateState::Audible
        } else if !self.is_current() {
            PreloadGateState::Stale
        } else if self.is_held_until_promotion() {
            PreloadGateState::Held
        } else {
            PreloadGateState::Audible
        }
    }

    fn disarm(&self) {
        self.armed.store(false, Ordering::Release);
    }
}

#[derive(Clone, Debug)]
struct QueueOrderRevision {
    revision: u64,
    signal: Arc<AtomicU64>,
}

impl QueueOrderRevision {
    fn new() -> Self {
        Self {
            revision: 0,
            signal: Arc::new(AtomicU64::new(0)),
        }
    }

    fn invalidate(&mut self) {
        self.revision = self.revision.wrapping_add(1);
        self.signal.store(self.revision, Ordering::Release);
    }

    fn current(&self) -> QueueRevision {
        QueueRevision(self.revision)
    }

    fn token(&self) -> PreloadToken {
        PreloadToken {
            revision: self.current(),
            signal: Arc::clone(&self.signal),
            armed: Arc::new(AtomicBool::new(true)),
            hold_until_promoted: Arc::new(AtomicBool::new(false)),
        }
    }
}

#[derive(Clone, Debug)]
pub struct QueueData {
    /// The actual list of tracks in their "natural" (user-added) order
    tracks: Vec<Track>,

    /// Stable identities parallel to `tracks`; they survive reordering and
    /// removal so snapshot rollbacks can find the same entry by identity
    /// instead of by a stale index.
    entry_ids: Vec<u64>,

    /// Next identity handed out by [`PlaybackQueue::allocate_entry_id`].
    next_entry_id: u64,

    /// Current position in the play order.
    /// This indexes into `shuffle_indices` when shuffle is on,
    /// or directly into `tracks` when shuffle is off.
    current_index: Option<usize>,

    /// Shuffled order — a list of indices into `tracks`.
    /// Only used when shuffle mode is ON.
    /// Example: if tracks = [A, B, C, D] and shuffle_indices = [2, 0, 3, 1],
    /// then playback order is C, A, D, B.
    shuffle_indices: Vec<usize>,

    /// Whether shuffle mode is currently active
    shuffle: bool,

    /// Current repeat mode
    repeat_mode: RepeatMode,
}

/// Manages the list of tracks to play, including ordering and navigation.
///
/// When shuffle is OFF, tracks play in their natural order (as added).
/// When shuffle is ON, a separate shuffled index list determines the order,
/// so the original order is preserved and can be restored.
#[derive(Clone, Debug)]
pub struct PlaybackQueue {
    data: QueueData,
    // Invalidate a decoded occurrence on any edit that can change its identity.
    order_revision: QueueOrderRevision,
    // Monotonic frontend ordering token for every queue/metadata mutation.
    state_revision: u64,
}

impl Deref for PlaybackQueue {
    type Target = QueueData;

    fn deref(&self) -> &Self::Target {
        &self.data
    }
}

impl DerefMut for PlaybackQueue {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.order_revision.invalidate();
        self.state_revision = self.state_revision.wrapping_add(1);
        &mut self.data
    }
}

impl PlaybackQueue {
    /// Create a new empty queue.
    pub fn new() -> Self {
        PlaybackQueue {
            data: QueueData {
                tracks: Vec::new(),
                entry_ids: Vec::new(),
                next_entry_id: 1,
                current_index: None,
                shuffle_indices: Vec::new(),
                shuffle: false,
                repeat_mode: RepeatMode::Off,
            },
            order_revision: QueueOrderRevision::new(),
            state_revision: 0,
        }
    }

    /// Restore a queue snapshot without losing preload invalidation state.
    /// Fresh revisions ensure pre-rollback preload tokens and delayed frontend
    /// payloads cannot become current again; advancing the preload signal also
    /// keeps a source already observed as Stale from reviving after rollback.
    pub(crate) fn restore(&mut self, snapshot: PlaybackQueue) {
        let next_state_revision = self
            .state_revision
            .max(snapshot.state_revision)
            .wrapping_add(1);
        // Entry IDs are exposed to frontends as removal identity, so they
        // must never be reused for a different occurrence after a rollback
        // restores an older allocation counter.
        let next_entry_id = self.data.next_entry_id.max(snapshot.data.next_entry_id);
        self.data = snapshot.data;
        self.data.next_entry_id = next_entry_id;
        self.state_revision = next_state_revision;
        self.order_revision.invalidate();
    }

    fn allocate_entry_id(&mut self) -> u64 {
        let entry_id = self.data.next_entry_id;
        self.data.next_entry_id = self.data.next_entry_id.wrapping_add(1);
        if self.data.next_entry_id == 0 {
            self.data.next_entry_id = 1;
        }
        entry_id
    }

    fn fresh_entry_ids(&mut self, count: usize) -> Vec<u64> {
        (0..count).map(|_| self.allocate_entry_id()).collect()
    }

    // =========================================================================
    // Queue manipulation
    // =========================================================================

    /// Add a track to the end of the queue.
    pub fn add(&mut self, track: Track) {
        let was_empty = self.tracks.is_empty();
        let new_index = self.tracks.len();
        let entry_id = self.allocate_entry_id();
        self.tracks.push(track);
        self.entry_ids.push(entry_id);
        if self.shuffle {
            // Preserve the existing shuffled play order and append the new track to the end.
            self.shuffle_indices.push(new_index);
        } else {
            self.rebuild_shuffle_indices();
        }

        // If this is the first track, set it as current
        if was_empty {
            self.current_index = Some(0);
        }
    }

    /// Add multiple tracks to the end of the queue.
    ///
    /// Batch equivalent of repeated [`PlaybackQueue::add`]: tracks and entry
    /// IDs are extended in one pass, the natural-order index is rebuilt at
    /// most once, and the preload/payload revision advances once for the
    /// whole batch instead of once per track.
    pub fn add_many(&mut self, tracks: Vec<Track>) {
        if tracks.is_empty() {
            return;
        }
        let was_empty = self.data.tracks.is_empty();
        let old_len = self.data.tracks.len();
        let count = tracks.len();
        let entry_ids = self.fresh_entry_ids(count);
        self.order_revision.invalidate();
        self.state_revision = self.state_revision.wrapping_add(1);
        self.data.tracks.extend(tracks);
        self.data.entry_ids.extend(entry_ids);
        if self.data.shuffle {
            // Preserve the existing shuffled play order; the new tracks
            // follow it in batch order.
            self.data.shuffle_indices.extend(old_len..old_len + count);
        } else {
            self.data.shuffle_indices = (0..self.data.tracks.len()).collect();
        }
        if was_empty {
            self.data.current_index = Some(0);
        }
    }

    /// Play-order position following `after_entry` if it is still queued,
    /// otherwise following the current track (or the end when stopped).
    fn next_insert_position(&self, after_entry: Option<u64>) -> usize {
        after_entry
            .and_then(|entry_id| self.play_order_index_of_entry_id(entry_id))
            .or(self.current_index)
            .map_or(self.tracks.len(), |index| index + 1)
    }

    /// Keep the cursor on the current track after `count` insertions at or
    /// before it, which happens when `after_entry` precedes that track.
    fn shift_cursor_after_insert(&mut self, insert_at: usize, count: usize) {
        if let Some(current) = self.data.current_index
            && insert_at <= current
        {
            self.data.current_index = Some(current + count);
        }
    }

    /// Add a track so it becomes the next item after `after_entry`, or after
    /// the current track when that entry is absent.
    /// If playback is stopped, this falls back to appending the track.
    pub fn add_next(&mut self, track: Track, after_entry: Option<u64>) {
        let insert_at = self.next_insert_position(after_entry);
        self.insert_at_play_order(insert_at, track);
        self.shift_cursor_after_insert(insert_at, 1);
    }

    /// Add multiple tracks so they become the next items after `after_entry`,
    /// or after the current track when that entry is absent.
    /// If playback is stopped, this falls back to appending the tracks.
    pub fn add_many_next(&mut self, tracks: Vec<Track>, after_entry: Option<u64>) {
        if tracks.is_empty() {
            return;
        }

        let count = tracks.len();
        let insert_at = self.next_insert_position(after_entry);
        let entry_ids = self.fresh_entry_ids(count);
        self.order_revision.invalidate();
        self.state_revision = self.state_revision.wrapping_add(1);
        if self.data.shuffle {
            // Natural order appends the batch; the play order gains the new
            // natural indices as one block at the insertion point, matching
            // repeated single insertions at successive play positions.
            let old_len = self.data.tracks.len();
            let insert_at = insert_at.min(self.data.shuffle_indices.len());
            self.data.tracks.extend(tracks);
            self.data.entry_ids.extend(entry_ids);
            self.data
                .shuffle_indices
                .splice(insert_at..insert_at, old_len..old_len + count)
                .for_each(drop);
        } else {
            let insert_at = insert_at.min(self.data.tracks.len());
            self.data
                .tracks
                .splice(insert_at..insert_at, tracks)
                .for_each(drop);
            self.data
                .entry_ids
                .splice(insert_at..insert_at, entry_ids)
                .for_each(drop);
            self.data.shuffle_indices = (0..self.data.tracks.len()).collect();
        }
        self.shift_cursor_after_insert(insert_at, count);
    }

    /// Remove a track at the given index in play order (natural order when
    /// shuffle is off, shuffled display order when shuffle is on).
    /// Returns the removed track, or None if the index is out of bounds.
    pub fn remove(&mut self, index: usize) -> Option<Track> {
        let actual_index = self.resolve_index(index)?;

        let removed = self.tracks.remove(actual_index);
        self.entry_ids.remove(actual_index);

        if self.shuffle {
            // Drop the removed play-order position and remap natural indices
            // so the remaining shuffled order is preserved.
            self.shuffle_indices.remove(index);
            for actual in &mut self.shuffle_indices {
                if *actual > actual_index {
                    *actual -= 1;
                }
            }
        } else {
            // Natural mode: indices stay identical after the removal.
            self.rebuild_shuffle_indices();
        }

        // Both current_index and `index` are play-order positions, so the
        // cursor shifts only when a position before it is removed.
        if let Some(current) = self.current_index {
            let effective_len = self.tracks.len();
            if effective_len == 0 {
                self.current_index = None;
            } else if index < current {
                self.current_index = Some(current - 1);
            } else if current >= effective_len {
                self.current_index = Some(effective_len - 1);
            }
        }

        Some(removed)
    }

    /// Play-order position of the occurrence with `entry_id`, if it is still
    /// queued. Entry IDs are unique per occurrence, so this also distinguishes
    /// repeated entries of the same track.
    pub(crate) fn play_order_index_of_entry_id(&self, entry_id: u64) -> Option<usize> {
        let actual_index = self.entry_ids.iter().position(|&id| id == entry_id)?;
        if self.shuffle {
            self.shuffle_indices
                .iter()
                .position(|&actual| actual == actual_index)
        } else {
            Some(actual_index)
        }
    }

    /// Remove the occurrence identified by `entry_id`, wherever it now sits in
    /// play order. Returns `None` (leaving the queue untouched) when the entry
    /// is no longer queued, so a stale frontend request can never remove a
    /// different track that shifted into the originally clicked index.
    pub fn remove_by_entry_id(&mut self, entry_id: u64) -> Option<Track> {
        let index = self.play_order_index_of_entry_id(entry_id)?;
        self.remove(index)
    }

    /// Clear the entire queue (completely empty it).
    pub fn clear(&mut self) {
        self.tracks.clear();
        self.entry_ids.clear();
        self.shuffle_indices.clear();
        self.current_index = None;
    }

    /// Clear history and up-next but keep the currently playing track.
    pub fn clear_keeping_current(&mut self) {
        // `current_index` is a play-order position, so resolve it through
        // the shuffle indices before indexing the natural-order tracks.
        if let Some(curr) = self.current_index
            && let Some(actual) = self.resolve_index(curr)
            && let Some(current_track) = self.tracks.get(actual).cloned()
            && let Some(current_entry_id) = self.entry_ids.get(actual).copied()
        {
            self.tracks.clear();
            self.entry_ids.clear();
            self.tracks.push(current_track);
            self.entry_ids.push(current_entry_id);
            self.current_index = Some(0);
            self.rebuild_shuffle_indices();
        } else {
            self.clear();
        }
    }

    /// Clear only the upcoming tracks, leaving history and current track.
    pub fn clear_up_next(&mut self) {
        match self.current_index {
            Some(curr) if self.shuffle => {
                // Keep the history prefix plus the current track of the
                // shuffled play order.
                if curr >= self.shuffle_indices.len() {
                    return;
                }
                let keep: HashSet<usize> = self
                    .shuffle_indices
                    .iter()
                    .take(curr + 1)
                    .copied()
                    .collect();
                self.retain_shuffle_tracks(&keep);
            }
            Some(curr) if curr + 1 < self.tracks.len() => {
                self.tracks.drain((curr + 1)..);
                self.entry_ids.drain((curr + 1)..);
                self.rebuild_shuffle_indices();
            }
            _ => {
                // Nothing upcoming to clear (or stopped, so no up next).
            }
        }
    }

    /// Clear the previously played tracks.
    pub fn clear_history(&mut self) {
        match self.current_index {
            Some(curr) if self.shuffle => {
                // Keep the current track and everything after it in play order.
                if curr >= self.shuffle_indices.len() {
                    return;
                }
                let keep: HashSet<usize> =
                    self.shuffle_indices.iter().skip(curr).copied().collect();
                self.retain_shuffle_tracks(&keep);
                self.current_index = Some(0);
            }
            Some(curr) if curr > 0 => {
                self.tracks.drain(0..curr);
                self.entry_ids.drain(0..curr);
                self.rebuild_shuffle_indices();
                self.current_index = Some(0);
            }
            Some(_) => {}
            None => {
                // If stopped, everything is history, so clear everything.
                self.clear();
            }
        }
    }

    /// Play a track immediately by inserting it after the current track.
    pub fn play_now(&mut self, track: Track) {
        let insert_idx = self
            .current_index
            .map(|curr| curr + 1)
            .unwrap_or(self.tracks.len());
        let inserted_idx = self.insert_at_play_order(insert_idx, track);
        self.current_index = Some(inserted_idx);
    }

    /// Move a track from one position to another in the play order (for drag-and-drop reordering).
    pub fn move_item(&mut self, from: usize, to: usize) {
        if from >= self.tracks.len() || to >= self.tracks.len() {
            return;
        }

        if self.shuffle {
            // In shuffle mode, we only change the play order (shuffle_indices)
            let idx = self.shuffle_indices.remove(from);
            self.shuffle_indices.insert(to, idx);
        } else {
            // In normal mode, we change the actual tracks array
            let track = self.tracks.remove(from);
            self.tracks.insert(to, track);
            let entry_id = self.entry_ids.remove(from);
            self.entry_ids.insert(to, entry_id);
            self.rebuild_shuffle_indices();
        }

        // Update current_index so playback doesn't jump
        if let Some(c_idx) = self.current_index {
            if c_idx == from {
                self.current_index = Some(to);
            } else if from < c_idx && to >= c_idx {
                self.current_index = Some(c_idx - 1);
            } else if from > c_idx && to <= c_idx {
                self.current_index = Some(c_idx + 1);
            }
        }
    }

    /// Replace the entire queue with new tracks and reset to the beginning.
    pub fn replace(&mut self, tracks: Vec<Track>) {
        self.tracks = tracks;
        let count = self.tracks.len();
        let entry_ids = self.fresh_entry_ids(count);
        self.entry_ids = entry_ids;
        self.current_index = if self.tracks.is_empty() {
            None
        } else {
            Some(0)
        };
        self.rebuild_shuffle_indices();
        if self.shuffle {
            self.do_shuffle();
        }
    }

    // =========================================================================
    // Navigation
    // =========================================================================

    /// Get the current track (if any).
    pub fn current(&self) -> Option<&Track> {
        let idx = self.current_index?;
        let actual_idx = self.resolve_index(idx)?;
        self.tracks.get(actual_idx)
    }

    /// Move to the next track and return it.
    /// If `user_initiated` is true, we bypass RepeatMode::One and skip to the next track.
    pub fn next(&mut self, user_initiated: bool) -> Option<&Track> {
        if self.tracks.is_empty() {
            return None;
        }

        let len = self.tracks.len();
        let current = self.current_index?;

        if self.repeat_mode == RepeatMode::One && !user_initiated {
            // Natural track end — stay on the same track
            return self.current();
        }

        // Otherwise, move to the next track
        match self.repeat_mode {
            RepeatMode::All => {
                // Wrap around to the beginning when we reach the end
                self.current_index = Some((current + 1) % len);
            }
            RepeatMode::One | RepeatMode::Off => {
                if current + 1 < len {
                    self.current_index = Some(current + 1);
                } else {
                    // Reached the end — no more tracks
                    self.current_index = None;
                    return None;
                }
            }
        }

        self.current()
    }

    /// Get the next track without moving the queue cursor.
    /// Mirrors `next` so preloading uses the exact same playback order.
    pub fn peek_next(&self, user_initiated: bool) -> Option<&Track> {
        if self.tracks.is_empty() {
            return None;
        }

        let len = self.tracks.len();
        let current = self.current_index?;

        if self.repeat_mode == RepeatMode::One && !user_initiated {
            return self.current();
        }

        let next_index = match self.repeat_mode {
            RepeatMode::All => (current + 1) % len,
            RepeatMode::One | RepeatMode::Off => {
                if current + 1 < len {
                    current + 1
                } else {
                    return None;
                }
            }
        };

        let actual_idx = self.resolve_index(next_index)?;
        self.tracks.get(actual_idx)
    }

    pub(crate) fn preload_candidate(&self) -> Option<(PreloadToken, &Track)> {
        Some((self.order_revision.token(), self.peek_next(false)?))
    }

    /// Monotonic identity for queue payloads. Every queue or metadata mutation
    /// advances it so frontends can discard delayed events or snapshots from an
    /// older state, including metadata-only changes that keep preloads valid.
    pub(crate) fn revision(&self) -> u64 {
        self.state_revision
    }

    /// Check and consume the exact next occurrence while holding the queue lock.
    /// Track IDs alone cannot distinguish repeated entries or repeat-one.
    pub(crate) fn commit_preloaded_next(&mut self, token: PreloadToken) -> Option<&Track> {
        if token.revision != self.order_revision.current()
            || !token.is_current()
            || self.peek_next(false).is_none()
        {
            return None;
        }
        token.disarm();
        self.next(false)
    }

    /// Move to the previous track and return it.
    /// If `user_initiated` is true, we bypass RepeatMode::One and skip to the previous track.
    pub fn previous(&mut self, user_initiated: bool) -> Option<&Track> {
        if self.tracks.is_empty() {
            return None;
        }

        let len = self.tracks.len();
        let current = self.current_index?;

        if self.repeat_mode == RepeatMode::One && !user_initiated {
            return self.current();
        }

        match self.repeat_mode {
            RepeatMode::All => {
                // Wrap around to the end
                if current == 0 {
                    self.current_index = Some(len - 1);
                } else {
                    self.current_index = Some(current - 1);
                }
            }
            RepeatMode::One | RepeatMode::Off => {
                if current > 0 {
                    self.current_index = Some(current - 1);
                } else {
                    return None;
                }
            }
        }

        self.current()
    }

    /// Jump to a specific index in the queue.
    pub fn jump_to(&mut self, index: usize) -> Option<&Track> {
        if index < self.tracks.len() {
            self.current_index = Some(index);
            self.current()
        } else {
            None
        }
    }

    /// Snapshot the stable entry identity and track at a play-order position
    /// without moving the cursor. Entry IDs distinguish duplicate occurrences
    /// of the same track, so a caller can re-find the exact entry after slow
    /// preparation even if queue edits moved it.
    pub(crate) fn entry_snapshot_at_play_order(&self, index: usize) -> Option<(u64, Track)> {
        let actual_index = self.resolve_index(index)?;
        Some((
            *self.entry_ids.get(actual_index)?,
            self.tracks.get(actual_index)?.clone(),
        ))
    }

    /// Current track for a stable entry identity, wherever queue edits have
    /// moved that entry in the play order.
    pub(crate) fn entry_track_by_id(&self, entry_id: u64) -> Option<Track> {
        let actual_index = self
            .entry_ids
            .iter()
            .position(|&candidate| candidate == entry_id)?;
        self.tracks.get(actual_index).cloned()
    }

    /// Move the cursor to a stable entry identity at its current play-order
    /// position and return that entry's track.
    pub(crate) fn jump_to_entry(&mut self, entry_id: u64) -> Option<&Track> {
        let actual_index = self
            .entry_ids
            .iter()
            .position(|&candidate| candidate == entry_id)?;
        let play_order_index = if self.shuffle {
            self.shuffle_indices
                .iter()
                .position(|&actual| actual == actual_index)?
        } else {
            actual_index
        };
        self.current_index = Some(play_order_index);
        self.tracks.get(actual_index)
    }

    // =========================================================================
    // Shuffle
    // =========================================================================

    /// Enable or disable shuffle mode.
    pub fn set_shuffle(&mut self, enabled: bool) {
        // Resolve current track before shuffling so we know what is playing NOW
        let actual_current = self.current_index.and_then(|idx| self.resolve_index(idx));

        self.shuffle = enabled;
        if enabled {
            self.do_shuffle();

            // If we had a current track before shuffling, ensure it stays the current track
            // by updating current_index to its new position in the shuffled list
            if let Some(actual) = actual_current
                && let Some(shuffled_pos) = self.shuffle_indices.iter().position(|&x| x == actual)
            {
                self.current_index = Some(shuffled_pos);
            }
        } else {
            // Restore natural order
            self.rebuild_shuffle_indices();
            self.current_index = actual_current;
        }
    }

    /// Start the current track first, then shuffle every other track as upcoming.
    /// This is used when replacing a queue for Shuffle All, where tracks before
    /// the selected start item have not been played and must not become history.
    pub fn shuffle_upcoming_from_current(&mut self) {
        let Some(current_track_index) = self.current_index.and_then(|idx| self.resolve_index(idx))
        else {
            self.set_shuffle(true);
            return;
        };

        let mut upcoming: Vec<usize> = (0..self.tracks.len())
            .filter(|&index| index != current_track_index)
            .collect();
        shuffle_indices(&mut upcoming);

        self.shuffle_indices.clear();
        self.shuffle_indices.push(current_track_index);
        self.shuffle_indices.extend(upcoming);
        self.shuffle = true;
        self.current_index = Some(0);
    }

    /// Returns whether shuffle is currently enabled.
    pub fn is_shuffle(&self) -> bool {
        self.shuffle
    }

    /// Set the repeat mode.
    pub fn set_repeat_mode(&mut self, mode: RepeatMode) {
        self.repeat_mode = mode;
    }

    /// Get the current repeat mode.
    pub fn get_repeat_mode(&self) -> RepeatMode {
        self.repeat_mode
    }

    /// Get all tracks in their current play order (natural or shuffled).
    pub fn get_play_order_tracks(&self) -> Vec<Track> {
        if self.shuffle {
            self.shuffle_indices
                .iter()
                .map(|&idx| self.tracks[idx].clone())
                .collect()
        } else {
            self.tracks.clone()
        }
    }

    /// Get entry IDs in play order, parallel to [`Self::get_play_order_tracks`].
    pub fn get_play_order_entry_ids(&self) -> Vec<u64> {
        if self.shuffle {
            self.shuffle_indices
                .iter()
                .map(|&idx| self.entry_ids[idx])
                .collect()
        } else {
            self.entry_ids.clone()
        }
    }

    /// Get all tracks in the queue (in their natural order).
    pub fn get_tracks(&self) -> &[Track] {
        &self.tracks
    }

    pub fn refresh_track_metadata(&mut self, tracks: &[Track]) -> bool {
        if self.tracks.is_empty() || tracks.is_empty() {
            return false;
        }
        let updates_by_id = track_updates_by_id(tracks);
        let mut changed = false;
        let mut preload_identity_changed = false;
        // Metadata refreshes update visible fields without treating them as a
        // queue-order edit. Only a new file identity invalidates a preload.
        for current in &mut self.data.tracks {
            let original = current.clone();
            if refresh_track_from_updates(current, &updates_by_id) {
                preload_identity_changed |= !same_preload_identity(&original, current);
                changed = true;
            }
        }
        if changed {
            self.state_revision = self.state_revision.wrapping_add(1);
        }
        if preload_identity_changed {
            self.order_revision.invalidate();
        }
        changed
    }

    pub(crate) fn replace_track_references_with_snapshot(
        &mut self,
        replacements: &HashMap<String, Track>,
    ) -> (bool, QueueTrackReferenceSnapshot) {
        if self.data.tracks.is_empty() || replacements.is_empty() {
            return (false, QueueTrackReferenceSnapshot::default());
        }
        let mut changes = Vec::new();
        let mut preload_identity_changed = false;
        for (current, &entry_id) in self.data.tracks.iter_mut().zip(&self.data.entry_ids) {
            let Some(replacement) = replacements.get(&current.id).cloned() else {
                continue;
            };
            let original = current.clone();
            if replace_track_from_map(current, replacements) {
                preload_identity_changed |= !same_preload_identity(&original, &replacement);
                changes.push(QueueTrackReferenceChange {
                    entry_id,
                    original,
                    replacement,
                });
            }
        }
        let changed = !changes.is_empty();
        if changed {
            self.state_revision = self.state_revision.wrapping_add(1);
        }
        if preload_identity_changed {
            self.order_revision.invalidate();
        }
        (changed, QueueTrackReferenceSnapshot(changes))
    }

    pub(crate) fn restore_track_references(
        &mut self,
        snapshot: &QueueTrackReferenceSnapshot,
    ) -> bool {
        let mut changed = false;
        let mut preload_identity_changed = false;
        for change in &snapshot.0 {
            let Some(index) = self
                .data
                .entry_ids
                .iter()
                .position(|&entry_id| entry_id == change.entry_id)
            else {
                continue;
            };
            if let Some(current) = self.data.tracks.get_mut(index)
                && current.id == change.replacement.id
                && same_track_metadata(current, &change.replacement)
            {
                preload_identity_changed |= !same_preload_identity(current, &change.original);
                *current = change.original.clone();
                changed = true;
            }
        }
        if changed {
            self.state_revision = self.state_revision.wrapping_add(1);
        }
        if preload_identity_changed {
            self.order_revision.invalidate();
        }
        changed
    }

    /// Get the number of tracks in the queue.
    pub fn len(&self) -> usize {
        self.tracks.len()
    }

    /// Check if the queue is empty.
    pub fn is_empty(&self) -> bool {
        self.tracks.is_empty()
    }

    /// Get the current playback index (relative to play order)
    pub fn get_current_index(&self) -> Option<usize> {
        self.current_index
    }

    // =========================================================================
    // Internal helpers
    // =========================================================================

    /// Resolve a "play order" index to an actual index in `self.tracks`.
    /// When shuffle is on, we go through `shuffle_indices`.
    fn resolve_index(&self, order_index: usize) -> Option<usize> {
        if self.shuffle {
            self.shuffle_indices.get(order_index).copied()
        } else {
            if order_index < self.tracks.len() {
                Some(order_index)
            } else {
                None
            }
        }
    }

    /// Rebuild shuffle_indices to be [0, 1, 2, ..., n-1] (natural order).
    fn rebuild_shuffle_indices(&mut self) {
        self.shuffle_indices = (0..self.tracks.len()).collect();
    }

    /// Insert a track at the given play-order position and return the inserted index.
    /// When shuffle is on, we append to the natural track list and update the play order.
    fn insert_at_play_order(&mut self, order_index: usize, track: Track) -> usize {
        let entry_id = self.allocate_entry_id();
        if self.shuffle {
            let actual_idx = self.tracks.len();
            let insert_at = order_index.min(self.shuffle_indices.len());
            self.tracks.push(track);
            self.entry_ids.push(entry_id);
            self.shuffle_indices.insert(insert_at, actual_idx);
            insert_at
        } else {
            let insert_at = order_index.min(self.tracks.len());
            self.tracks.insert(insert_at, track);
            self.entry_ids.insert(insert_at, entry_id);
            self.rebuild_shuffle_indices();
            insert_at
        }
    }

    /// Drop tracks whose actual indices are not in `keep`, preserving both the
    /// natural order of the survivors and their relative shuffled play order.
    /// Only meaningful while shuffle mode is active.
    fn retain_shuffle_tracks(&mut self, keep: &HashSet<usize>) {
        let old_tracks = std::mem::take(&mut self.tracks);
        let old_entry_ids = std::mem::take(&mut self.entry_ids);
        let mut remapped = vec![usize::MAX; old_tracks.len()];
        let mut kept_tracks = Vec::with_capacity(keep.len());
        let mut kept_entry_ids = Vec::with_capacity(keep.len());
        for (old_idx, (track, entry_id)) in old_tracks.into_iter().zip(old_entry_ids).enumerate() {
            if keep.contains(&old_idx) {
                remapped[old_idx] = kept_tracks.len();
                kept_tracks.push(track);
                kept_entry_ids.push(entry_id);
            }
        }
        self.tracks = kept_tracks;
        self.entry_ids = kept_entry_ids;
        self.shuffle_indices.retain_mut(|actual| {
            let new_idx = remapped[*actual];
            if new_idx == usize::MAX {
                false
            } else {
                *actual = new_idx;
                true
            }
        });
    }

    /// Perform Fisher-Yates shuffle on the indices.
    /// It keeps the already played tracks and current track in their natural order,
    /// and only shuffles the upcoming (unplayed) tracks.
    fn do_shuffle(&mut self) {
        if self.tracks.len() <= 1 {
            return;
        }

        let actual_current = self.current_index.and_then(|idx| self.resolve_index(idx));

        // Determine the split point: everything before this point (history + current) stays intact.
        // Everything after this point is shuffled.
        let split_point = match actual_current {
            Some(actual) => actual + 1,
            None => 0,
        };

        // Create the new shuffle_indices list
        self.shuffle_indices.clear();

        // 1. Preserve history and the current track in their natural order
        for i in 0..split_point {
            if i < self.tracks.len() {
                self.shuffle_indices.push(i);
            }
        }

        // 2. Create a pool of upcoming tracks to shuffle
        let mut pool: Vec<usize> = (split_point..self.tracks.len()).collect();

        let len = pool.len();
        if len > 1 {
            shuffle_indices(&mut pool);
        }

        // 3. Append the shuffled pool
        self.shuffle_indices.extend(pool);
    }
}

struct QueueTrackReferenceChange {
    entry_id: u64,
    original: Track,
    replacement: Track,
}

#[derive(Default)]
pub(crate) struct QueueTrackReferenceSnapshot(Vec<QueueTrackReferenceChange>);

fn shuffle_indices(indices: &mut [usize]) {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};
    use std::time::SystemTime;

    if indices.len() <= 1 {
        return;
    }

    let seed = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let mut hasher = DefaultHasher::new();
    seed.hash(&mut hasher);
    let mut rng_state = hasher.finish();

    for i in (1..indices.len()).rev() {
        rng_state ^= rng_state << 13;
        rng_state ^= rng_state >> 7;
        rng_state ^= rng_state << 17;
        let j = (rng_state as usize) % (i + 1);
        indices.swap(i, j);
    }
}

pub(crate) fn same_preload_identity(left: &Track, right: &Track) -> bool {
    left.id == right.id
        && left.file_path == right.file_path
        && left.file_size == right.file_size
        && left.file_modified_unix == right.file_modified_unix
}

// Implement Default so callers can use PlaybackQueue::default()
impl Default for PlaybackQueue {
    fn default() -> Self {
        Self::new()
    }
}

/// Tauri managed-state wrapper for the playback queue.
/// Lives here (not in commands/) because it is part of the audio domain.
pub struct QueueState(pub std::sync::Mutex<PlaybackQueue>);

#[cfg(test)]
mod tests;
