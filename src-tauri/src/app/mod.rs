mod bootstrap;
mod launch_args;
pub(crate) mod state;

pub use bootstrap::run;
pub(crate) use bootstrap::{
    set_discord_rpc_enabled, set_discord_rpc_quality_enabled, set_frontend_visibility,
};
