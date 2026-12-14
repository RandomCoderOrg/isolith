use std::path::PathBuf;
use std::process::Command;

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("testdata")
        .join(name)
}

#[test]
fn installs_nested_fedora_and_opensuse_fixtures() {
    for iso in ["fedora.iso", "opensuse.iso"] {
        let temp = tempfile::tempdir().expect("tempdir");
        let status = Command::new(env!("CARGO_BIN_EXE_isolith"))
            .args(["install"])
            .arg(fixture(iso))
            .arg("--out")
            .arg(temp.path())
            .arg("--force-arch")
            .status()
            .expect("run isolith");
        assert!(status.success(), "{iso} install failed");
        assert_eq!(
            std::fs::read(temp.path().join("etc/motd")).unwrap(),
            b"hello from ext4\n"
        );
        assert_eq!(
            std::fs::read_link(temp.path().join("bin/link")).unwrap(),
            PathBuf::from("../etc/motd")
        );
    }
}

#[test]
fn installs_full_layered_source_with_live_and_locale_layers() {
    let temp = tempfile::tempdir().expect("tempdir");
    let status = Command::new(env!("CARGO_BIN_EXE_isolith"))
        .arg("install")
        .arg(fixture("layered-install.iso"))
        .arg("--out")
        .arg(temp.path())
        .arg("--source")
        .arg("desktop-full")
        .arg("--force-arch")
        .status()
        .expect("run isolith");
    assert!(status.success(), "layered install failed");
    assert_eq!(
        std::fs::read(temp.path().join("etc/base.txt")).unwrap(),
        b"minimal base\n"
    );
    assert!(temp.path().join("usr/bin/gnome-shell").is_file());
    assert!(temp.path().join("etc/live.txt").is_file());
    assert!(temp.path().join("usr/share/locale/en.txt").is_file());
    assert!(
        temp.path()
            .join("usr/share/locale/standard-en.txt")
            .is_file()
    );
}
