use super::{MainThreadTask, label_updater};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

type Labels = Arc<Mutex<Vec<&'static str>>>;

fn queued_updater() -> (
    impl Fn(bool) + Send + 'static,
    mpsc::Receiver<MainThreadTask>,
    Labels,
) {
    let (tasks_tx, tasks) = mpsc::channel();
    let labels = Labels::default();
    let shown = Arc::clone(&labels);
    let update = label_updater(
        move |task| tasks_tx.send(task).unwrap(),
        move |label| shown.lock().unwrap().push(label),
    );
    (update, tasks, labels)
}

#[test]
fn label_update_does_not_wait_for_a_busy_main_thread() {
    let (update, tasks, labels) = queued_updater();
    let (done_tx, done) = mpsc::channel();

    // This thread stands in for the main thread: it waits for the audio thread
    // without running its queued tasks, as restoring preferences does.
    let audio = std::thread::spawn(move || {
        update(false);
        done_tx.send(()).unwrap();
    });
    done.recv_timeout(Duration::from_secs(5))
        .expect("the label update waited for the main thread");
    audio.join().unwrap();

    assert!(labels.lock().unwrap().is_empty());
    tasks.try_iter().for_each(|task| task());
    assert_eq!(*labels.lock().unwrap(), ["Play"]);
}

#[test]
fn queued_label_updates_show_the_latest_state() {
    let (update, tasks, labels) = queued_updater();
    update(true);
    update(false);

    tasks.try_iter().for_each(|task| task());

    assert_eq!(*labels.lock().unwrap(), ["Play", "Play"]);
}

#[test]
fn unchanged_playback_state_queues_no_label_update() {
    let (update, tasks, _labels) = queued_updater();
    update(true);
    update(true);
    assert_eq!(tasks.try_iter().count(), 1);

    update(false);
    assert_eq!(tasks.try_iter().count(), 1);
}

/// macOS draws only the transparency of a template image, so an opaque
/// background would show as a solid square.
#[cfg(target_os = "macos")]
#[test]
fn menu_bar_icon_is_a_retina_sized_cutout() {
    let icon = super::MENU_BAR_ICON;
    let (width, height) = (icon.width() as usize, icon.height() as usize);
    assert_eq!(height, 44, "22 points at two pixels per point");

    let alpha = |x: usize, y: usize| icon.rgba()[(y * width + x) * 4 + 3];
    for (x, y) in [
        (0, 0),
        (width - 1, 0),
        (0, height - 1),
        (width - 1, height - 1),
    ] {
        assert_eq!(alpha(x, y), 0, "corner {x},{y} is not transparent");
    }
    let (centre_x, centre_y) = (width / 2, height / 2);
    assert_eq!(alpha(centre_x, centre_y), 255, "spindle");
    assert_eq!(alpha(centre_x + 4, centre_y), 0, "label ring");
    assert_eq!(alpha(centre_x + 9, centre_y), 255, "record");
}
