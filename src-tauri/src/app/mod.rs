mod bootstrap;
mod external_launch;
mod launch_args;
mod media_controls;
mod native_transport;
mod presence;
mod runtime;
pub(crate) mod state;
mod target_reference;
#[cfg(test)]
mod tests;
mod tray;
mod window_lifecycle;

pub use bootstrap::run;
pub(crate) use presence::{set_discord_rpc_enabled, set_discord_rpc_quality_enabled};
pub(crate) use window_lifecycle::{record_frontend_visibility, set_frontend_visibility};
