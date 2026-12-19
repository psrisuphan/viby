// =============================================================================
// library/artwork/mod.rs — Artwork service
// =============================================================================
//
// Unified artwork selection/resize/fetch behind the `viby-artwork`
// protocol, the `get_track_artwork` IPC command and native media
// metadata. Transport adapters stay in `app::bootstrap`,
// `commands::library` and `integrations::media`.

pub(crate) mod concurrency;
pub(crate) mod resize;
pub(crate) mod selection;
pub(crate) mod service;

pub(crate) use concurrency::acquire_artwork_permit;

pub(crate) use resize::normalize_artwork_size;
pub use resize::{
    FULLSCREEN_ARTWORK_SIZE, STANDARD_ARTWORK_SIZE, THUMBNAIL_ARTWORK_SIZE, artwork_size_from_query,
};
pub use service::{fetch_raw_artwork, fetch_sized_artwork};
