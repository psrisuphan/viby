use super::*;
use std::path::PathBuf;

struct TempTestDir(PathBuf);

impl TempTestDir {
    fn new() -> Self {
        static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "viby-target-reference-{}-{}",
            std::process::id(),
            NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&path).expect("temporary test directory should be created");
        Self(path)
    }
}

impl Drop for TempTestDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn copies_canonical_target_curves_to_a_fresh_profile() {
    let source = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target-reference");
    let profile = TempTestDir::new();
    let target = profile.0.join("target-reference");

    let copied = copy_missing_target_reference_files(&source, &target)
        .expect("canonical target curves should be copied");

    assert!(copied > 0);
    let canonical_curve = "PEQdB Diamond Beta.txt";
    assert_eq!(
        std::fs::read(target.join(canonical_curve)).expect("curve should be copied"),
        std::fs::read(source.join(canonical_curve)).expect("canonical asset should exist")
    );
}

#[test]
fn preserves_existing_custom_and_legacy_target_curves() {
    let source = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target-reference");
    let profile = TempTestDir::new();
    let target = profile.0.join("target-reference");
    std::fs::create_dir_all(&target).expect("target directory should be created");
    let custom_canonical = b"user custom curve\n";
    let legacy_alias = b"legacy user curve\n";
    std::fs::write(target.join("PEQdB Diamond Beta.txt"), custom_canonical)
        .expect("custom canonical-name curve should be written");
    std::fs::write(target.join("PEQdB Diamond β.txt"), legacy_alias)
        .expect("legacy alias curve should be written");

    copy_missing_target_reference_files(&source, &target)
        .expect("missing canonical curves should be copied");

    assert_eq!(
        std::fs::read(target.join("PEQdB Diamond Beta.txt")).unwrap(),
        custom_canonical
    );
    assert_eq!(
        std::fs::read(target.join("PEQdB Diamond β.txt")).unwrap(),
        legacy_alias
    );
    assert_eq!(
        std::fs::read(target.join("Harman IE 2019.txt")).unwrap(),
        std::fs::read(source.join("Harman IE 2019.txt")).unwrap()
    );
}
