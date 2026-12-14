//! Turn an inspected image into an ordered rootfs extraction plan.

use anyhow::Result;
use serde::Serialize;
use serde_json::Value;

use crate::image::IsoImage;
use crate::inspect::inspect;

#[derive(Debug, Serialize)]
pub struct PlanMember {
    pub path: String,
    pub size: u64,
    pub role: String,
}

#[derive(Debug, Serialize)]
pub struct Plan {
    pub schema_version: u32,
    pub layout: String,
    pub architecture: String,
    pub distro: Option<String>,
    pub release: Option<String>,
    pub members: Vec<PlanMember>,
    pub install_sources: Option<Value>,
    pub notes: Vec<String>,
}

pub fn plan(image: &mut IsoImage) -> Result<Plan> {
    let report = inspect(image)?;
    let sizes = report
        .rootfs_candidates
        .iter()
        .map(|candidate| (candidate.path.to_ascii_lowercase(), candidate.size))
        .collect::<std::collections::HashMap<_, _>>();
    let paths = sizes.keys().cloned().collect::<Vec<_>>();
    let find = |suffix: &str| {
        paths
            .iter()
            .find(|path| path.ends_with(suffix))
            .map(|path| path.as_str())
    };

    let (distro, release) = describe(report.image_info.as_deref());
    let (layout, mut members, mut notes) = if report.install_sources.is_some() {
        ("casper-layered".to_string(), Vec::new(), Vec::new())
    } else if find("casper/filesystem.squashfs").is_some() {
        (
            "casper".to_string(),
            vec![member("casper/filesystem.squashfs", "base", &sizes)],
            vec![],
        )
    } else if find("live/filesystem.squashfs").is_some() {
        (
            "debian-live".to_string(),
            vec![member("live/filesystem.squashfs", "base", &sizes)],
            vec![],
        )
    } else if let Some(path) = find("liveos/squashfs.img") {
        (
            "fedora-live".to_string(),
            vec![member(path, "nested", &sizes)],
            vec![
                "Fedora live images use a squashfs containing an ext4 rootfs; install handles the nested image.".into(),
            ],
        )
    } else if let Some(path) = find("liveos/rootfs.img") {
        if distro.as_deref() == Some("openSUSE") {
            (
                "opensuse-live".to_string(),
                vec![member(path, "disk-image", &sizes)],
                vec![
                    "openSUSE live images use an ext4 disk image inside the ISO; install handles it."
                        .into(),
                ],
            )
        } else {
            (
                "live-disk".to_string(),
                vec![member(path, "disk-image", &sizes)],
                vec![
                    "Live image with an ext4 disk rootfs inside the ISO; install handles it."
                        .into(),
                ],
            )
        }
    } else if let Some(path) = find("airootfs.sfs") {
        (
            "archiso".to_string(),
            vec![member(path, "base", &sizes)],
            vec![
                "Arch ISO images are x86_64 only in practice; the plan still needs an ABI check."
                    .into(),
            ],
        )
    } else {
        (
            "unknown".to_string(),
            Vec::new(),
            vec!["no supported live-rootfs layout detected".into()],
        )
    };

    if layout == "casper-layered" {
        if let Some(sources) = report.install_sources.as_ref() {
            members = casper_members(sources, &sizes, &mut notes);
        } else {
            notes.push("install-sources.yaml could not be parsed".into());
        }
    }

    if report.architecture == "x86_64" || report.architecture == "x86" {
        notes.push(format!(
            "image architecture is {}; PRoot can only run it on a matching Android ABI",
            report.architecture
        ));
    }
    if report.architecture == "unknown" {
        notes.push("architecture detection was inconclusive".into());
    }

    Ok(Plan {
        schema_version: 1,
        layout,
        architecture: report.architecture,
        distro,
        release,
        members,
        install_sources: report.install_sources,
        notes,
    })
}

fn casper_members(
    sources: &Value,
    sizes: &std::collections::HashMap<String, u64>,
    notes: &mut Vec<String>,
) -> Vec<PlanMember> {
    let Some(sources) = sources.get("sources").and_then(Value::as_array) else {
        notes.push("install-sources.yaml has no sources list".into());
        return Vec::new();
    };
    let selected = sources
        .iter()
        .find(|source| source.get("default").and_then(Value::as_bool) == Some(true))
        .or_else(|| sources.first());
    let Some(selected) = selected else {
        notes.push("install-sources.yaml has no selectable source".into());
        return Vec::new();
    };
    let Some(path) = selected.get("path").and_then(Value::as_str) else {
        notes.push("selected install source has no path".into());
        return Vec::new();
    };
    let path = format!("casper/{path}");
    let mut members = Vec::new();

    // Ubuntu 26.04+ layered images build on minimal.squashfs.
    if let Some(size) = sizes.get("casper/minimal.squashfs").copied() {
        if path != "casper/minimal.squashfs" {
            members.push(PlanMember {
                path: "casper/minimal.squashfs".into(),
                size,
                role: "base".into(),
            });
        }
    }

    if let Some(size) = sizes.get(&path.to_ascii_lowercase()).copied() {
        members.push(PlanMember {
            path: path.clone(),
            size,
            role: if members.is_empty() {
                "base"
            } else {
                "overlay"
            }
            .into(),
        });
    } else {
        notes.push(format!("selected source {path} is missing from the image"));
    }

    // Locale layer, matching casper's layered naming (for example
    // minimal.en.squashfs or minimal.standard.en.squashfs).
    if let Some(stem) = path.strip_suffix(".squashfs") {
        for locale in ["en", "no-languages"] {
            let candidate = format!("{stem}.{locale}.squashfs");
            if let Some(size) = sizes.get(&candidate.to_ascii_lowercase()).copied() {
                members.push(PlanMember {
                    path: candidate,
                    size,
                    role: "locale".into(),
                });
                break;
            }
        }
    }

    let name = selected
        .get("name")
        .and_then(|name| name.get("en"))
        .and_then(Value::as_str)
        .or_else(|| selected.get("id").and_then(Value::as_str))
        .unwrap_or("selected");
    notes.push(format!("selected install source: {name}"));
    members
}

fn member(path: &str, role: &str, sizes: &std::collections::HashMap<String, u64>) -> PlanMember {
    PlanMember {
        path: path.to_string(),
        size: sizes.get(&path.to_ascii_lowercase()).copied().unwrap_or(0),
        role: role.to_string(),
    }
}

fn describe(info: Option<&str>) -> (Option<String>, Option<String>) {
    let Some(info) = info else {
        return (None, None);
    };
    let info = info.trim();
    let distro = [
        "Ubuntu",
        "Debian",
        "Fedora",
        "openSUSE",
        "Arch Linux",
        "Linux Mint",
        "Kali",
        "Pop!_OS",
        "Alpine",
    ]
    .into_iter()
    .find(|name| {
        info.to_ascii_lowercase()
            .starts_with(&name.to_ascii_lowercase())
    })
    .map(str::to_string);
    let release = distro.as_ref().and_then(|distro| {
        let rest = info.strip_prefix(distro)?.trim();
        let rest = rest.strip_prefix('-').unwrap_or(rest).trim();
        let rest = rest.split(" - ").next()?.trim();
        let rest = rest.split(" (").next()?.trim();
        (!rest.is_empty()).then(|| rest.to_string())
    });
    (distro, release)
}
