//! ISO image access built on iso9660-core.
//!
//! The wrapper adds:
//! - merged multi-session view (active sessions can be tiny updates)
//! - Joliet name traversal for images without Rock Ridge
//! - Rock Ridge metadata (mode, uid/gid, symlink)
//! - u64-safe streaming of multi-extent files
//! - a stable path/entry model for the CLI and the Android app.

use std::collections::{BTreeMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result, bail};
use iso9660_core::{DirRecord, IsoReader, rock_ridge};
use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
pub struct Entry {
    pub path: String,
    pub size: u64,
    pub directory: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mode: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub uid: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gid: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub symlink: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionSelection {
    All,
    Active,
    Index(usize),
}

#[derive(Debug, Clone)]
pub struct FoundEntry {
    pub path: String,
    pub record: DirRecord,
    pub entry: Entry,
}

#[derive(Debug, Default)]
pub struct ExtractStats {
    pub files: u64,
    pub directories: u64,
    pub symlinks: u64,
    pub skipped: u64,
    pub bytes: u64,
}

pub struct IsoImage {
    reader: IsoReader<File>,
    joliet: bool,
    rock_ridge: bool,
    sessions: SessionSelection,
}

impl IsoImage {
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        Self::open_with_sessions(path, SessionSelection::All)
    }

    pub fn open_with_sessions(path: impl AsRef<Path>, sessions: SessionSelection) -> Result<Self> {
        let path = path.as_ref();
        let file =
            File::open(path).with_context(|| format!("could not open {}", path.display()))?;
        let reader = IsoReader::open(file)
            .with_context(|| format!("could not read ISO image {}", path.display()))?;
        let joliet = reader.has_joliet();
        let rock_ridge = reader.has_rock_ridge();
        if let SessionSelection::Index(index) = sessions {
            if index >= reader.session_count() {
                bail!(
                    "session {index} does not exist; image has {} session(s)",
                    reader.session_count()
                );
            }
        }
        Ok(Self {
            reader,
            joliet,
            rock_ridge,
            sessions,
        })
    }

    pub fn volume_label(&self) -> &str {
        self.reader.volume_label()
    }

    pub fn system_id(&self) -> &str {
        self.reader.system_id()
    }

    pub fn publisher_id(&self) -> &str {
        self.reader.publisher_id()
    }

    pub fn data_preparer_id(&self) -> &str {
        self.reader.data_preparer_id()
    }

    pub fn application_id(&self) -> &str {
        self.reader.application_id()
    }

    pub fn volume_space_size(&self) -> u32 {
        self.reader.volume_space_size()
    }

    pub fn logical_block_size(&self) -> u16 {
        self.reader.logical_block_size()
    }

    pub fn session_count(&self) -> usize {
        self.reader.session_count()
    }

    pub fn sessions(&self) -> SessionSelection {
        self.sessions
    }

    pub fn has_joliet(&self) -> bool {
        self.joliet
    }

    pub fn has_rock_ridge(&self) -> bool {
        self.rock_ridge
    }

    /// Names come from Rock Ridge when present (matching what Linux tools see),
    /// otherwise from Joliet, otherwise the raw ISO identifiers.
    pub fn entries(&mut self) -> Result<Vec<Entry>> {
        let records = self.collect_records()?;
        Ok(records
            .into_iter()
            .map(|(path, record)| entry_from_record(path, &record))
            .collect())
    }

    fn session_indices(&self) -> Vec<usize> {
        match self.sessions {
            SessionSelection::All => (0..self.reader.session_count()).collect(),
            SessionSelection::Active => self
                .reader
                .session_count()
                .checked_sub(1)
                .map(|index| vec![index])
                .unwrap_or_default(),
            SessionSelection::Index(index) => vec![index],
        }
    }

