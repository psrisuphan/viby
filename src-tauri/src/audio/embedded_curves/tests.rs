use super::get_embedded_curves;

#[test]
fn canonical_distribution_contains_all_embedded_curves() {
    let curves = get_embedded_curves();
    let names: Vec<_> = curves.iter().map(|curve| curve.name.as_str()).collect();

    assert_eq!(curves.len(), 5);
    assert!(names.contains(&"Harman IE 2019"));
    assert!(names.contains(&"Harman OE 2018"));
    assert!(names.contains(&"HiFiEndgame"));
    assert!(names.contains(&"IEF Preference 2025"));
    assert!(names.contains(&"PEQdB Diamond β"));
    assert!(curves.iter().all(|curve| !curve.points.is_empty()));
}
