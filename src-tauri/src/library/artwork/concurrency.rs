//! Bounded concurrency for artwork decode work.
//!
//! Cold-fetch measurement (throwaway test in the library command suite,
//! debug build, 2048x2048 PNG resized to 384px): a single cold fetch takes
//! ~35 ms, and 16 concurrent cold fetches finish in ~91 ms wall when run
//! on unbounded threads. Each decode may allocate up to the 128 MiB limit
//! enforced by the resizer, and a webview grid can fire far more requests
//! than there are cores, so dispatch is capped at the same worker count
//! the scan runner uses (`scan_worker_count`: parallelism clamped to
//! 1..=4). Excess requests wait asynchronously before any blocking worker
//! or decode buffer is committed; the synchronous service itself is
//! unchanged.
use std::sync::{Arc, OnceLock};

use tokio::sync::{OwnedSemaphorePermit, Semaphore};

/// Maximum concurrent artwork decodes, mirroring the scan runner bound.
pub(crate) fn artwork_worker_count(available_parallelism: usize) -> usize {
    available_parallelism.clamp(1, 4)
}

fn artwork_semaphore() -> Arc<Semaphore> {
    static SEMAPHORE: OnceLock<Arc<Semaphore>> = OnceLock::new();
    Arc::clone(SEMAPHORE.get_or_init(|| {
        Arc::new(Semaphore::new(artwork_worker_count(
            std::thread::available_parallelism()
                .map(|count| count.get())
                .unwrap_or(2),
        )))
    }))
}

/// Acquire one artwork decode slot. Hold the permit until the blocking
/// fetch completes so at most `artwork_worker_count` decodes run at once.
pub(crate) async fn acquire_artwork_permit() -> OwnedSemaphorePermit {
    artwork_semaphore()
        .acquire_owned()
        .await
        .expect("artwork semaphore is never closed")
}