    fn collect_records(&mut self) -> Result<BTreeMap<String, DirRecord>> {
        let mut records = BTreeMap::new();
        let indices = self.session_indices();
        if self.rock_ridge {
            for &index in &indices {
                let walked = self
                    .reader
                    .walk_session(index)
                    .with_context(|| format!("could not walk ISO session {index}"))?;
                for entry in walked {
                    records.insert(entry.path, entry.record);
                }
            }
            return Ok(records);
        }
        if self.joliet {
            let mut found = false;
            let roots = self.session_roots()?;
            for &index in &indices {
                let Some(root) = roots.get(index).copied().flatten() else {
                    continue;
                };
                found = true;
                let mut out = Vec::new();
                let mut visited = HashSet::new();
                walk_joliet(
                    &mut self.reader,
                    root.0,
                    root.1,
                    "",
                    0,
                    &mut out,
                    &mut visited,
                )
                .with_context(|| format!("could not walk Joliet session {index}"))?;
                for (path, record) in out {
                    records.insert(path, record);
                }
            }
            if found {
                return Ok(records);
            }
        }
        for &index in &indices {
            let walked = self
                .reader
                .walk_session(index)
                .with_context(|| format!("could not walk ISO session {index}"))?;
            for entry in walked {
                records.insert(entry.path, entry.record);
            }
        }
        Ok(records)
    }

    /// Return the Joliet root directory for every session, where present.
    fn session_roots(&mut self) -> Result<Vec<Option<(u32, u32)>>> {
        let mut roots = Vec::new();
        for pvd_lba in self.reader.session_pvd_lbas.clone() {
            let mut root = None;
            for offset in 0..8u64 {
                let sector = self
                    .reader
                    .read_sector_raw(pvd_lba + offset)
                    .with_context(|| {
                        format!("could not read session descriptor at {pvd_lba}+{offset}")
                    })?;
                if &sector[1..6] != b"CD001" {
                    break;
                }
                match sector[0] {
                    2 if sector[88..90] == *b"%/" => {
                        if let Some(extent) = root_record(&sector) {
                            root = Some(extent);
                        }
                    }
                    255 => break,
                    _ => {}
                }
            }
            roots.push(root);
        }
        Ok(roots)
    }

    /// Find a file or directory by path. Returns the canonical (stored) path.
    pub fn find(&mut self, path: &str) -> Result<FoundEntry> {
        let cleaned = clean_path(path)?;
        if cleaned.is_empty() {
            bail!("path is empty");
        }
        let records = self.collect_records()?;
        let (path, record) = if let Some(record) = records.get(&cleaned) {
            (cleaned, record.clone())
        } else if let Some((path, record)) = records
            .iter()
            .find(|(candidate, _)| candidate.eq_ignore_ascii_case(&cleaned))
        {
            (path.clone(), record.clone())
        } else {
            let record = self
                .reader
                .find_entry(&cleaned)
                .with_context(|| format!("could not find {cleaned} in the image"))?;
            (cleaned, record)
        };
        let entry = entry_from_record(path.clone(), &record);
        Ok(FoundEntry {
            path,
            record,
            entry,
        })
    }

    /// Stream a file's extents into `out`, never loading the whole file.
    pub fn copy_record(&mut self, record: &DirRecord, out: &mut dyn Write) -> Result<u64> {
        if record.is_dir() {
            bail!("entry is a directory");
        }
        let mut written = 0u64;
        let extents =
            std::iter::once((record.lba, record.size)).chain(record.extra_extents.iter().copied());
        for (lba, size) in extents {
            let mut remaining = u64::from(size);
            let mut sector = u64::from(lba);
            while remaining > 0 {
                let data = self
                    .reader
                    .read_sector_raw(sector)
                    .with_context(|| format!("could not read ISO sector {sector}"))?;
                let count = remaining.min(data.len() as u64) as usize;
                out.write_all(&data[..count])?;
                written += count as u64;
                remaining -= count as u64;
                sector += 1;
            }
        }
        Ok(written)
    }

