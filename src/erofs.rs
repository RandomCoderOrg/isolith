//! Read-only EROFS extraction for Fedora live images.
//!
//! Fedora 43+ live media keep the historical `LiveOS/squashfs.img` name but
//! store an EROFS filesystem, with the superblock at offset 1024. `fs-erofs`
//! reads LZ4, LZMA, DEFLATE, and ZSTD clusters without mounting or root.

use std::ffi::OsString;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use fs_core::{BlockRead, FileDevice};
use fs_erofs::{DirEntry, Filesystem, Inode};

use crate::fsutil::{ensure_directory, remove_non_directory};
use crate::image::ExtractStats;

const DIRECTORY: u16 = 0o040000;
const REGULAR: u16 = 0o100000;
const SYMLINK: u16 = 0o120000;

pub fn extract(image: impl AsRef<Path>, destination: impl AsRef<Path>) -> Result<ExtractStats> {
    let image = image.as_ref();
    let destination = destination.as_ref();
    if destination.exists() && !destination.is_dir() {
        bail!("destination {} is not a directory", destination.display());
    }
    fs::create_dir_all(destination)
        .with_context(|| format!("could not create {}", destination.display()))?;

    let device = Arc::new(FileDevice::open(image)?) as Arc<dyn BlockRead>;
    let filesystem = Filesystem::open(device)
        .with_context(|| format!("could not read EROFS image {}", image.display()))?;
    let root = filesystem
        .root_inode()
        .context("could not read the EROFS root inode")?;

    let mut stats = ExtractStats::default();
    let mut directory_modes = Vec::new();
    walk(
        &filesystem,
        &root,
        destination,
        Path::new(""),
        0,
        &mut stats,
        &mut directory_modes,
    )?;
    directory_modes.sort_by_key(|(path, _)| std::cmp::Reverse(path.components().count()));
    for (path, mode) in directory_modes {
        fs::set_permissions(path, fs::Permissions::from_mode(mode))
            .context("could not set directory mode")?;
    }
    Ok(stats)
}

fn walk(
    filesystem: &Filesystem,
    directory: &Inode,
    destination: &Path,
    relative: &Path,
    depth: usize,
    stats: &mut ExtractStats,
    directory_modes: &mut Vec<(PathBuf, u32)>,
) -> Result<()> {
    if depth > 128 {
        bail!("EROFS directory nesting exceeds 128 levels");
    }
    let entries = filesystem
        .read_dir(directory)
        .context("could not read an EROFS directory")?;
    for entry in entries {
        let Some(name) = entry_name(&entry)? else {
            continue;
        };
        let child = filesystem
            .read_inode(entry.nid)
            .with_context(|| format!("could not read EROFS inode {}", entry.nid))?;
        let child_relative = relative.join(&name);
        let target = destination.join(&child_relative);
        let mode = u32::from(child.mode);
        match child.mode & 0o170000 {
            DIRECTORY => {
                ensure_directory(destination, relative)?;
                if fs::symlink_metadata(&target)
                    .map(|metadata| metadata.file_type().is_symlink())
                    .unwrap_or(false)
                {
                    bail!("refusing to traverse symlink {}", target.display());
                }
                fs::create_dir_all(&target)
                    .with_context(|| format!("could not create {}", target.display()))?;
                directory_modes.push((target, mode & 0o7777));
                stats.directories += 1;
                walk(
                    filesystem,
                    &child,
                    destination,
                    &child_relative,
                    depth + 1,
                    stats,
                    directory_modes,
                )?;
            }
            REGULAR => {
                ensure_directory(destination, relative)?;
                remove_non_directory(&target)?;
                let mut output = OpenOptions::new()
                    .write(true)
                    .create(true)
                    .truncate(true)
                    .open(&target)
                    .with_context(|| format!("could not create {}", target.display()))?;
                let mut offset = 0u64;
                let mut buffer = vec![0u8; 1024 * 1024];
                while offset < child.size {
                    let take = (child.size - offset).min(buffer.len() as u64) as usize;
                    filesystem
                        .read_file(&child, offset, &mut buffer[..take])
                        .with_context(|| format!("could not read {}", target.display()))?;
                    output
                        .write_all(&buffer[..take])
                        .with_context(|| format!("could not write {}", target.display()))?;
                    offset += take as u64;
                }
                output.flush()?;
                fs::set_permissions(&target, fs::Permissions::from_mode(mode & 0o7777))
                    .with_context(|| format!("could not set mode on {}", target.display()))?;
                stats.files += 1;
                stats.bytes += child.size;
            }
            SYMLINK => {
                ensure_directory(destination, relative)?;
                remove_non_directory(&target)?;
                let link = filesystem
                    .read_symlink_target(&child)
                    .with_context(|| format!("could not read symlink {}", target.display()))?;
                let link = PathBuf::from(std::ffi::OsStr::from_bytes(&link));
                std::os::unix::fs::symlink(&link, &target).with_context(|| {
                    format!(
                        "could not create symlink {} -> {}",
                        target.display(),
                        link.display()
                    )
                })?;
                stats.symlinks += 1;
            }
            _ => {
                stats.skipped += 1;
            }
        }
    }
    Ok(())
}

fn entry_name(entry: &DirEntry) -> Result<Option<OsString>> {
    if entry.name == b"." || entry.name == b".." {
        return Ok(None);
    }
    if entry.name.is_empty() || entry.name.contains(&b'/') || entry.name.contains(&0) {
        bail!("unsafe EROFS entry name");
    }
    Ok(Some(
        std::ffi::OsStr::from_bytes(&entry.name).to_os_string(),
    ))
}
