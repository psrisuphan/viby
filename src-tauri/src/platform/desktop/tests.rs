use super::gtk_color;

#[test]
fn validates_native_theme_colors() {
    assert!(gtk_color("rgba(10, 20, 30, 0.5)").is_ok());
    assert!(gtk_color("red; } window { color: red").is_err());
}
