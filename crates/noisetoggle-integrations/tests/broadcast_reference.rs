use noisetoggle_integrations::asar_archive::AsarArchive;
use noisetoggle_integrations::broadcast_patch_text::{BRIDGE_PAYLOAD, patch_main};
use noisetoggle_integrations::broadcast_stage::{
    archive_contains_bridge, existing_restore_backup, legacy_backup_path,
};

const MAIN: &str = "build/electron/main.js";

#[test]
fn rust_repack_matches_the_pinned_csharp_repack_byte_for_byte() {
    let original = include_bytes!("fixtures/broadcast-reference-clean.asar");
    let reference = include_bytes!("fixtures/broadcast-reference-patched.asar");
    let archive = AsarArchive::parse(original).expect("synthetic clean archive");
    let replaced_source = patch_main(archive.read_file(MAIN).unwrap(), BRIDGE_PAYLOAD).unwrap();
    let result = archive
        .repack_with_replacement(MAIN, &replaced_source)
        .unwrap();

    assert_eq!(result.len(), reference.len());
    if let Some(offset) = result
        .iter()
        .zip(reference)
        .position(|(actual, expected)| actual != expected)
    {
        panic!(
            "first difference at byte {offset}: Rust {:#04x}, pinned C# {:#04x}",
            result[offset], reference[offset]
        );
    }
}

#[test]
fn read_only_detection_recognizes_clean_and_patched_archives() {
    use std::fs;

    let dir = std::env::temp_dir().join(format!("noisetoggle-detect-{}", uuid::Uuid::new_v4()));
    fs::create_dir(&dir).unwrap();
    let clean = dir.join("clean.asar");
    let patched = dir.join("patched.asar");
    fs::write(
        &clean,
        include_bytes!("fixtures/broadcast-reference-clean.asar"),
    )
    .unwrap();
    fs::write(
        &patched,
        include_bytes!("fixtures/broadcast-reference-patched.asar"),
    )
    .unwrap();

    assert!(!archive_contains_bridge(&clean).unwrap());
    assert!(archive_contains_bridge(&patched).unwrap());

    // The versioned backup wins; the legacy name is only a fallback.
    let version = "2.2.0.10298";
    let versioned = dir.join(format!("app.asar.noisetoggle-clean-{version}"));
    fs::write(&versioned, b"versioned").unwrap();
    assert_eq!(
        existing_restore_backup(&dir, version),
        Some(versioned.clone())
    );

    let legacy = legacy_backup_path(&dir);
    fs::write(&legacy, b"legacy").unwrap();
    assert_eq!(
        existing_restore_backup(&dir, version),
        Some(versioned.clone())
    );
    assert_eq!(existing_restore_backup(&dir, "9.9.9"), Some(legacy));

    fs::remove_file(versioned).unwrap();
    fs::remove_file(dir.join("app.asar.noisetoggle-clean-2.2.0.10298")).ok();
    fs::remove_file(dir.join("app.asar.noisetoggle-backup")).ok();
    for path in [clean, patched] {
        fs::remove_file(path).unwrap();
    }
    fs::remove_dir(dir).unwrap();
}

#[cfg(windows)]
#[test]
fn stages_installs_and_restores_a_disposable_archive() {
    use noisetoggle_integrations::broadcast_stage::{
        prepare_install_with_build_notice, prepare_restore,
    };
    use std::fs;

    let original = include_bytes!("fixtures/broadcast-reference-clean.asar");
    let reference = include_bytes!("fixtures/broadcast-reference-patched.asar");
    let dir = std::env::temp_dir().join(format!("noisetoggle-asar-{}", uuid::Uuid::new_v4()));
    fs::create_dir(&dir).unwrap();
    let archive = dir.join("app.asar");
    fs::write(&archive, original).unwrap();

    let version = "2.2.0.10298";
    let mut building_notice = false;
    let install = prepare_install_with_build_notice(&archive, &dir, version, || {
        building_notice = true;
        assert_eq!(fs::read(&archive).unwrap(), original);
        assert_eq!(
            fs::read(dir.join(format!("app.asar.noisetoggle-clean-{version}"))).unwrap(),
            original
        );
    })
    .unwrap();
    assert!(building_notice);
    let backup = install.backup().to_path_buf();
    assert_eq!(fs::read(&archive).unwrap(), original);
    assert_eq!(fs::read(&backup).unwrap(), original);
    install.commit().unwrap();
    assert_eq!(fs::read(&archive).unwrap(), reference);

    let restore = prepare_restore(&archive, &dir, version).unwrap();
    assert_eq!(restore.backup(), backup);
    restore.commit().unwrap();
    assert_eq!(fs::read(&archive).unwrap(), original);
    assert_eq!(fs::read(&backup).unwrap(), original);

    let metadata = dir.join("app.asar.noisetoggle-clean-2.2.0.10298.json");
    fs::remove_file(archive).unwrap();
    fs::remove_file(backup).unwrap();
    fs::remove_file(metadata).unwrap();
    fs::remove_dir(dir).unwrap();
}
