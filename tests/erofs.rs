use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

use fs_erofs::mkfs::{self, Node, NodeMeta};

#[test]
fn extracts_erofs_tree_with_modes_and_symlinks() {
    let mut entries = BTreeMap::new();
    entries.insert(
        "etc".to_string(),
        Node::Dir {
            mode: mkfs::DEFAULT_DIR_MODE,
            entries: BTreeMap::from([(
                "os-release".to_string(),
                Node::File {
                    mode: 0o100640,
                    data: b"ID=fedora\nVERSION=\"45 (Xfce)\"\n".to_vec(),
                    meta: NodeMeta::default(),
                    xattrs: Vec::new(),
                },
            )]),
            meta: NodeMeta::default(),
            xattrs: Vec::new(),
        },
    );
    entries.insert(
        "usr".to_string(),
        Node::Dir {
            mode: mkfs::DEFAULT_DIR_MODE,
            entries: BTreeMap::from([(
                "bin".to_string(),
                Node::Dir {
                    mode: mkfs::DEFAULT_DIR_MODE,
                    entries: BTreeMap::from([(
                        "xfce4-session".to_string(),
                        Node::File {
                            mode: mkfs::DEFAULT_FILE_MODE,
                            data: vec![0x7f; 300_000],
                            meta: NodeMeta::default(),
                            xattrs: Vec::new(),
                        },
                    )]),
                    meta: NodeMeta::default(),
                    xattrs: Vec::new(),
                },
            )]),
            meta: NodeMeta::default(),
            xattrs: Vec::new(),
        },
    );
    entries.insert(
        "bin".to_string(),
        Node::Symlink {
            mode: mkfs::DEFAULT_SYMLINK_MODE,
            target: "usr/bin".to_string(),
            meta: NodeMeta::default(),
            xattrs: Vec::new(),
        },
    );
    let image = mkfs::build_image(
        Node::Dir {
            mode: mkfs::DEFAULT_DIR_MODE,
            entries,
            meta: NodeMeta::default(),
            xattrs: Vec::new(),
        },
        12,
    )
    .expect("build EROFS image");

    let work = tempfile::tempdir().expect("tempdir");
    let image_path = work.path().join("rootfs.img");
    std::fs::write(&image_path, image).expect("write image");
    assert_eq!(
        isolith::detect(&image_path).expect("detect image"),
        isolith::ImageFormat::Erofs
    );
    let output = work.path().join("root");
    let stats = isolith::erofs::extract(&image_path, &output).expect("extract EROFS");

    assert_eq!(stats.files, 2);
    assert_eq!(stats.directories, 3);
    assert_eq!(stats.symlinks, 1);
    assert_eq!(
        std::fs::read(output.join("etc/os-release")).unwrap(),
        b"ID=fedora\nVERSION=\"45 (Xfce)\"\n"
    );
    assert_eq!(
        std::fs::metadata(output.join("etc/os-release"))
            .unwrap()
            .permissions()
            .mode()
            & 0o7777,
        0o640
    );
    assert_eq!(
        std::fs::read_link(output.join("bin")).unwrap(),
        PathBuf::from("usr/bin")
    );
    assert_eq!(
        std::fs::metadata(output.join("usr/bin/xfce4-session"))
            .unwrap()
            .len(),
        300_000
    );
}
