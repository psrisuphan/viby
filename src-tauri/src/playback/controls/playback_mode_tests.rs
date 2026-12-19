use super::next_repeat_mode;
use crate::models::RepeatMode;

#[test]
fn repeat_cycle_matches_player_control_order() {
    assert_eq!(next_repeat_mode(RepeatMode::Off), RepeatMode::All);
    assert_eq!(next_repeat_mode(RepeatMode::All), RepeatMode::One);
    assert_eq!(next_repeat_mode(RepeatMode::One), RepeatMode::Off);
}