    pub fn read_small(&mut self, path: &str, limit: u64) -> Result<Vec<u8>> {
        let found = self.find(path)?;
        if found.record.is_dir() {
            bail!("{path} is a directory");
        }
        let size = record_size(&found.record);
        if size > limit {
            bail!("{path} is {size} bytes, over the {limit} byte limit");
        }
        let mut data = Vec::with_capacity(size as usize);
        self.copy_record(&found.record, &mut data)?;
        Ok(data)
    }

    /// Extract one file, or a directory subtree when `recursive` is true.
    pub fn extract(
        &mut self,
        path: &str,
        destination: &Path,
        recursive: bool,
    ) -> Result<ExtractStats> {
        let found = self.find(path)?;
        if !found.record.is_dir() {
            let name = destination
                .file_name()
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| std::ffi::OsStr::new("isolith-output"));
            let target = if destination.is_dir() {
                destination.join(name)
            } else {
                destination.to_path_buf()
            };
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)?;
            }
            let mut output = OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .open(&target)
                .with_context(|| format!("could not create {}", target.display()))?;
            let bytes = self.copy_record(&found.record, &mut output)?;
            if let Some(mode) = found.entry.mode {
                fs::set_permissions(&target, fs::Permissions::from_mode(mode & 0o7777))?;
            }
            return Ok(ExtractStats {
                files: 1,
                bytes,
                ..ExtractStats::default()
            });
        }
        if !recursive {
            bail!(
                "{} is a directory; pass --recursive to extract the tree",
                found.path
            );
        }

        let records = self.collect_records()?;
        let prefix = if found.path.is_empty() {
            String::new()
        } else {
            format!("{}/", found.path.trim_end_matches('/'))
        };
        fs::create_dir_all(destination)?;
        let mut selected = records
            .iter()
            .filter(|(path, _)| {
                if prefix.is_empty() {
                    true
                } else {
                    *path == &found.path || path.starts_with(&prefix)
                }
            })
            .map(|(path, record)| (path.clone(), record.clone()))
            .collect::<Vec<_>>();
        selected.sort_by(|a, b| a.0.cmp(&b.0));

        let mut stats = ExtractStats::default();
        let mut directory_modes = Vec::new();
        for (record_path, record) in selected {
            let relative = if prefix.is_empty() {
                record_path.as_str()
            } else {
                record_path
                    .strip_prefix(&prefix)
                    .or_else(|| (record_path == found.path).then_some(""))
                    .unwrap_or(record_path.as_str())
            };
            if relative.is_empty() {
                continue;
            }
            let relative = sanitize_relative(relative)?;
            let target = destination.join(&relative);
            if record.is_dir() {
                ensure_directory(
                    destination,
                    relative.parent().unwrap_or_else(|| Path::new("")),
                )?;
                match fs::symlink_metadata(&target) {
                    Ok(metadata) if metadata.file_type().is_symlink() => {
                        bail!("refusing to traverse symlink {}", target.display());
                    }
                    Ok(metadata) if !metadata.is_dir() => {
                        bail!("{} exists and is not a directory", target.display());
                    }
                    Ok(_) => {}
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {
                        fs::create_dir(&target)?;
                    }
                    Err(error) => return Err(error.into()),
                }
                if let Some(mode) = entry_from_record(record_path.clone(), &record).mode {
                    directory_modes.push((target, mode & 0o7777));
                }
                stats.directories += 1;
            } else {
                ensure_directory(
                    destination,
                    relative.parent().unwrap_or_else(|| Path::new("")),
                )?;
                remove_non_directory(&target)?;
                if let Some(link) = rock_ridge::symlink_target(&record.system_use) {
                    std::os::unix::fs::symlink(&link, &target)?;
                    stats.symlinks += 1;
                } else {
                    let mut output = OpenOptions::new()
                        .write(true)
                        .create(true)
                        .truncate(true)
                        .open(&target)?;
                    let bytes = self.copy_record(&record, &mut output)?;
                    if let Some(mode) = rock_ridge::posix_attrs(&record.system_use).map(|a| a.mode)
                    {
                        fs::set_permissions(&target, fs::Permissions::from_mode(mode & 0o7777))?;
                    }
                    stats.files += 1;
                    stats.bytes += bytes;
                }
            }
        }
        directory_modes.sort_by_key(|(path, _)| std::cmp::Reverse(path.components().count()));
        for (path, mode) in directory_modes {
            fs::set_permissions(path, fs::Permissions::from_mode(mode))?;
        }
        Ok(stats)
    }
}

