use super::super::playback::{PeqBandParam, validate_graphic_eq, validate_peq};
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
