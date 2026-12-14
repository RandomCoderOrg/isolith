//! Image inspection: volume metadata, architecture, and live-rootfs candidates.

use anyhow::Result;
use serde::Serialize;
use serde_json::Value;

use crate::image::IsoImage;

#[derive(Debug, Serialize)]
pub struct VolumeInfo {
    pub label: String,
    pub system_id: String,
    pub publisher: String,
    pub data_preparer: String,
    pub application: String,
    pub logical_block_size: u16,
    pub volume_space_size: u32,
    pub sessions: usize,
    pub joliet: bool,
    pub rock_ridge: bool,
}

#[derive(Debug, Serialize)]
pub struct RootfsCandidate {
    pub path: String,
    pub size: u64,
    pub kind: String,
}

#[derive(Debug, Serialize)]
pub struct InspectReport {
    pub schema_version: u32,
    pub volume: VolumeInfo,
    pub entries: usize,
    pub files: usize,
    pub directories: usize,
    pub total_bytes: u64,
    pub architecture: String,
    pub image_info: Option<String>,
    pub install_sources: Option<Value>,
    pub rootfs_candidates: Vec<RootfsCandidate>,
    pub efi_boot: Vec<String>,
    pub warnings: Vec<String>,
}

pub fn inspect(image: &mut IsoImage) -> Result<InspectReport> {
    let volume = VolumeInfo {
        label: image.volume_label().to_string(),
        system_id: image.system_id().to_string(),
        publisher: image.publisher_id().to_string(),
        data_preparer: image.data_preparer_id().to_string(),
        application: image.application_id().to_string(),
        logical_block_size: image.logical_block_size(),
        volume_space_size: image.volume_space_size(),
        sessions: image.session_count(),
        joliet: image.has_joliet(),
        rock_ridge: image.has_rock_ridge(),
    };
    let entries = image.entries()?;
    let files = entries.iter().filter(|entry| !entry.directory).count();
    let directories = entries.len() - files;
    let total_bytes = entries.iter().map(|entry| entry.size).sum();

    let image_info = read_text(image, ".disk/info", 16 * 1024)
        .or_else(|| read_text(image, "disk/info", 16 * 1024))
        .or_else(|| read_text(image, "README.diskdefines", 16 * 1024));
    let install_sources = read_install_sources(image);
    let architecture = detect_architecture(image, &entries, image_info.as_deref())?;

    let mut rootfs_candidates = entries
        .iter()
        .filter(|entry| !entry.directory)
        .filter_map(|entry| {
            candidate_kind(&entry.path).map(|kind| RootfsCandidate {
                path: entry.path.clone(),
                size: entry.size,
                kind: kind.to_string(),
            })
        })
        .collect::<Vec<_>>();
    rootfs_candidates.sort_by(|a, b| b.size.cmp(&a.size).then(a.path.cmp(&b.path)));

    let mut efi_boot = entries
        .iter()
        .filter(|entry| {
            let lower = entry.path.to_ascii_lowercase();
            !entry.directory
                && (lower.starts_with("efi/boot/") || lower.starts_with("boot/"))
                && (lower.ends_with(".efi")
                    || lower.ends_with("vmlinuz")
                    || lower.ends_with("initrd"))
        })
        .map(|entry| entry.path.clone())
        .collect::<Vec<_>>();
    efi_boot.sort();

    let mut warnings = Vec::new();
    if !volume.rock_ridge && !volume.joliet {
        warnings.push("no Rock Ridge or Joliet extensions; names are raw ISO9660".into());
    }
    if rootfs_candidates.is_empty() {
        warnings
            .push("no live rootfs candidate found (installer-only or unsupported layout)".into());
    }
    if architecture == "unknown" {
        warnings.push("could not determine the image architecture".into());
    }

    Ok(InspectReport {
        schema_version: 1,
        volume,
        entries: entries.len(),
        files,
        directories,
        total_bytes,
        architecture,
        image_info,
        install_sources,
        rootfs_candidates,
        efi_boot,
        warnings,
    })
}

