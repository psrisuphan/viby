use tauri::{AppHandle, State};

use crate::NativeWindowTheme;
use crate::app::state::RendererLifecycleState;
use crate::audio::player::AudioPlayer;
use crate::diagnostics::{DiagnosticsSnapshot, DiagnosticsState};
use crate::integrations::discord::DiscordRpcState;
use crate::{DiscordRpcQualityEnabled, PresenceState};

#[tauri::command]
#[specta::specta]
pub fn exit_app(app: AppHandle) {
    app.exit(0);
}

#[tauri::command]
#[specta::specta]
pub fn set_discord_rpc_enabled(
    app: AppHandle,
    enabled: bool,
    rpc_enabled: State<'_, PresenceState>,
    rpc: State<'_, DiscordRpcState>,
    player: State<'_, AudioPlayer>,
) {
    crate::app::set_discord_rpc_enabled(app, enabled, rpc_enabled, rpc, player);
}

#[tauri::command]
#[specta::specta]
pub fn set_discord_rpc_quality_enabled(
    app: AppHandle,
    enabled: bool,
    quality_enabled: State<'_, DiscordRpcQualityEnabled>,
    player: State<'_, AudioPlayer>,
) {
    crate::app::set_discord_rpc_quality_enabled(app, enabled, quality_enabled, player);
}

#[tauri::command]
#[specta::specta]
pub fn set_diagnostics_enabled(enabled: bool, state: State<'_, DiagnosticsState>) {
    state.set_enabled(enabled);
}

#[tauri::command]
#[specta::specta]
pub fn get_diagnostics_snapshot(state: State<'_, DiagnosticsState>) -> DiagnosticsSnapshot {
    state.snapshot()
}

#[tauri::command]
#[specta::specta]
pub fn set_frontend_visible(app: AppHandle, visible: bool) {
    crate::app::set_frontend_visibility(&app, visible);
}

#[tauri::command]
#[specta::specta]
pub fn set_renderer_suspension_enabled(enabled: bool, state: State<'_, RendererLifecycleState>) {
    crate::platform::window_modes::set_renderer_suspension_enabled(enabled, state);
}

#[tauri::command]
#[specta::specta]
pub fn frontend_ready(app: AppHandle) {
    crate::platform::window_modes::frontend_ready(app);
}

#[tauri::command]
#[specta::specta]
pub fn show_mini_player(app: AppHandle) -> Result<(), String> {
    crate::platform::window_modes::show_mini_player(app)
}

#[tauri::command]
#[specta::specta]
pub fn leave_mini_player(app: AppHandle) -> Result<(), String> {
    crate::platform::window_modes::leave_mini_player(app)
}

#[tauri::command]
#[specta::specta]
pub fn show_theater_mode(app: AppHandle) -> Result<(), String> {
    crate::platform::window_modes::show_theater_mode(app)
}

#[tauri::command]
#[specta::specta]
pub fn leave_theater_mode(app: AppHandle) -> Result<(), String> {
    crate::platform::window_modes::leave_theater_mode(app)
}

#[tauri::command]
#[specta::specta]
pub fn is_kde_desktop() -> bool {
    crate::platform::desktop::is_kde_desktop()
}

#[tauri::command]
#[specta::specta]
pub fn is_gnome_desktop() -> bool {
    crate::platform::desktop::is_gnome_desktop()
}

#[tauri::command]
#[specta::specta]
pub fn set_native_window_theme(app: AppHandle, theme: NativeWindowTheme) -> Result<(), String> {
    crate::platform::desktop::set_native_window_theme(app, theme)
}
