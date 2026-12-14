//! SquashFS extraction for live-rootfs images.
//!
//! Backhand reads the filesystem; this module writes it out with path checks
//! and POSIX modes. It deliberately skips device nodes and sockets: an
//! unprivileged Android app cannot create them, and a PRoot rootfs does not
//! need them.

use std::fs::{self, File, OpenOptions};
use std::io::{self, BufReader};
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result, bail};
use backhand::{FilesystemReader, InnerNode};
use serde::Serialize;

#[derive(Debug, Clone, Copy, Serialize)]
pub enum EntryKind {
    Directory,
    File,
    Symlink,
    Special,
}

#[derive(Debug, Serialize)]
pub struct SquashEntry {
    pub path: String,
    pub size: u64,
    pub kind: EntryKind,
}

#[derive(Debug, Default)]
pub struct ExtractStats {
    pub files: u64,
    pub directories: u64,
    pub symlinks: u64,
    pub skipped: u64,
    pub whiteouts: u64,
    pub bytes: u64,
}

pub fn list(image: impl AsRef<Path>) -> Result<Vec<SquashEntry>> {
    let image = image.as_ref();
    let file = File::open(image).with_context(|| format!("could not open {}", image.display()))?;
    let filesystem = FilesystemReader::from_reader(BufReader::new(file))
        .with_context(|| format!("could not read SquashFS {}", image.display()))?;
    let mut entries = Vec::new();
    for node in filesystem.files() {
        let relative = relative_path(&node.fullpath)?;
        if relative.as_os_str().is_empty() {
            continue;
        }
        let (size, kind) = match &node.inner {
            InnerNode::Dir(_) => (0, EntryKind::Directory),
            InnerNode::File(file) => (file.file_len() as u64, EntryKind::File),
            InnerNode::Symlink(link) => (link.link.as_os_str().len() as u64, EntryKind::Symlink),
            _ => (0, EntryKind::Special),
        };
        entries.push(SquashEntry {
            path: relative.to_string_lossy().replace('\\', "/"),
            size,
            kind,
        });
    }
    entries.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(entries)
}

/// Extract one file from a SquashFS image, for nested `LiveOS/rootfs.img`
/// layouts.
pub fn extract_member(
    image: impl AsRef<Path>,
    member: &str,
    output: impl AsRef<Path>,
) -> Result<u64> {
    let image = image.as_ref();
    let file = File::open(image).with_context(|| format!("could not open {}", image.display()))?;
    let filesystem = FilesystemReader::from_reader(BufReader::new(file))
        .with_context(|| format!("could not read SquashFS {}", image.display()))?;
    let wanted = member.trim_start_matches('/');
    for node in filesystem.files() {
        let relative = relative_path(&node.fullpath)?;
        if !relative
            .to_string_lossy()
            .trim_start_matches('/')
            .eq_ignore_ascii_case(wanted)
        {
            continue;
        }
        let InnerNode::File(file) = &node.inner else {
            bail!("{member} is not a regular file");
        };
        let mut reader = filesystem.file(file).reader_checked()?;
        let mut output = File::create(output.as_ref())
            .with_context(|| format!("could not create {}", output.as_ref().display()))?;
        return io::copy(&mut reader, &mut output)
            .with_context(|| format!("could not extract {member}"));
    }
    bail!("{member} was not found in {}", image.display())
}

