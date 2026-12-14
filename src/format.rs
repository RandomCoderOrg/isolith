//! Detection of the disk-image formats hidden inside live ISO members.

use std::fs::File;
use std::io::Read;
use std::path::Path;

use anyhow::{Context, Result};

/// EROFS keeps its superblock after a 1024-byte boot area.
const EROFS_SUPER_OFFSET: usize = 1024;
const EROFS_MAGIC: [u8; 4] = [0xe2, 0xe1, 0xf5, 0xe0];
/// ext2/3/4 superblock magic (`0xEF53` little endian) at 1024 + 0x38.
const EXT4_MAGIC_OFFSET: usize = 1024 + 0x38;
const EXT4_MAGIC: [u8; 2] = [0x53, 0xef];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageFormat {
    Squashfs,
    Erofs,
    Ext4,
    Unknown,
}

pub fn detect(image: &Path) -> Result<ImageFormat> {
    let mut file =
        File::open(image).with_context(|| format!("could not open {}", image.display()))?;
    let mut header = [0u8; EXT4_MAGIC_OFFSET + 2];
    let read = file
        .read(&mut header)
        .with_context(|| format!("could not read {}", image.display()))?;
    if read >= 4 && header[..4] == *b"hsqs" {
        return Ok(ImageFormat::Squashfs);
    }
    if read >= EROFS_SUPER_OFFSET + 4
        && header[EROFS_SUPER_OFFSET..EROFS_SUPER_OFFSET + 4] == EROFS_MAGIC
    {
        return Ok(ImageFormat::Erofs);
    }
    if read >= EXT4_MAGIC_OFFSET + 2
        && header[EXT4_MAGIC_OFFSET..EXT4_MAGIC_OFFSET + 2] == EXT4_MAGIC
    {
        return Ok(ImageFormat::Ext4);
    }
    Ok(ImageFormat::Unknown)
}
