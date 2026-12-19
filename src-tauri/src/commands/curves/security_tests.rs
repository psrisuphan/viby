use super::{MAX_EQ_FILTER_FILE_BYTES, read_eq_filter_file, validate_file_stem};

#[test]
fn curve_names_cannot_escape_their_directory() {
    assert!(validate_file_stem("Harman OE 2018").is_ok());
    for name in ["", ".", "..", "../secret", "folder/file", "folder\\file"] {
        assert!(validate_file_stem(name).is_err(), "accepted {name:?}");
    }
}

#[test]
fn rejects_oversized_eq_filter_files_before_reading() {
    let path = std::env::temp_dir().join(format!("viby-eq-{}.txt", uuid::Uuid::new_v4()));
    let file = std::fs::File::create(&path).unwrap();
    file.set_len(MAX_EQ_FILTER_FILE_BYTES + 1).unwrap();
    assert!(read_eq_filter_file(&path).unwrap_err().contains("2 MB"));
    std::fs::remove_file(path).unwrap();
}
