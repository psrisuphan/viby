use super::*;

#[test]
fn eof_survives_a_queue_edit_between_validation_and_commit() {
    let tickets = PlaybackTransitionTickets::default();
    let source = tickets.issue_play();
    tickets.commit_source(source);
    let eof = NextTransition::Source(source);
    let explicit = NextTransition::Explicit(source);
    assert!(eof.is_current(&tickets));
    tickets.issue_queue_edit();
    assert!(eof.is_current(&tickets));
    assert!(!explicit.is_current(&tickets));
    tickets.issue_stop();
    assert!(!eof.is_current(&tickets));
}
