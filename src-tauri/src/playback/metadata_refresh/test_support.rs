use super::*;

/// Re-reconcile live player and queue references under the playback transition
/// lock after a duplicate merge commits. Any playback action that slipped into
/// the rekey/commit window may have installed a pre-commit duplicate row or a
/// survivor row with pre-merge metadata.
pub(super) fn reconcile_playback_tracks_after_commit(
    player: &AudioPlayer,
    queue: &QueueState,
    replacements: &HashMap<String, Track>,
) -> Result<MetadataRefresh, AppError> {
    let _transition = lock_playback_transition()?;
    reconcile_playback_tracks_after_commit_locked(player, queue, replacements)
}

pub(crate) fn reconcile_playback_tracks_after_commit_for_tests(
    player: &AudioPlayer,
    queue: &QueueState,
    replacements: &HashMap<String, Track>,
) -> Result<(), AppError> {
    reconcile_playback_tracks_after_commit(player, queue, replacements).map(|_| ())
}

pub(super) fn reconcile_committed_playback_tracks_with_publish(
    player: &AudioPlayer,
    queue: &QueueState,
    replacements: &HashMap<String, Track>,
    publish: impl FnOnce(MetadataRefresh),
) -> Result<(), AppError> {
    if replacements.is_empty() {
        return Ok(());
    }
    // Keep the transition lock through publication so a concurrent playback
    // action cannot emit a newer queue payload that this reconciliation then
    // overwrites with stale track data.
    let _transition = lock_playback_transition()?;
    let refresh = reconcile_playback_tracks_after_commit_locked(player, queue, replacements)?;
    publish(refresh);
    Ok(())
}

pub(crate) fn reconcile_committed_playback_tracks_for_tests(
    player: &AudioPlayer,
    queue: &QueueState,
    replacements: &HashMap<String, Track>,
    publish: impl FnOnce(),
) -> Result<(), AppError> {
    reconcile_committed_playback_tracks_with_publish(player, queue, replacements, |_| publish())
}

pub(super) fn apply_playback_alias_merge<T>(
    player: &AudioPlayer,
    queue: &QueueState,
    replacements: &HashMap<String, Track>,
    publish: impl Fn(MetadataRefresh),
    on_failure: impl FnOnce(),
    commit: impl FnOnce() -> Result<(T, HashMap<String, Track>), AppError>,
) -> Result<T, AppError> {
    apply_playback_alias_merge_with_install(
        Some((player, queue)),
        replacements,
        || Ok(()),
        publish,
        on_failure,
        commit,
    )
}

pub(crate) fn apply_playback_alias_merge_for_tests<T>(
    player: &AudioPlayer,
    queue: &QueueState,
    replacements: &HashMap<String, Track>,
    commit: impl FnOnce() -> Result<T, AppError>,
) -> Result<T, AppError> {
    apply_playback_alias_merge(
        player,
        queue,
        replacements,
        |_| {},
        || {},
        || commit().map(|value| (value, HashMap::new())),
    )
}

pub(crate) fn apply_playback_alias_merge_with_install_for_tests<T>(
    player: &AudioPlayer,
    queue: &QueueState,
    replacements: &HashMap<String, Track>,
    install_aliases: impl FnOnce() -> Result<(), AppError>,
    on_failure: impl FnOnce(),
    commit: impl FnOnce() -> Result<(T, HashMap<String, Track>), AppError>,
) -> Result<T, AppError> {
    apply_playback_alias_merge_with_install(
        Some((player, queue)),
        replacements,
        install_aliases,
        |_| {},
        on_failure,
        commit,
    )
}

/// Re-reads the rows for tracks held by the player or queue and applies them to both.
/// Kept free of Tauri handles so tests can drive rows written by a rescan through this path.
pub(super) fn refresh_playback_metadata_from_database(
    db: &Database,
    player: &AudioPlayer,
    queue: &QueueState,
) -> Result<MetadataRefresh, AppError> {
    let snapshot = super::load_playback_metadata_snapshot(db, player, queue)?;
    super::apply_playback_metadata_tracks(player, queue, &snapshot.tracks)
}
