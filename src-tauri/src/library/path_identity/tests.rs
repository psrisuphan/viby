use super::{is_direct_spelling, preferred_spelling};
use std::path::Path;

#[test]
fn preferred_spelling_prefers_direct_path_then_lexical_order() {
    let target = Path::new("/library/z-song.wav");
    assert_eq!(
        preferred_spelling(["/library/a-alias.wav", "/library/z-song.wav"], target),
        Some("/library/z-song.wav")
    );
    assert_eq!(
        preferred_spelling(
            ["/library/a-alias.wav", "/library/./album/../z-song.wav"],
            target
        ),
        Some("/library/./album/../z-song.wav")
    );
    assert_eq!(
        preferred_spelling(["/library/b-alias.wav", "/library/a-alias.wav"], target),
        Some("/library/a-alias.wav")
    );
}

#[test]
fn direct_spelling_normalizes_lexical_components_and_relative_paths() {
    let target = Path::new("/library/z-song.wav");
    assert!(is_direct_spelling(
        Path::new("/library/./album/../z-song.wav"),
        target
    ));
    assert!(is_direct_spelling(
        Path::new("/../../library/z-song.wav"),
        target
    ));
    assert!(!is_direct_spelling(
        Path::new("/library/a-alias.wav"),
        target
    ));

    let cwd = std::env::current_dir()
        .expect("test working directory")
        .canonicalize()
        .expect("canonical test working directory");
    let relative_target = cwd.join("library").join("z-song.wav");
    assert!(is_direct_spelling(
        Path::new("./library/./album/../z-song.wav"),
        &relative_target
    ));
    assert!(!is_direct_spelling(
        Path::new("./library/a-alias.wav"),
        &relative_target
    ));
}

#[test]
fn direct_spelling_normalizes_windows_verbatim_and_lexical_paths() {
    let target = Path::new(r"C:\Music Library\Artist\song.wav");
    assert!(is_direct_spelling(
        Path::new(r"\\?\C:\Music Library\Artist\song.wav"),
        target
    ));
    assert!(is_direct_spelling(
        Path::new(r"C:\Music Library\Artist\.\Album\..\song.wav"),
        target
    ));
    assert!(!is_direct_spelling(
        Path::new(r"\\?\C:\Music Library\alias.wav"),
        target
    ));

    let unc = Path::new(r"\\server\share\Music\song.wav");
    assert!(is_direct_spelling(
        Path::new(r"\\?\UNC\server\share\Music\song.wav"),
        unc
    ));
    assert!(is_direct_spelling(
        Path::new(r"\\server\share\Music\.\song.wav"),
        unc
    ));
    assert!(!is_direct_spelling(
        Path::new(r"\\?\UNC\server\share\Alias\song.wav"),
        unc
    ));
}
