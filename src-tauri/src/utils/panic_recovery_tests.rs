use super::catch_recoverable_panic;

#[test]
fn catches_optional_operation_panics_and_continues() {
    let result = catch_recoverable_panic(|| panic!("simulated optional integration panic"));

    assert!(result.is_err());
    assert!(matches!(catch_recoverable_panic(|| 42), Ok(42)));
}
