use super::track_eq_for_source;
use crate::audio::eq::{BAND_COUNT, EqParams};
use crate::models::TrackEqOverride;
use std::sync::Arc;

fn track_override() -> TrackEqOverride {
    TrackEqOverride {
        track_id: "track-2".to_string(),
        enabled: true,
        preamp_db: -2.5,
        gains: vec![1.0, -1.0],
        updated_at: "test".to_string(),
    }
}

#[test]
fn track_override_is_applied_to_eq_before_source_construction() {
    let global = Arc::new(EqParams::new());
    global.set(false, 3.0, [0.5; BAND_COUNT]);
    let effective = track_eq_for_source(&global, Some(&track_override()));

    let snapshot = effective.snapshot();
    assert!(snapshot.enabled);
    assert_eq!(snapshot.preamp_db, -2.5);
    assert_eq!(snapshot.gains_db[0], 1.0);
    assert_eq!(snapshot.gains_db[1], -1.0);
    assert!(snapshot.gains_db[2..].iter().all(|gain| *gain == 0.0));
}

#[test]
fn a_track_without_override_uses_the_latest_global_eq_snapshot() {
    let global = Arc::new(EqParams::new());
    let effective = track_eq_for_source(&global, None);
    global.set(true, 1.5, [2.0; BAND_COUNT]);

    let snapshot = effective.snapshot();
    assert!(snapshot.enabled);
    assert_eq!(snapshot.preamp_db, 1.5);
    assert_eq!(snapshot.gains_db, [2.0; BAND_COUNT]);
}
