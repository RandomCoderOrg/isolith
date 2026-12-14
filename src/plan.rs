//! Turn an inspected image into an ordered rootfs extraction plan.

use anyhow::{Context, Result};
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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    pub install_sources: Option<Value>,
    pub notes: Vec<String>,
}

pub fn plan(image: &mut IsoImage) -> Result<Plan> {
    plan_with_source(image, None)
}

pub fn plan_with_source(image: &mut IsoImage, source: Option<&str>) -> Result<Plan> {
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
    let mut selected_source = None;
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
            let (selected, source_id) = casper_members(sources, &sizes, &mut notes, source)?;
            members = selected;
            selected_source = Some(source_id);
        } else {
            notes.push("install-sources.yaml could not be parsed".into());
        }
    }
    if source.is_some() && selected_source.is_none() {
        anyhow::bail!("this image has no install sources to select");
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
        source: selected_source,
        install_sources: report.install_sources,
        notes,
    })
}

fn casper_members(
    sources: &Value,
    sizes: &std::collections::HashMap<String, u64>,
    notes: &mut Vec<String>,
    requested: Option<&str>,
) -> Result<(Vec<PlanMember>, String)> {
    let Some(sources) = sources.get("sources").and_then(Value::as_array) else {
        anyhow::bail!("install-sources.yaml has no sources list");
    };
    let selected = if let Some(requested) = requested {
        sources
            .iter()
            .find(|source| source.get("id").and_then(Value::as_str) == Some(requested))
            .with_context(|| {
                format!(
                    "install source {requested:?} was not found; available: {}",
                    source_ids(sources)
                )
            })?
    } else {
        sources
            .iter()
            .find(|source| source.get("default").and_then(Value::as_bool) == Some(true))
            .or_else(|| sources.first())
            .context("install-sources.yaml has no selectable source")?
    };
    let source_id = selected
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or("default")
        .to_string();
    let Some(path) = selected.get("path").and_then(Value::as_str) else {
        anyhow::bail!("selected install source has no path");
    };
    let path = format!("casper/{path}");
    let Some(file) = path.strip_prefix("casper/") else {
        anyhow::bail!("install source path {path:?} is not under casper/");
    };
    let stem = file.strip_suffix(".squashfs").unwrap_or(file);
    // Layer names build on the first component: minimal.squashfs is the base
    // for minimal.standard.squashfs and minimal.standard.live.squashfs.
    let base_stem = stem.split('.').next().unwrap_or(stem);
    let base_path = format!("casper/{base_stem}.squashfs");

    let mut members = Vec::new();
    let mut seen = std::collections::HashSet::new();
    push_layer(&mut members, &mut seen, sizes, &base_path, "base");
    if let Some(size) = sizes.get(&path.to_ascii_lowercase()).copied() {
        let role = if members.is_empty() {
            "base"
        } else {
            "overlay"
        };
        push_layer_with_size(&mut members, &mut seen, &path, role, size);
    } else {
        anyhow::bail!("selected source {path} is missing from the image");
    }

    // The live layer adds the live-session tooling on top of the standard
    // desktop packages. It is optional for older images.
    let live = format!("casper/{stem}.live.squashfs");
    push_layer(&mut members, &mut seen, sizes, &live, "live");

    // Language layers exist for both the base and the flavor stem. Apply the
    // base language layer first, then the flavor's, so the most specific
    // whiteouts win.
    for locale in ["en", "no-languages"] {
        let mut added = false;
        let base_locale = format!("casper/{base_stem}.{locale}.squashfs");
        added |= push_layer(&mut members, &mut seen, sizes, &base_locale, "locale");
        let flavor_locale = format!("casper/{stem}.{locale}.squashfs");
        added |= push_layer(&mut members, &mut seen, sizes, &flavor_locale, "locale");
        if added {
            break;
        }
    }

    let name = selected
        .get("name")
        .and_then(|name| name.get("en"))
        .and_then(Value::as_str)
        .or(Some(source_id.as_str()))
        .unwrap_or("selected");
    notes.push(format!("selected install source: {name}"));
    Ok((members, source_id))
}

fn push_layer(
    members: &mut Vec<PlanMember>,
    seen: &mut std::collections::HashSet<String>,
    sizes: &std::collections::HashMap<String, u64>,
    path: &str,
    role: &str,
) -> bool {
    let Some(size) = sizes.get(&path.to_ascii_lowercase()).copied() else {
        return false;
    };
    push_layer_with_size(members, seen, path, role, size)
}

fn push_layer_with_size(
    members: &mut Vec<PlanMember>,
    seen: &mut std::collections::HashSet<String>,
    path: &str,
    role: &str,
    size: u64,
) -> bool {
    if !seen.insert(path.to_ascii_lowercase()) {
        return false;
    }
    members.push(PlanMember {
        path: path.to_string(),
        size,
        role: role.to_string(),
    });
    true
}

fn source_ids(sources: &[Value]) -> String {
    sources
        .iter()
        .filter_map(|source| source.get("id").and_then(Value::as_str))
        .collect::<Vec<_>>()
        .join(", ")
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