fn read_text(image: &mut IsoImage, path: &str, limit: u64) -> Option<String> {
    let bytes = image.read_small(path, limit).ok()?;
    let text = String::from_utf8_lossy(&bytes).trim().to_string();
    (!text.is_empty()).then_some(text)
}

fn read_install_sources(image: &mut IsoImage) -> Option<Value> {
    let bytes = image
        .read_small("casper/install-sources.yaml", 512 * 1024)
        .ok()?;
    let yaml = serde_yaml::from_slice::<serde_yaml::Value>(&bytes).ok()?;
    serde_json::to_value(yaml).ok()
}

fn candidate_kind(path: &str) -> Option<&'static str> {
    let lower = path.to_ascii_lowercase();
    if lower.ends_with(".squashfs") || lower.ends_with(".sfs") {
        return Some("squashfs");
    }
    if lower.ends_with(".erofs") {
        return Some("erofs");
    }
    if lower.ends_with("liveos/squashfs.img") {
        return Some("nested-squashfs");
    }
    if lower.ends_with("liveos/rootfs.img") || lower.ends_with("rootfs.img") {
        return Some("disk-image");
    }
    if lower.ends_with(".img") && lower.contains("rootfs") {
        return Some("disk-image");
    }
    None
}

fn detect_architecture(
    image: &mut IsoImage,
    entries: &[crate::image::Entry],
    image_info: Option<&str>,
) -> Result<String> {
    let paths = entries
        .iter()
        .map(|entry| entry.path.to_ascii_lowercase())
        .collect::<Vec<_>>();

    for (needle, arch) in [
        ("efi/boot/bootaa64.efi", "arm64"),
        ("efi/boot/bootx64.efi", "x86_64"),
        ("efi/boot/bootia32.efi", "x86"),
        ("efi/boot/bootarm.efi", "arm"),
    ] {
        if paths.iter().any(|path| path == needle) {
            return Ok(arch.to_string());
        }
    }
    if let Some(info) = image_info {
        let lower = info.to_ascii_lowercase();
        if lower.contains("arm64") || lower.contains("aarch64") {
            return Ok("arm64".into());
        }
        if lower.contains("amd64") || lower.contains("x86_64") {
            return Ok("x86_64".into());
        }
        if lower.contains("i386") || lower.contains("i686") {
            return Ok("x86".into());
        }
    }
    for path in &paths {
        if path.contains("/binary-arm64/") {
            return Ok("arm64".into());
        }
        if path.contains("/binary-amd64/") {
            return Ok("x86_64".into());
        }
        if path.contains("/binary-i386/") {
            return Ok("x86".into());
        }
    }
    for path in [
        "casper/vmlinuz",
        "live/vmlinuz",
        "boot/vmlinuz",
        "isolinux/vmlinuz",
    ] {
        if paths.iter().any(|candidate| candidate == path) {
            if let Ok(bytes) = image.read_small(path, 256 * 1024) {
                if let Some(arch) = arch_from_binary(&bytes) {
                    return Ok(arch.into());
                }
            }
        }
    }
    Ok("unknown".into())
}

fn arch_from_binary(bytes: &[u8]) -> Option<&'static str> {
    if bytes.len() >= 20 && &bytes[..4] == b"\x7fELF" {
        let machine = u16::from_le_bytes([bytes[18], bytes[19]]);
        return match machine {
            183 => Some("arm64"),
            62 => Some("x86_64"),
            40 => Some("arm"),
            3 => Some("x86"),
            _ => None,
        };
    }
    if bytes.len() >= 64 && &bytes[..2] == b"MZ" {
        let offset =
            u32::from_le_bytes([bytes[0x3c], bytes[0x3d], bytes[0x3e], bytes[0x3f]]) as usize;
        if offset + 6 <= bytes.len() && &bytes[offset..offset + 4] == b"PE\0\0" {
            let machine = u16::from_le_bytes([bytes[offset + 4], bytes[offset + 5]]);
            return match machine {
                0xaa64 => Some("arm64"),
                0x8664 => Some("x86_64"),
                0x14c => Some("x86"),
                0x1c0 | 0x1c4 => Some("arm"),
                _ => None,
            };
        }
    }
    None
}
