use super::*;
use crate::platform::window_state::{WindowState, clamp_window_axis, window_state_from_dimensions};

#[test]
fn clamps_fitting_window_inside_work_area() {
    assert_eq!(clamp_window_axis(-200, 800, 0, 1200), 0);
    assert_eq!(clamp_window_axis(700, 800, 0, 1200), 400);
}

#[test]
fn keeps_oversized_window_partially_visible() {
    assert_eq!(clamp_window_axis(-1_000, 1_000, 0, 800), -920);
    assert_eq!(clamp_window_axis(1_000, 1_000, 0, 800), 720);
}

#[test]
fn accepts_legacy_size_only_state() {
    let state: WindowState = serde_json::from_str(r#"{"width": 1200, "height": 800}"#)
        .expect("legacy window state should remain readable");

    assert_eq!(state.x, None);
    assert_eq!(state.y, None);
    assert_eq!(state.width, 1200);
    assert_eq!(state.height, 800);
}

#[test]
fn rejects_window_state_below_minimum_dimensions() {
    assert!(window_state_from_dimensions(959, 680, Some(0), Some(0)).is_none());
    assert!(window_state_from_dimensions(960, 679, Some(0), Some(0)).is_none());
    assert!(window_state_from_dimensions(960, 680, Some(0), Some(0)).is_some());
}

#[test]
fn throttles_resize_writes_but_allows_close_flush() {
    let throttle = WindowStateWriteThrottle::default();

    assert!(throttle.allow(false));
    assert!(!throttle.allow(false));
    assert!(throttle.allow(true));
}
