#[cfg(panic = "abort")]
compile_error!("Viby requires panic=unwind for its decoder and media-control recovery guards");

mod app;
pub mod audio;
pub mod commands;
pub mod diagnostics;
pub mod error;
pub mod integrations;
pub mod library;
pub mod models;
pub mod platform;
pub mod playback;
pub mod utils;

pub use app::run;
pub use app::state::{
    ArtworkCache, DiscordRpcQualityEnabled, FrontendVisible, NormalizationAnalysisLock,
    NormalizationAnalysisStart, PresenceState, ScanLock,
};
pub use commands::registry::ipc_builder;
pub use platform::desktop::NativeWindowTheme;
