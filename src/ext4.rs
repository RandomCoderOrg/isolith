//! Read-only ext2/3/4 extraction for `LiveOS/rootfs.img` images.
//!
//! Fedora and openSUSE live media often ship a disk image rather than a
//! SquashFS rootfs. `ext4-view` reads it without mounting or root privileges.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use ext4_view::{Ext4, FileType};

use crate::fsutil::{ensure_directory, remove_non_directory, sanitize_relative};
use crate::image::ExtractStats;

pub fn extract(image: impl AsRef<Path>, destination: impl AsRef<Path>) -> Result<ExtractStats> {
    let image = image.as_ref();
    let destination = destination.as_ref();
    if destination.exists() && !destination.is_dir() {
        bail!("destination {} is not a directory", destination.display());
    }
    fs::create_dir_all(destination)
        .with_context(|| format!("could not create {}", destination.display()))?;

    let filesystem = Ext4::load_from_path(image)
        .with_context(|| format!("could not read ext4 image {}", image.display()))?;
    let mut stats = ExtractStats::default();
    let mut directory_modes = Vec::new();
    walk(
        &filesystem,
        "/",
        destination,
        0,
        &mut stats,
        &mut directory_modes,
    )?;
    directory_modes.sort_by_key(|(path, _)| std::cmp::Reverse(path.components().count()));
    for (path, mode) in directory_modes {
        fs::set_permissions(path, fs::Permissions::from_mode(mode))
            .with_context(|| "could not set directory mode")?;
    }
    Ok(stats)
}

fn walk(
    filesystem: &Ext4,
    directory: &str,
    destination: &Path,
    depth: usize,
    stats: &mut ExtractStats,
    directory_modes: &mut Vec<(PathBuf, u32)>,
) -> Result<()> {
    if depth > 128 {
        bail!("ext4 directory nesting exceeds 128 levels");
    }
    let entries = filesystem
        .read_dir(directory)
        .with_context(|| format!("could not read ext4 directory {directory}"))?
        .collect::<std::result::Result<Vec<_>, _>>()
        .with_context(|| format!("could not enumerate ext4 directory {directory}"))?;
    for entry in entries {
        let path: std::path::PathBuf = entry.path().into();
        let path_text = path.to_string_lossy().to_string();
        // ext4 read_dir includes "." and ".."; Path::components() normalizes
        // those away, so inspect the raw final component instead.
        if path_text == "/."
            || path_text == "/.."
            || path_text.ends_with("/.")
            || path_text.ends_with("/..")
        {
            continue;
        }
        let relative = path_text.strip_prefix('/').unwrap_or(&path_text);
        if relative.is_empty() || relative == "." || relative == ".." {
            continue;
        }
        let relative = sanitize_relative(relative, "ext4")?;
        let target = destination.join(&relative);
        let metadata = entry
            .metadata()
            .with_context(|| format!("could not read metadata for {path_text}"))?;
        match metadata.file_type() {
            FileType::Directory => {
                ensure_directory(
                    destination,
                    relative.parent().unwrap_or_else(|| Path::new("")),
                )?;
                if fs::symlink_metadata(&target)
                    .map(|metadata| metadata.file_type().is_symlink())
                    .unwrap_or(false)
                {
                    bail!("refusing to traverse symlink {}", target.display());
                }
                fs::create_dir_all(&target)
                    .with_context(|| format!("could not create {}", target.display()))?;
                directory_modes.push((target, u32::from(metadata.mode()) & 0o7777));
                stats.directories += 1;
                walk(
                    filesystem,
                    &path_text,
                    destination,
                    depth + 1,
                    stats,
                    directory_modes,
                )?;
            }
            FileType::Symlink => {
                ensure_directory(
                    destination,
                    relative.parent().unwrap_or_else(|| Path::new("")),
                )?;
                remove_non_directory(&target)?;
                let link = filesystem
                    .read_link(&path_text)
                    .with_context(|| format!("could not read symlink {path_text}"))?;
                let link: std::path::PathBuf = link.into();
                std::os::unix::fs::symlink(&link, &target).with_context(|| {
                    format!(
                        "could not create symlink {} -> {}",
                        target.display(),
                        link.display()
                    )
                })?;
                stats.symlinks += 1;
            }
            FileType::Regular => {
                ensure_directory(
                    destination,
                    relative.parent().unwrap_or_else(|| Path::new("")),
                )?;
                remove_non_directory(&target)?;
                let mut input = filesystem
                    .open(&path_text)
                    .with_context(|| format!("could not open {path_text}"))?;
                let mut output = OpenOptions::new()
                    .write(true)
                    .create(true)
                    .truncate(true)
                    .open(&target)
                    .with_context(|| format!("could not create {}", target.display()))?;
                let bytes = io::copy(&mut input, &mut output)
                    .with_context(|| format!("could not extract {path_text}"))?;
                output.flush()?;
                fs::set_permissions(
                    &target,
                    fs::Permissions::from_mode(u32::from(metadata.mode()) & 0o7777),
                )?;
                stats.files += 1;
                stats.bytes += bytes;
            }
            FileType::BlockDevice
            | FileType::CharacterDevice
            | FileType::Fifo
            | FileType::Socket => {
                stats.skipped += 1;
            }
        }
    }
    Ok(())
}
