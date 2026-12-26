//! Each case crashes a re-executed copy of this test binary, because a fatal
//! signal cannot be observed from inside the process it kills.

use super::{crash_log_path_for, current_app_data_platform, setup_crash_signal_handler};
use std::hint::black_box;
use std::os::unix::process::ExitStatusExt;
use std::path::PathBuf;
use std::process::{Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

const CRASH_ENV: &str = "VIBY_TEST_CRASH";
const CHILD_TEST: &str = "utils::crash_signal_tests::crash_child";
const CHILD_TIMEOUT: Duration = Duration::from_secs(60);

struct TempHome(PathBuf);

impl TempHome {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("viby-crash-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for TempHome {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Crashes a child in `mode` and returns its exit status and log contents.
fn run_crash(mode: &str) -> (ExitStatus, String) {
    let home = TempHome::new();
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", CHILD_TEST, "--nocapture"])
        .env(CRASH_ENV, mode)
        // Every variable the log path is resolved from, so that the child
        // cannot reach the real log.
        .env("HOME", &home.0)
        .env("XDG_DATA_HOME", &home.0)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();

    let deadline = Instant::now() + CHILD_TIMEOUT;
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("{mode} child did not exit within {CHILD_TIMEOUT:?}");
        }
        std::thread::sleep(Duration::from_millis(10));
    };

    let log_path = crash_log_path_for(current_app_data_platform(), |key| {
        matches!(key, "HOME" | "XDG_DATA_HOME").then(|| home.0.clone().into_os_string())
    });
    let log = std::fs::read_to_string(log_path).unwrap_or_default();
    (status, log)
}

/// Asserts that the child died from one of `signals` and logged that signal once.
fn assert_logged_crash(mode: &str, signals: &[libc::c_int]) {
    let (status, log) = run_crash(mode);
    let signal = status.signal();
    assert!(
        signal.is_some_and(|signal| signals.contains(&signal)),
        "{mode}: unexpected {status:?}, log: {log:?}"
    );
    let label = match signal {
        Some(libc::SIGSEGV) => "SIGSEGV (Segmentation fault)",
        Some(libc::SIGBUS) => "SIGBUS (Bus error)",
        _ => "SIGABRT (Abort)",
    };
    assert_eq!(
        log,
        format!(
            "\n================ NATIVE CRASH =================\n\
             Signal: {label}\n\
             ================================================\n"
        ),
        "{mode}: {status:?}"
    );
}

#[test]
fn logs_segmentation_fault() {
    assert_logged_crash("segv", &[libc::SIGSEGV]);
}

#[test]
fn logs_bus_error() {
    assert_logged_crash("bus", &[libc::SIGBUS]);
}

#[test]
fn logs_abort() {
    assert_logged_crash("abort", &[libc::SIGABRT]);
}

// Hitting a stack guard page is SIGSEGV or SIGBUS depending on the platform.
// libtest runs tests on spawned threads, so the main thread is not covered.
#[test]
fn logs_stack_overflow() {
    assert_logged_crash("overflow", &[libc::SIGSEGV, libc::SIGBUS]);
}

#[expect(
    unconditional_recursion,
    reason = "overflowing the stack is the purpose of this function"
)]
fn overflow_stack(depth: u64) -> u64 {
    let frame = black_box([depth; 128]);
    let below = overflow_stack(depth + 1);
    // Using the frame afterwards rules out a tail call.
    below.wrapping_add(black_box(&frame)[0])
}

/// Not a test by itself: does nothing unless started by `run_crash`.
#[test]
fn crash_child() {
    let Some(mode) = std::env::var_os(CRASH_ENV) else {
        return;
    };
    // Crashing on purpose should not leave core files behind. macOS still adds a
    // `viby_lib` report per crash to ~/Library/Logs/DiagnosticReports.
    let no_core = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    unsafe { libc::setrlimit(libc::RLIMIT_CORE, &no_core) };
    setup_crash_signal_handler();

    match mode.to_str().unwrap() {
        // A real fault rather than raise(): address 16 is never mapped.
        "segv" => unsafe {
            std::ptr::without_provenance::<u8>(16).read_volatile();
        },
        "bus" => unsafe {
            libc::raise(libc::SIGBUS);
        },
        "abort" => std::process::abort(),
        "overflow" => {
            black_box(overflow_stack(0));
        }
        mode => panic!("unknown crash mode {mode}"),
    }
    unreachable!("the process should have been killed by a signal");
}
