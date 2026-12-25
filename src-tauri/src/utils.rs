/// Returns the current UTC time as an ISO 8601 string (e.g. "2024-01-15T10:30:00Z").
pub fn current_timestamp() -> String {
    let now = std::time::SystemTime::now();
    let since_epoch = now
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let secs = since_epoch.as_secs();

    let days = secs / 86400;
    let time_of_day = secs % 86400;
    let hours = time_of_day / 3600;
    let minutes = (time_of_day % 3600) / 60;
    let seconds = time_of_day % 60;

    let (year, month, day) = days_to_date(days);

    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
        year, month, day, hours, minutes, seconds
    )
}

/// Returns the current UTC time as whole seconds since the Unix epoch.
pub fn current_unix_timestamp_seconds() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

/// Converts days since Unix epoch (1970-01-01) to (year, month, day).
/// Algorithm based on Howard Hinnant's civil_from_days.
fn days_to_date(days: u64) -> (u64, u64, u64) {
    let z = days + 719468;
    let era = z / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    (y, m, d)
}

const APP_IDENTIFIER: &str = "com.viby.app";
const PROFILER_LOG_FILE: &str = "viby_profiler.log";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AppDataPlatform {
    Windows,
    MacOs,
    Unix,
}

fn current_app_data_platform() -> AppDataPlatform {
    if cfg!(target_os = "windows") {
        AppDataPlatform::Windows
    } else if cfg!(target_os = "macos") {
        AppDataPlatform::MacOs
    } else {
        AppDataPlatform::Unix
    }
}

fn resolve_app_data_dir(
    platform: AppDataPlatform,
    env: impl Fn(&str) -> Option<std::ffi::OsString>,
) -> std::path::PathBuf {
    // Windows
    if platform == AppDataPlatform::Windows
        && let Some(appdata) = env("APPDATA")
    {
        return std::path::PathBuf::from(appdata).join(APP_IDENTIFIER);
    }
    // macOS
    if platform == AppDataPlatform::MacOs
        && let Some(home) = env("HOME")
    {
        return std::path::PathBuf::from(home)
            .join("Library")
            .join("Application Support")
            .join(APP_IDENTIFIER);
    }
    // Linux/Unix
    if let Some(xdg) = env("XDG_DATA_HOME") {
        return std::path::PathBuf::from(xdg).join(APP_IDENTIFIER);
    }
    if let Some(home) = env("HOME") {
        return std::path::PathBuf::from(home)
            .join(".local")
            .join("share")
            .join(APP_IDENTIFIER);
    }
    std::path::PathBuf::from(".")
}

fn crash_log_path_for(
    platform: AppDataPlatform,
    env: impl Fn(&str) -> Option<std::ffi::OsString>,
) -> std::path::PathBuf {
    resolve_app_data_dir(platform, env).join(PROFILER_LOG_FILE)
}

/// Resolve the application data directory before Tauri's setup hook, where
/// `app.path()` is not yet available. The environment-variable fallback
/// follows the same platform conventions Tauri uses later: APPDATA on
/// Windows, Application Support on macOS, and XDG_DATA_HOME/`.local/share`
/// on Linux and other Unix desktops.
pub fn get_app_data_dir() -> std::path::PathBuf {
    resolve_app_data_dir(current_app_data_platform(), |key| std::env::var_os(key))
}

pub fn log_rust_event(event_type: &str, message: &str) {
    let log_dir = get_app_data_dir();
    if std::fs::create_dir_all(&log_dir).is_ok() {
        let log_path = log_dir.join(PROFILER_LOG_FILE);
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log_path)
        {
            let ts = current_timestamp();
            let log_line = format!("[{}][RUST_{}] {}\n", ts, event_type.to_uppercase(), message);
            let _ = std::io::Write::write_all(&mut file, log_line.as_bytes());
        }
    }
}

pub(crate) fn playback_debug_enabled() -> bool {
    std::env::var("VIBY_PLAYBACK_DEBUG")
        .map(|value| matches!(value.as_str(), "1" | "true" | "TRUE" | "yes" | "on"))
        .unwrap_or(false)
}

