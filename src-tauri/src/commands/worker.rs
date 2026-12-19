//! Shared helper for running blocking Tauri command work off the main thread.

/// Run a blocking task on Tauri's blocking worker pool, returning its error
/// label as a string when the worker fails to join.
///
/// SQLite queries, filesystem access, image decoding, and platform/D-Bus calls
/// must not run on the main thread or an async executor task.
pub(crate) async fn run_blocking<T: Send + 'static>(
    label: &'static str,
    task: impl FnOnce() -> T + Send + 'static,
) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(task)
        .await
        .map_err(|error| format!("{label} worker failed: {error}"))
}

/// Same as [`run_blocking`], reporting a worker failure as [`AppError::Other`].
pub(crate) async fn run_blocking_app<T: Send + 'static>(
    label: &'static str,
    task: impl FnOnce() -> T + Send + 'static,
) -> Result<T, crate::error::AppError> {
    run_blocking(label, task)
        .await
        .map_err(crate::error::AppError::Other)
}
