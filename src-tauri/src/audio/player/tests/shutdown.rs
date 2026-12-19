use super::super::{AudioCommand, AudioPlayer};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::thread;
use std::time::Duration;

const WATCHDOG: Duration = Duration::from_secs(5);

fn spawn_shutdown(action: impl FnOnce() + Send + 'static) -> Receiver<()> {
    let (returned_tx, returned_rx) = mpsc::channel();
    // Don't join: a shutdown regression must fail the test, not hang it.
    thread::spawn(move || {
        action();
        let _ = returned_tx.send(());
    });
    returned_rx
}

fn receive_shutdown(commands: &Receiver<AudioCommand>) -> Sender<()> {
    match commands.recv_timeout(WATCHDOG) {
        Ok(AudioCommand::Shutdown(ack)) => ack,
        Ok(_) => panic!("expected Shutdown as the next audio command"),
        Err(error) => panic!("did not receive Shutdown: {error}"),
    }
}

#[test]
fn drop_queues_shutdown_after_pending_commands_and_accepts_acknowledgement() {
    let (player, commands) = AudioPlayer::new_for_test();
    player.pause();
    player.resume();
    let returned = spawn_shutdown(move || drop(player));

    assert!(matches!(
        commands.recv_timeout(WATCHDOG),
        Ok(AudioCommand::Pause)
    ));
    assert!(matches!(
        commands.recv_timeout(WATCHDOG),
        Ok(AudioCommand::Resume)
    ));
    let ack = receive_shutdown(&commands);
    assert_eq!(returned.try_recv(), Err(TryRecvError::Empty));
    // Keep the sender alive until Drop returns, so this exercises the ack
    // rather than the reply-channel disconnect path.
    ack.send(())
        .expect("shutdown should still be awaiting its ack");
    returned.recv_timeout(WATCHDOG).expect("Drop after ack");
    drop(ack);
}

#[test]
fn shutdown_returns_when_acknowledgement_sender_is_dropped() {
    let (player, commands) = AudioPlayer::new_for_test();
    let returned = spawn_shutdown(move || player.shutdown());

    let ack = receive_shutdown(&commands);
    // Simulate the audio thread exiting without replying. Closing the command
    // queue also prevents the player's later Drop from queuing another request.
    drop(commands);
    drop(ack);
    returned
        .recv_timeout(WATCHDOG)
        .expect("shutdown after the ack sender disconnects");
}

#[test]
fn shutdown_returns_when_command_receiver_is_disconnected() {
    let (player, commands) = AudioPlayer::new_for_test();
    drop(commands);

    spawn_shutdown(move || player.shutdown())
        .recv_timeout(WATCHDOG)
        .expect("shutdown with no command receiver");
}
