thread_local! {
    static BEFORE_TRACK_EQ_RUNTIME_APPLY_HOOK: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::RefCell::new(None) };
}

pub(crate) fn set_before_track_eq_runtime_apply_hook_for_test(hook: Box<dyn FnOnce()>) {
    BEFORE_TRACK_EQ_RUNTIME_APPLY_HOOK.with(|slot| *slot.borrow_mut() = Some(hook));
}

pub(crate) fn run_before_track_eq_runtime_apply_hook() {
    if let Some(hook) = BEFORE_TRACK_EQ_RUNTIME_APPLY_HOOK.with(|slot| slot.borrow_mut().take()) {
        hook();
    }
}
