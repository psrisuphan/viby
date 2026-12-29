use super::super::playback::{
    PeqBandParam, validate_graphic_eq, validate_peq, validate_peq_for_enabled,
};
use super::{
    TargetCurve, is_curve_file, merge_embedded_and_imported_curves, parse_curve_points,
    read_curve_file,
};

#[test]
fn parses_whitespace_and_csv_curves_and_rejects_non_finite_points() {
    let points = parse_curve_points("# curve\n20 1.5\n100,-2\nNaN 0\n200 inf");
    assert_eq!(points, vec![(20.0, 1.5), (100.0, -2.0)]);
}

#[test]
fn rejects_out_of_contract_eq_parameters() {
    assert!(validate_graphic_eq(0.0, &[0.0; 10]).is_ok());
    assert!(validate_graphic_eq(13.0, &[0.0]).is_err());
    assert!(validate_graphic_eq(0.0, &[0.0; 11]).is_err());

    let valid = PeqBandParam {
        enabled: true,
        filter_type: 0,
        freq: 1000.0,
        gain: 0.0,
        q: 1.0,
    };
    assert!(validate_peq(0.0, &[valid]).is_ok());
    assert!(validate_peq(0.0, &[PeqBandParam { q: 0.0, ..valid }]).is_err());
}

#[test]
fn pass2_disabled_peq_may_exceed_band_limit_but_enabled_may_not() {
    let valid = PeqBandParam {
        enabled: true,
        filter_type: 0,
        freq: 1000.0,
        gain: 0.0,
        q: 1.0,
    };
    assert!(validate_peq(0.0, &[valid; 20]).is_ok());
    let over_limit = vec![valid; 21];
    // Enabled: the count limit applies (validate_peq is the enabled path).
    assert!(validate_peq(0.0, &over_limit).is_err());
    assert!(validate_peq_for_enabled(true, 0.0, &over_limit).is_err());
    // Disabled: over-limit legacy state must still be pushable so EQ can
    // be turned off, but band ranges are still validated.
    assert!(validate_peq_for_enabled(false, 0.0, &over_limit).is_ok());
    let mut invalid = over_limit.clone();
    invalid[0].q = 0.0;
    assert!(validate_peq_for_enabled(false, 0.0, &invalid).is_err());
}

#[test]
fn rejects_oversized_curve_files_before_reading() {
    let path = std::env::temp_dir().join(format!("viby-curve-{}.txt", uuid::Uuid::new_v4()));
    let file = std::fs::File::create(&path).unwrap();
    file.set_len(super::MAX_CURVE_FILE_BYTES + 1).unwrap();
    assert!(read_curve_file(&path).unwrap_err().contains("2 MB"));
    std::fs::remove_file(path).unwrap();
}

#[test]
fn recognizes_supported_curve_extensions() {
    let dir = std::env::temp_dir();
    for extension in ["txt", "CSV"] {
        let path = dir.join(format!("viby-curve-{}.{}", uuid::Uuid::new_v4(), extension));
        std::fs::write(&path, "20 0").unwrap();
        assert!(is_curve_file(&path));
        std::fs::remove_file(path).unwrap();
    }
}

#[test]
fn merges_embedded_curves_without_hiding_legacy_user_data() {
    let embedded = TargetCurve {
        name: "PEQdB Diamond β".to_string(),
        points: vec![(20.0, 1.0)],
    };
    let identical_legacy_copy = TargetCurve {
        name: "PEQdB Diamond Beta".to_string(),
        points: vec![(20.0, 1.0)],
    };
    let customized_legacy_curve = TargetCurve {
        name: "PEQdB Diamond Beta".to_string(),
        points: vec![(20.0, 2.0)],
    };

    let merged = merge_embedded_and_imported_curves(
        vec![embedded],
        vec![identical_legacy_copy, customized_legacy_curve],
    );

    assert_eq!(merged.len(), 2);
    assert!(
        merged
            .iter()
            .any(|curve| { curve.name == "PEQdB Diamond β" && curve.points == vec![(20.0, 1.0)] })
    );
    assert!(
        merged.iter().any(|curve| {
            curve.name == "PEQdB Diamond Beta" && curve.points == vec![(20.0, 2.0)]
        })
    );
}

#[test]
fn rejects_invalid_measurement_sizes_and_names() {
    assert!(super::validate_measurement_input("Valid", &[(20.0, 0.0)]).is_ok());
    assert!(super::validate_measurement_input("", &[(20.0, 0.0)]).is_err());
    assert!(
        super::validate_measurement_input("Valid", &vec![(20.0, 0.0); super::MAX_CURVE_POINTS + 1])
            .is_err()
    );
}

#[test]
fn rejects_measurement_points_during_deserialization() {
    let json = serde_json::to_string(&vec![(20.0, 0.0); super::MAX_CURVE_POINTS + 1]).unwrap();
    assert!(serde_json::from_str::<super::BoundedCurvePoints>(&json).is_err());
}

