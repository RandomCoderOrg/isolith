use std::path::PathBuf;

use isolith::squashfs;

fn fixture() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("testdata/tiny.squashfs")
}

#[test]
fn lists_and_extracts_squashfs() {
    let entries = squashfs::list(fixture()).expect("list");
    assert!(entries.iter().any(|entry| entry.path == "etc/motd"));
    assert!(entries.iter().any(|entry| entry.path == "bin/link"));

    let temp = tempfile::tempdir().expect("tempdir");
    let stats = squashfs::extract(fixture(), temp.path()).expect("extract");
    assert!(stats.files >= 1);
    assert!(stats.symlinks >= 1);
    assert_eq!(
        std::fs::read(temp.path().join("etc/motd")).unwrap(),
        b"hello isolith\n"
    );
    let target = std::fs::read_link(temp.path().join("bin/link")).unwrap();
    assert_eq!(target, PathBuf::from("../etc/motd"));
}
