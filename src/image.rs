//! ISO image access built on iso9660-core.
//!
//! The wrapper adds:
//! - Joliet name traversal for images without Rock Ridge
//! - u64-safe streaming of multi-extent files
//! - a stable path/entry model for the CLI and the Android app.

use std::collections::{BTreeMap, HashSet};
use std::fs::File;
use std::io::{Read, Seek, Write};
use std::path::Path;

use anyhow::{Context, Result, bail};
use iso9660_core::{DirRecord, IsoReader};
use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
pub struct Entry {
    pub path: String,
    pub size: u64,
    pub directory: bool,
}

#[derive(Debug, Clone)]
pub struct FoundEntry {
    pub path: String,
    pub record: DirRecord,
}

pub struct IsoImage {
    reader: IsoReader<File>,
    joliet: bool,
    rock_ridge: bool,
}

impl IsoImage {
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let file = File::open(path)
            .with_context(|| format!("could not open {}", path.display()))?;
        let reader = IsoReader::open(file)
            .with_context(|| format!("could not read ISO image {}", path.display()))?;
        let joliet = reader.has_joliet();
        let rock_ridge = reader.has_rock_ridge();
        Ok(Self {
            reader,
            joliet,
            rock_ridge,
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

    pub fn has_joliet(&self) -> bool {
        self.joliet
    }

    pub fn has_rock_ridge(&self) -> bool {
        self.rock_ridge
    }

    /// Names come from Rock Ridge when present (matching what Linux tools see),
    /// otherwise from Joliet, otherwise the raw ISO identifiers.
    ///
    /// Official images are often multi-session: the active session can be a
    /// small package update while the install tree lives in an older session.
    /// Merge every session, with later sessions overriding older paths.
    pub fn entries(&mut self) -> Result<Vec<Entry>> {
        let records = self.collect_records()?;
        Ok(records
            .into_iter()
            .map(|(path, record)| Entry {
                path,
                size: record_size(&record),
                directory: record.is_dir(),
            })
            .collect())
    }

    fn collect_records(&mut self) -> Result<BTreeMap<String, DirRecord>> {
        let mut records = BTreeMap::new();
        if self.rock_ridge {
            for index in 0..self.reader.session_count() {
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
            for (index, root) in self.session_roots()?.into_iter().enumerate() {
                let Some(root) = root else {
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
        for index in 0..self.reader.session_count() {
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
                    .with_context(|| format!("could not read session descriptor at {pvd_lba}+{offset}"))?;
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
        if let Some(record) = records.get(&cleaned) {
            return Ok(FoundEntry {
                path: cleaned,
                record: record.clone(),
            });
        }
        if let Some((path, record)) = records
            .iter()
            .find(|(candidate, _)| candidate.eq_ignore_ascii_case(&cleaned))
        {
            return Ok(FoundEntry {
                path: path.clone(),
                record: record.clone(),
            });
        }
        // Fallback for images whose extension tree is incomplete.
        let record = self
            .reader
            .find_entry(&cleaned)
            .with_context(|| format!("could not find {cleaned} in the image"))?;
        Ok(FoundEntry {
            path: cleaned,
            record,
        })
    }

    /// Stream a file's extents into `out`, never loading the whole file.
    pub fn copy_record(&mut self, record: &DirRecord, out: &mut dyn Write) -> Result<u64> {
        if record.is_dir() {
            bail!("entry is a directory");
        }
        let mut written = 0u64;
        let extents = std::iter::once((record.lba, record.size))
            .chain(record.extra_extents.iter().copied());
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
            walk_joliet(reader, record.lba, record.size, &path, depth + 1, out, visited)?;
        } else {
            out.push((path, record));
        }
    }
    Ok(())
}

fn root_record(sector: &[u8]) -> Option<(u32, u32)> {
    if sector.len() < 190 || sector[156] < 34 {
        return None;
    }
    let lba = u32::from_le_bytes(sector[158..162].try_into().ok()?);
    let size = u32::from_le_bytes(sector[166..170].try_into().ok()?);
    (lba != 0).then_some((lba, size))
}

fn record_size(record: &DirRecord) -> u64 {
    u64::from(record.size)
        + record
            .extra_extents
            .iter()
            .map(|(_, size)| u64::from(*size))
            .sum::<u64>()
}

fn clean_name(name: &str) -> String {
    let name = name.trim_end_matches('\0');
    match name.rsplit_once(';') {
        Some((base, version)) if version.chars().all(|c| c.is_ascii_digit()) => base.to_string(),
        _ => name.to_string(),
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
