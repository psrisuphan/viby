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
