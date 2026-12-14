use std::path::PathBuf;

use isolith::{IsoImage, clean_path, inspect, plan, plan_with_source};

fn fixture() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("testdata/tiny.iso")
}

fn layered_fixture() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("testdata/layered-install.iso")
}

#[test]
fn inspects_fixture_metadata_and_architecture() {
    let mut image = IsoImage::open(fixture()).expect("open fixture");
    let report = inspect(&mut image).expect("inspect fixture");
    assert_eq!(report.schema_version, 1);
    assert!(report.volume.joliet);
    assert_eq!(report.architecture, "arm64");
    assert!(report.entries >= 4);
    assert!(report.rootfs_candidates.iter().any(|candidate| {
        candidate
            .path
            .eq_ignore_ascii_case("casper/minimal.squashfs")
    }));
}

#[test]
fn extracts_member_bytes() {
    let mut image = IsoImage::open(fixture()).expect("open fixture");
    let found = image.find("casper/minimal.squashfs").expect("find member");
    let mut data = Vec::new();
    image
        .copy_record(&found.record, &mut data)
        .expect("copy member");
    assert_eq!(data, b"ISOLITH-TEST-ROOTFS");
}

#[test]
fn plans_layered_casper_image() {
    let mut image = IsoImage::open(fixture()).expect("open fixture");
    let plan = plan(&mut image).expect("plan fixture");
    assert_eq!(plan.schema_version, 1);
    assert_eq!(plan.layout, "casper-layered");
    assert_eq!(plan.architecture, "arm64");
    assert!(plan.members.iter().any(|member| member.role == "base"));
}

#[test]
fn extracts_directory_tree_with_modes() {
    let mut image = IsoImage::open(fixture()).expect("open fixture");
    let temp = tempfile::tempdir().expect("tempdir");
    let stats = image
        .extract("casper", temp.path(), true)
        .expect("extract tree");
    assert!(stats.files >= 2);
    assert_eq!(
        std::fs::read(temp.path().join("minimal.squashfs")).unwrap(),
        b"ISOLITH-TEST-ROOTFS"
    );
    assert!(temp.path().join("install-sources.yaml").is_file());
}

#[test]
fn rejects_path_traversal() {
    assert!(clean_path("../etc/passwd").is_err());
    assert!(clean_path("casper/../../etc/passwd").is_err());
    assert_eq!(
        clean_path("/casper//minimal.squashfs").unwrap(),
        "casper/minimal.squashfs"
    );
}

#[test]
fn real_iso_smoke_test_when_requested() {
    let Ok(path) = std::env::var("ISOLITH_TEST_ISO") else {
        return;
    };
    let mut image = IsoImage::open(path).expect("open real ISO");
    let report = inspect(&mut image).expect("inspect real ISO");
    assert!(report.entries > 100, "expected a populated image");
    assert_ne!(
        report.architecture, "unknown",
        "architecture should be detected"
    );
    assert!(
        !report.rootfs_candidates.is_empty(),
        "expected a live rootfs candidate"
    );
}

#[test]
fn selects_full_layered_install_source() {
    let mut image = IsoImage::open(layered_fixture()).expect("open layered fixture");
    let full = plan_with_source(&mut image, Some("desktop-full")).expect("plan full source");
    assert_eq!(full.source.as_deref(), Some("desktop-full"));
    let paths = full
        .members
        .iter()
        .map(|member| (member.path.as_str(), member.role.as_str()))
        .collect::<Vec<_>>();
    assert_eq!(
        paths,
        vec![
            ("casper/minimal.squashfs", "base"),
            ("casper/minimal.standard.squashfs", "overlay"),
            ("casper/minimal.standard.live.squashfs", "live"),
            ("casper/minimal.en.squashfs", "locale"),
            ("casper/minimal.standard.en.squashfs", "locale"),
        ]
    );

    let default = plan(&mut image).expect("plan default source");
    assert_eq!(default.source.as_deref(), Some("desktop-minimal"));
    assert_eq!(
        default
            .members
            .iter()
            .map(|member| member.path.as_str())
            .collect::<Vec<_>>(),
        vec!["casper/minimal.squashfs", "casper/minimal.en.squashfs"]
    );

    assert!(plan_with_source(&mut image, Some("missing")).is_err());
}