pub fn extract(image: impl AsRef<Path>, destination: impl AsRef<Path>) -> Result<ExtractStats> {
    let image = image.as_ref();
    let destination = destination.as_ref();
    if destination.exists() && !destination.is_dir() {
        bail!("destination {} is not a directory", destination.display());
    }
    fs::create_dir_all(destination)
        .with_context(|| format!("could not create {}", destination.display()))?;

    let file = File::open(image).with_context(|| format!("could not open {}", image.display()))?;
    let filesystem = FilesystemReader::from_reader(BufReader::new(file))
        .with_context(|| format!("could not read SquashFS {}", image.display()))?;

    let mut stats = ExtractStats::default();
    let mut directory_modes = Vec::new();

    for node in filesystem.files() {
        let relative = relative_path(&node.fullpath)?;
        if relative.as_os_str().is_empty() {
            continue;
        }
        match &node.inner {
            InnerNode::Dir(_) => {
                ensure_directory(destination, parent_or_empty(&relative))?;
                let path = destination.join(&relative);
                match fs::symlink_metadata(&path) {
                    Ok(metadata) if metadata.file_type().is_symlink() => {
                        fs::remove_file(&path).ok();
                    }
                    Ok(metadata) if !metadata.is_dir() => {
                        bail!("{} exists and is not a directory", path.display());
                    }
                    Ok(_) => {}
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {
                        fs::create_dir(&path)
                            .with_context(|| format!("could not create {}", path.display()))?;
                    }
                    Err(error) => return Err(error.into()),
                }
                directory_modes.push((path, mode(node.header.permissions)));
                stats.directories += 1;
            }
            InnerNode::File(file) => {
                ensure_directory(destination, parent_or_empty(&relative))?;
                let path = destination.join(&relative);
                remove_non_directory(&path)?;
                let mut output = OpenOptions::new()
                    .write(true)
                    .create(true)
                    .truncate(true)
                    .open(&path)
                    .with_context(|| format!("could not create {}", path.display()))?;
                let mut reader = filesystem
                    .file(file)
                    .reader_checked()
                    .with_context(|| format!("could not read {}", relative.display()))?;
                let bytes = io::copy(&mut reader, &mut output)
                    .with_context(|| format!("could not extract {}", relative.display()))?;
                drop(output);
                fs::set_permissions(
                    &path,
                    fs::Permissions::from_mode(mode(node.header.permissions)),
                )
                .with_context(|| format!("could not set mode on {}", path.display()))?;
                stats.files += 1;
                stats.bytes += bytes;
            }
            InnerNode::Symlink(link) => {
                ensure_directory(destination, parent_or_empty(&relative))?;
                let path = destination.join(&relative);
                remove_non_directory(&path)?;
                std::os::unix::fs::symlink(&link.link, &path).with_context(|| {
                    format!(
                        "could not create symlink {} -> {}",
                        path.display(),
                        link.link.display()
                    )
                })?;
                stats.symlinks += 1;
            }
            InnerNode::CharacterDevice(device) if device.device_number == 0 => {
                // Overlay whiteout: remove the lower-layer entry.
                ensure_directory(destination, parent_or_empty(&relative))?;
                remove_path(&destination.join(&relative))?;
                stats.whiteouts += 1;
            }
            InnerNode::CharacterDevice(_)
            | InnerNode::BlockDevice(_)
            | InnerNode::NamedPipe
            | InnerNode::Socket => {
                stats.skipped += 1;
            }
        }
    }

    // Set directory modes after their children exist; read-only parents would
    // otherwise block extraction.
    directory_modes.sort_by_key(|(path, _)| std::cmp::Reverse(path.components().count()));
    for (path, mode) in directory_modes {
        fs::set_permissions(&path, fs::Permissions::from_mode(mode))
            .with_context(|| format!("could not set mode on {}", path.display()))?;
    }

    Ok(stats)
}

fn relative_path(path: &Path) -> Result<PathBuf> {
    let mut clean = PathBuf::new();
    for component in path.components() {
        match component {
            Component::RootDir | Component::CurDir | Component::Prefix(_) => {}
            Component::ParentDir => {
                bail!("SquashFS entry escapes the destination: {}", path.display())
            }
            Component::Normal(part) => clean.push(part),
        }
    }
    Ok(clean)
}

fn parent_or_empty(path: &Path) -> &Path {
    path.parent().unwrap_or_else(|| Path::new(""))
}

/// Create each missing directory, refusing to traverse an existing symlink.
fn ensure_directory(destination: &Path, relative: &Path) -> Result<()> {
    let mut current = destination.to_path_buf();
    for component in relative.components() {
        let Component::Normal(part) = component else {
            continue;
        };
        current.push(part);
        match fs::symlink_metadata(&current) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                bail!("refusing to traverse symlink {}", current.display());
            }
            Ok(metadata) if metadata.is_dir() => {}
            Ok(_) => bail!("{} is not a directory", current.display()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                fs::create_dir(&current)
                    .with_context(|| format!("could not create {}", current.display()))?;
            }
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

fn remove_path(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_dir() => fs::remove_dir_all(path)?,
        Ok(_) => fs::remove_file(path)?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    Ok(())
}

fn remove_non_directory(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_dir() => bail!("{} is a directory", path.display()),
        Ok(_) => {
            fs::remove_file(path)
                .with_context(|| format!("could not replace {}", path.display()))?;
            Ok(())
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

fn mode(permissions: u16) -> u32 {
    u32::from(permissions) & 0o7777
}