pub(crate) fn debug_log_event(event_type: &str, message: &str) {
    if playback_debug_enabled() {
        log_rust_event(event_type, message);
    }
}

pub fn setup_panic_hook() {
    std::panic::set_hook(Box::new(|info| {
        let backtrace = std::backtrace::Backtrace::capture();
        let payload = info.payload();
        let message = if let Some(s) = payload.downcast_ref::<&str>() {
            *s
        } else if let Some(s) = payload.downcast_ref::<String>() {
            s.as_str()
        } else {
            "Unknown panic payload"
        };

        let location = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "unknown location".to_string());

        let log_message = format!(
            "\n================ RUST PANIC =================\n\
             Timestamp: {}\n\
             Panic occurred at: {}\n\
             Message: {}\n\
             Backtrace:\n{:?}\n\
             =============================================\n",
            current_timestamp(),
            location,
            message,
            backtrace
        );

        eprintln!("{}", log_message);

        let log_dir = get_app_data_dir();
        if std::fs::create_dir_all(&log_dir).is_ok() {
            let log_path = log_dir.join(PROFILER_LOG_FILE);
            if let Ok(mut file) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&log_path)
            {
                let _ = std::io::Write::write_all(&mut file, log_message.as_bytes());
            }
        }
    }));
}

/// Run an unwind-safe operation behind an optional-integration panic boundary.
/// Release builds must keep unwinding enabled for this boundary to recover.
pub(crate) fn catch_recoverable_panic<T>(
    operation: impl FnOnce() -> T + std::panic::UnwindSafe,
) -> Result<T, Box<dyn std::any::Any + Send>> {
    std::panic::catch_unwind(operation)
}

/// Convert the guarded decoder result into its silent-packet fallback on failure.
pub fn recover_opus_decode_result<E>(
    result: Result<Result<usize, E>, Box<dyn std::any::Any + Send>>,
) -> usize {
    match result {
        Ok(Ok(samples)) => samples,
        Ok(Err(_)) | Err(_) => 0,
    }
}

/// Result of initializing an optional platform integration.
#[derive(Debug, PartialEq, Eq)]
pub enum OptionalInitialization<T, E> {
    Ready(T),
    Unavailable(E),
    Panicked,
}

/// Recover a Rust panic during optional integration initialization so startup continues.
pub fn recover_optional_initialization<T, E>(
    initialize: impl FnOnce() -> Result<T, E> + std::panic::UnwindSafe,
) -> OptionalInitialization<T, E> {
    match catch_recoverable_panic(initialize) {
        Ok(Ok(value)) => OptionalInitialization::Ready(value),
        Ok(Err(error)) => OptionalInitialization::Unavailable(error),
        Err(_) => OptionalInitialization::Panicked,
    }
}

#[cfg(test)]
mod panic_recovery_tests;

#[cfg(all(test, target_family = "unix"))]
mod crash_signal_tests;

#[cfg(target_family = "unix")]
static CRASH_LOG_PATH: std::sync::OnceLock<std::ffi::CString> = std::sync::OnceLock::new();