fn entry_from_record(path: String, record: &DirRecord) -> Entry {
    let attrs = rock_ridge::posix_attrs(&record.system_use);
    Entry {
        path,
        size: record_size(record),
        directory: record.is_dir(),
        mode: attrs.as_ref().map(|attrs| attrs.mode),
        uid: attrs.as_ref().map(|attrs| attrs.uid),
        gid: attrs.as_ref().map(|attrs| attrs.gid),
        symlink: rock_ridge::symlink_target(&record.system_use),
    }
}

fn walk_joliet<R: Read + Seek>(
    reader: &mut IsoReader<R>,
    lba: u32,
    size: u32,
    prefix: &str,
    depth: usize,
    out: &mut Vec<(String, DirRecord)>,
    visited: &mut HashSet<u32>,
) -> Result<()> {
    if depth > 64 {
        bail!("directory nesting exceeds 64 levels");
    }
    if !visited.insert(lba) {
        return Ok(());
    }
    for record in reader.read_dir(lba, size)? {
        let raw = clean_name(&record.joliet_name());
        let name = if raw.is_empty() {
            clean_name(&record.iso_name())
        } else {
            raw
        };
        if name.is_empty() || name == "." || name == ".." {
            continue;
        }
        let path = if prefix.is_empty() {
            name
        } else {
            format!("{prefix}/{name}")
        };
        if record.is_dir() {
            out.push((path.clone(), record.clone()));
            walk_joliet(
                reader,
                record.lba,
                record.size,
                &path,
                depth + 1,
                out,
                visited,
            )?;
        } else {
            out.push((path, record));
        }
    }
    Ok(())
}

fn record_size(record: &DirRecord) -> u64 {
    u64::from(record.size)
        + record
            .extra_extents
            .iter()
            .map(|(_, size)| u64::from(*size))
            .sum::<u64>()
}

fn root_record(sector: &[u8]) -> Option<(u32, u32)> {
    if sector.len() < 190 || sector[156] < 34 {
        return None;
    }
    let lba = u32::from_le_bytes(sector[158..162].try_into().ok()?);
    let size = u32::from_le_bytes(sector[166..170].try_into().ok()?);
    (lba != 0).then_some((lba, size))
}

fn clean_name(name: &str) -> String {
    let name = name.trim_end_matches('\0');
    match name.rsplit_once(';') {
        Some((base, version)) if version.chars().all(|c| c.is_ascii_digit()) => base.to_string(),
        _ => name.to_string(),
    }
}

fn sanitize_relative(path: &str) -> Result<PathBuf> {
    let mut clean = PathBuf::new();
    for component in Path::new(path).components() {
        match component {
            Component::Normal(part) => clean.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                bail!("unsafe path component in {path}");
            }
        }
    }
    if clean.as_os_str().is_empty() {
        bail!("empty output path");
    }
    Ok(clean)
}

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
                fs::create_dir(&current)?;
            }
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

fn remove_non_directory(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_dir() => bail!("{} is a directory", path.display()),
        Ok(_) => {
            fs::remove_file(path)?;
            Ok(())
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

/// Normalize a user path to `/` separators and reject traversal.
pub fn clean_path(path: &str) -> Result<String> {
    let path = path.replace('\\', "/");
    let mut parts = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => bail!("path traversal is not allowed"),
            other => parts.push(other),
        }
    }
    Ok(parts.join("/"))
}