#[test]
fn loads_all_measurement_sources_with_first_source_precedence() {
    let root = std::env::temp_dir().join(format!("viby-sources-{}", uuid::Uuid::new_v4()));
    let user = root.join("user");
    let bundled = root.join("bundled");
    std::fs::create_dir_all(&user).unwrap();
    std::fs::create_dir_all(&bundled).unwrap();
    std::fs::write(user.join("shared.txt"), "20 1").unwrap();
    std::fs::write(bundled.join("shared.txt"), "20 2").unwrap();
    std::fs::write(bundled.join("other.csv"), "30,3").unwrap();

    let curves = super::load_headphone_measurements([user, bundled]);
    assert_eq!(curves.len(), 2);
    assert_eq!(
        curves
            .iter()
            .find(|curve| curve.name == "shared")
            .unwrap()
            .points,
        vec![(20.0, 1.0)]
    );
    std::fs::remove_dir_all(root).unwrap();
}

fn temp_curve_dir(label: &str) -> std::path::PathBuf {
    let path = std::env::temp_dir().join(format!("viby-{label}-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&path).unwrap();
    path
}

#[test]
fn deletes_every_supported_format_for_a_curve_name() {
    let dir = temp_curve_dir("curve-delete");
    std::fs::write(dir.join("Shared.txt"), "20 1").unwrap();
    std::fs::write(dir.join("Shared.csv"), "20 2").unwrap();
    std::fs::write(dir.join("Keep.txt"), "20 3").unwrap();

    super::delete_curve_files(&dir, "Shared", "Curve file not found").unwrap();
    assert!(!dir.join("Shared.txt").exists());
    assert!(!dir.join("Shared.csv").exists());
    assert!(dir.join("Keep.txt").exists());
    assert!(
        super::delete_curve_files(&dir, "Shared", "Curve file not found")
            .unwrap_err()
            .contains("Curve file not found")
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn deletes_curve_files_with_uppercase_extensions() {
    let dir = temp_curve_dir("curve-delete-case");
    std::fs::write(dir.join("X.CSV"), "20 1").unwrap();
    std::fs::write(dir.join("X.Txt"), "20 2").unwrap();
    std::fs::write(dir.join("Keep.txt"), "20 3").unwrap();
    std::fs::write(dir.join("X.CSV.bak"), "20 4").unwrap();
    std::fs::write(dir.join("Y.csv"), "20 5").unwrap();

    super::delete_curve_files(&dir, "X", "Curve file not found").unwrap();

    assert!(!dir.join("X.CSV").exists());
    assert!(!dir.join("X.Txt").exists());
    assert!(dir.join("Keep.txt").exists());
    assert!(dir.join("X.CSV.bak").exists());
    assert!(dir.join("Y.csv").exists());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn rejects_overwriting_existing_curve_files_when_copying() {
    let root = temp_curve_dir("curve-copy");
    let source_dir = root.join("source");
    let dest_dir = root.join("dest");
    std::fs::create_dir_all(&source_dir).unwrap();
    std::fs::create_dir_all(&dest_dir).unwrap();
    let source = source_dir.join("Harman.txt");
    std::fs::write(&source, "20 1").unwrap();

    std::fs::write(dest_dir.join("Harman.csv"), "20 9").unwrap();
    let error =
        super::copy_curve_file_without_overwrite(&source, &dest_dir, "Harman", "target curve")
            .unwrap_err();
    assert!(error.contains("already exists"), "{error}");
    assert_eq!(
        std::fs::read_to_string(dest_dir.join("Harman.csv")).unwrap(),
        "20 9"
    );
    assert!(!dest_dir.join("Harman.txt").exists());

    std::fs::remove_file(dest_dir.join("Harman.csv")).unwrap();
    super::copy_curve_file_without_overwrite(&source, &dest_dir, "Harman", "target curve").unwrap();
    std::fs::write(&source, "20 4").unwrap();
    let error =
        super::copy_curve_file_without_overwrite(&source, &dest_dir, "Harman", "target curve")
            .unwrap_err();
    assert!(error.contains("already exists"), "{error}");
    assert_eq!(
        std::fs::read_to_string(dest_dir.join("Harman.txt")).unwrap(),
        "20 1"
    );
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn rejects_overwriting_existing_headphone_measurements() {
    let dir = temp_curve_dir("measurement-save");
    let saved = super::save_headphone_measurement(&dir, "  My Curve  ", vec![(20.0, 1.0)]).unwrap();
    assert_eq!(saved.name, "My Curve");
    assert_eq!(
        std::fs::read_to_string(dir.join("My Curve.txt")).unwrap(),
        "20 1"
    );

    let error = super::save_headphone_measurement(&dir, "My Curve", vec![(20.0, 5.0)])
        .err()
        .expect("duplicate measurement should be rejected");
    assert!(error.contains("already exists"), "{error}");
    assert_eq!(
        std::fs::read_to_string(dir.join("My Curve.txt")).unwrap(),
        "20 1"
    );

    std::fs::remove_file(dir.join("My Curve.txt")).unwrap();
    std::fs::write(dir.join("My Curve.csv"), "20 7").unwrap();
    let error = super::save_headphone_measurement(&dir, "My Curve", vec![(20.0, 5.0)])
        .err()
        .expect("duplicate measurement should be rejected");
    assert!(error.contains("already exists"), "{error}");
    assert_eq!(
        std::fs::read_to_string(dir.join("My Curve.csv")).unwrap(),
        "20 7"
    );
    assert!(!dir.join("My Curve.txt").exists());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn dev_measurement_directories_are_disabled_in_packaged_builds() {
    let cwd = std::path::Path::new("/work");
    assert!(super::debug_headphone_measurement_dirs(Some(cwd), false).is_empty());
    assert!(super::debug_headphone_measurement_dirs(None, true).is_empty());
    assert_eq!(
        super::debug_headphone_measurement_dirs(Some(cwd), true),
        vec![
            std::path::PathBuf::from("/work/headphone-measurements"),
            std::path::PathBuf::from("/work/../headphone-measurements"),
        ]
    );
}

#[test]
fn pass2_measurement_save_must_round_trip() {
    let dir = temp_curve_dir("roundtrip");
    let points = (0..super::MAX_CURVE_POINTS)
        .map(|i| (10000.125 + i as f32 / 32.0, -0.012345678_f32))
        .collect();
    let saved = super::save_headphone_measurement(&dir, "Curve", points);
    let file = dir.join("Curve.txt");
    let len = std::fs::metadata(&file)
        .map(|m| m.len())
        .unwrap_or_default();
    let loaded = read_curve_file(&file);
    if file.exists() {
        std::fs::remove_file(file).unwrap();
    }
    std::fs::remove_dir(dir).unwrap();
    if saved.is_ok() {
        assert!(
            loaded.is_ok(),
            "saved {len} bytes, load error {:?}",
            loaded.err()
        );
    }
}

#[test]
fn measurement_at_exact_file_size_limit_round_trips() {
    // 91,181 copies of the 22-byte line "10000.125 -0.012345678" joined by
    // newlines total MAX_CURVE_FILE_BYTES + 10; the final gain "10" is
    // 10 bytes shorter than "-0.012345678", landing exactly on the limit.
    let mut points = vec![(10000.125_f32, -0.012345678_f32); 91_181];
    *points.last_mut().unwrap() = (10000.125, 10.0);
    assert_eq!(
        super::serialize_curve_points(&points).len() as u64,
        super::MAX_CURVE_FILE_BYTES
    );

    let dir = temp_curve_dir("exact-limit");
    let saved = super::save_headphone_measurement(&dir, "Exact", points);
    let file = dir.join("Exact.txt");
    let len = std::fs::metadata(&file)
        .map(|m| m.len())
        .unwrap_or_default();
    let loaded = read_curve_file(&file);
    if file.exists() {
        std::fs::remove_file(file).unwrap();
    }
    std::fs::remove_dir(dir).unwrap();

    if let Err(error) = &saved {
        panic!("measurement at the limit should save: {error}");
    }
    assert_eq!(len, super::MAX_CURVE_FILE_BYTES);
    let (_, loaded_points) = loaded.unwrap();
    assert_eq!(loaded_points.len(), 91_181);
    assert_eq!(loaded_points[0], (10000.125, -0.012345678));
    assert_eq!(loaded_points[91_180], (10000.125, 10.0));
}

#[test]
fn measurement_one_byte_over_file_size_limit_is_rejected_without_file() {
    // Same construction as the exact-limit case, but the final gain "0.1"
    // is only 9 bytes shorter, leaving the serialized curve one byte over.
    let mut points = vec![(10000.125_f32, -0.012345678_f32); 91_181];
    *points.last_mut().unwrap() = (10000.125, 0.1);
    assert_eq!(
        super::serialize_curve_points(&points).len() as u64,
        super::MAX_CURVE_FILE_BYTES + 1
    );

    let dir = temp_curve_dir("over-limit");
    let error = super::save_headphone_measurement(&dir, "Over", points)
        .err()
        .expect("over-limit measurement should be rejected");
    let file = dir.join("Over.txt");
    let file_exists = file.exists();
    let entry_count = std::fs::read_dir(&dir).unwrap().count();
    std::fs::remove_dir(dir).unwrap();

    assert!(error.contains("2 MB"), "{error}");
    assert!(!file_exists);
    assert_eq!(entry_count, 0);
}

#[test]
fn copy_rejects_oversized_curve_file_without_creating_destination() {
    let root = temp_curve_dir("copy-oversized");
    let source_dir = root.join("source");
    let dest_dir = root.join("dest");
    std::fs::create_dir_all(&source_dir).unwrap();
    std::fs::create_dir_all(&dest_dir).unwrap();
    let source = source_dir.join("Oversized.txt");
    let file = std::fs::File::create(&source).unwrap();
    file.set_len(super::MAX_CURVE_FILE_BYTES + 1).unwrap();
    drop(file);

    let error =
        super::copy_curve_file_without_overwrite(&source, &dest_dir, "Oversized", "target curve")
            .unwrap_err();
    let dest_exists = dest_dir.join("Oversized.txt").exists();
    std::fs::remove_dir_all(root).unwrap();

    assert!(error.contains("2 MB"), "{error}");
    assert!(!dest_exists);
}