/// Install signal handlers that capture fatal native crashes (SIGSEGV, SIGABRT, SIGBUS).
/// These bypass the Rust panic hook entirely, so without this handler we get no log at all.
/// The handler writes a marker to the profiler log using only async-signal-safe syscalls,
/// then re-raises the signal so the OS produces the default core dump / exit.
#[cfg(target_family = "unix")]
pub fn setup_crash_signal_handler() {
    use std::os::unix::ffi::OsStrExt;
    use std::sync::atomic::{AtomicBool, Ordering};

    // Resolve the log path before installing the handler so the signal context
    // never allocates or reads environment state.
    let log_path = crash_log_path_for(current_app_data_platform(), |key| std::env::var_os(key));
    if let Some(parent) = log_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(c_path) = std::ffi::CString::new(log_path.as_os_str().as_bytes().to_vec()) {
        let _ = CRASH_LOG_PATH.set(c_path);
    }

    // Guard against re-entrant signals (e.g. SIGSEGV inside the handler itself).
    static IN_HANDLER: AtomicBool = AtomicBool::new(false);

    extern "C" fn crash_handler(sig: libc::c_int) {
        // Prevent re-entrant invocation — just abort immediately.
        if IN_HANDLER.swap(true, Ordering::SeqCst) {
            unsafe {
                libc::_exit(128 + sig);
            }
        }

        // Build a minimal message using only stack memory (no heap allocation).
        // This is critical: malloc is NOT async-signal-safe and would deadlock.
        let sig_name = match sig {
            libc::SIGSEGV => "SIGSEGV (Segmentation fault)",
            libc::SIGABRT => "SIGABRT (Abort)",
            libc::SIGBUS => "SIGBUS (Bus error)",
            _ => "UNKNOWN SIGNAL",
        };

        // Write to stderr (fd 2) — async-signal-safe.
        let header = b"\n================ NATIVE CRASH =================\n";
        let signal_label = b"Signal: ";
        let newline = b"\n";
        let footer = b"================================================\n";
        unsafe {
            libc::write(2, header.as_ptr() as *const libc::c_void, header.len());
            libc::write(
                2,
                signal_label.as_ptr() as *const libc::c_void,
                signal_label.len(),
            );
            libc::write(2, sig_name.as_ptr() as *const libc::c_void, sig_name.len());
            libc::write(2, newline.as_ptr() as *const libc::c_void, newline.len());
            libc::write(2, footer.as_ptr() as *const libc::c_void, footer.len());
        }

        // Also append to the profiler log file using raw syscalls.
        // The path was resolved before the handler was installed; OnceLock::get
        // is a lock-free atomic load, so no heap allocation or locks occur here.
        if let Some(path) = CRASH_LOG_PATH.get() {
            unsafe {
                let fd = libc::open(
                    path.as_ptr(),
                    libc::O_WRONLY | libc::O_APPEND | libc::O_CREAT,
                    0o644,
                );
                if fd >= 0 {
                    libc::write(fd, header.as_ptr() as *const libc::c_void, header.len());
                    libc::write(
                        fd,
                        signal_label.as_ptr() as *const libc::c_void,
                        signal_label.len(),
                    );
                    libc::write(fd, sig_name.as_ptr() as *const libc::c_void, sig_name.len());
                    libc::write(fd, newline.as_ptr() as *const libc::c_void, newline.len());
                    libc::write(fd, footer.as_ptr() as *const libc::c_void, footer.len());
                    libc::close(fd);
                }
            }
        }

        // Re-raise with default handler so the OS produces a core dump / proper exit code.
        // The signal is blocked while its handler runs, so it stays pending and kills
        // the process as soon as this function returns.
        unsafe {
            libc::signal(sig, libc::SIG_DFL);
            libc::raise(sig);
        }
    }

    // SA_ONSTACK runs the handler on the thread's alternate signal stack. After a
    // stack overflow the normal stack has no room left for it, and the process
    // would die without a log entry. Rust's runtime provides that stack for the
    // main thread and for std::thread threads. Threads created by C libraries
    // (e.g. audio callbacks) may have none: the handler then runs on their normal
    // stack, so their overflows stay unlogged while other crashes are logged.
    unsafe {
        let mut action: libc::sigaction = std::mem::zeroed();
        action.sa_sigaction = crash_handler as *const () as libc::sighandler_t;
        action.sa_flags = libc::SA_ONSTACK;
        libc::sigemptyset(&mut action.sa_mask);
        for signal in [libc::SIGSEGV, libc::SIGABRT, libc::SIGBUS] {
            libc::sigaction(signal, &action, std::ptr::null_mut());
        }
    }
}

#[cfg(not(target_family = "unix"))]
pub fn setup_crash_signal_handler() {
    // No-op on non-Unix platforms
}
