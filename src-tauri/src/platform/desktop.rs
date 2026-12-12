use serde::Deserialize;

#[cfg(target_os = "linux")]
fn linux_desktop_contains(name: &str) -> bool {
    [
        "XDG_CURRENT_DESKTOP",
        "XDG_SESSION_DESKTOP",
        "DESKTOP_SESSION",
    ]
    .iter()
    .filter_map(|key| std::env::var(key).ok())
    .any(|value| value.to_ascii_lowercase().contains(name))
}

pub(crate) fn is_kde_desktop() -> bool {
    #[cfg(target_os = "linux")]
    return linux_desktop_contains("kde");

    #[cfg(not(target_os = "linux"))]
    false
}

pub(crate) fn gnome_desktop_detected() -> bool {
    #[cfg(target_os = "linux")]
    return linux_desktop_contains("gnome");

    #[cfg(not(target_os = "linux"))]
    false
}

pub(crate) fn is_gnome_desktop() -> bool {
    gnome_desktop_detected()
}

// Theme values are consumed by the Linux GTK implementation; other platforms
// still deserialize the payload but intentionally leave it unused.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
#[derive(Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct NativeWindowTheme {
    pub background: String,
    pub foreground: String,
    pub hover: String,
    pub active: String,
    pub accent: String,
    pub border: String,
    pub dark: bool,
}

#[cfg(target_os = "linux")]
thread_local! {
    static NATIVE_WINDOW_CSS: std::cell::RefCell<Option<gtk::CssProvider>> = const { std::cell::RefCell::new(None) };
}

#[cfg(target_os = "linux")]
fn gtk_color(value: &str) -> Result<String, String> {
    gtk::gdk::RGBA::parse(value)
        .map(|color| color.to_string())
        .map_err(|_| format!("Invalid GTK color: {value}"))
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::gtk_color;

    #[test]
    fn validates_native_theme_colors() {
        assert!(gtk_color("rgba(10, 20, 30, 0.5)").is_ok());
        assert!(gtk_color("red; } window { color: red").is_err());
    }
}

pub(crate) fn set_native_window_theme(
    app: tauri::AppHandle,
    theme: NativeWindowTheme,
) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    {
        if !is_gnome_desktop() {
            return Ok(());
        }

        let background = gtk_color(&theme.background)?;
        let foreground = gtk_color(&theme.foreground)?;
        let hover = gtk_color(&theme.hover)?;
        let active = gtk_color(&theme.active)?;
        let accent = gtk_color(&theme.accent)?;
        let border = gtk_color(&theme.border)?;
        let css = format!(
            "headerbar {{ background-color: {background}; background-image: none; color: {foreground}; border-bottom: 1px solid {border}; box-shadow: none; }}\n\
             headerbar label {{ color: {foreground}; font-size: 13px; font-weight: 600; }}\n\
             headerbar:backdrop {{ opacity: 0.82; }}\n\
             headerbar button:not(.titlebutton) {{ color: {foreground}; background-color: transparent; background-image: none; border-color: transparent; box-shadow: none; }}\n\
             headerbar button:not(.titlebutton):hover {{ background-color: {hover}; }}\n\
             headerbar button:not(.titlebutton):active, headerbar button:not(.titlebutton):checked {{ background-color: {active}; }}\n\
             headerbar button:not(.titlebutton):focus {{ border-color: {accent}; }}"
        );
        let dark = theme.dark;

        app.run_on_main_thread(move || {
            use gtk::prelude::*;

            if let Some(settings) = gtk::Settings::default() {
                settings.set_gtk_application_prefer_dark_theme(dark);
            }
            NATIVE_WINDOW_CSS.with(|slot| {
                let mut slot = slot.borrow_mut();
                let provider = slot.get_or_insert_with(|| {
                    let provider = gtk::CssProvider::new();
                    if let Some(screen) = gtk::gdk::Screen::default() {
                        gtk::StyleContext::add_provider_for_screen(
                            &screen,
                            &provider,
                            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
                        );
                    }
                    provider
                });
                if let Err(error) = provider.load_from_data(css.as_bytes()) {
                    eprintln!("Failed to apply native window theme: {error}");
                }
            });
        })
        .map_err(|error| error.to_string())?;
    }

    #[cfg(not(target_os = "linux"))]
    let _ = (app, theme);

    Ok(())
}
