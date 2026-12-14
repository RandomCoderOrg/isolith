use std::io::{self, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use isolith::{
    ExtractStats, ImageFormat, IsoImage, SessionSelection, clean_path, detect, erofs, ext4,
    inspect, plan_with_source, squashfs,
};

#[derive(Parser)]
#[command(
    name = "isolith",
    version,
    about = "Userspace ISO image toolkit for uDroid and Termux"
)]
struct Cli {
    /// Session view: all (default), active, or a zero-based session index.
    #[arg(long, global = true, default_value = "all")]
    session: String,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Show volume metadata, architecture, and live-rootfs candidates.
    Inspect {
        image: PathBuf,
        #[arg(long)]
        json: bool,
    },
    /// List entries in the image.
    Ls {
        image: PathBuf,
        #[arg(long)]
        json: bool,
        #[arg(long)]
        path: Option<String>,
        #[arg(long)]
        recursive: bool,
    },
    /// Print an ordered rootfs extraction plan.
    Plan {
        image: PathBuf,
        #[arg(long)]
        json: bool,
        /// Install source id from casper/install-sources.yaml (for example
        /// ubuntu-desktop or ubuntu-desktop-minimal).
        #[arg(long)]
        source: Option<String>,
    },
    /// Extract one file or a directory subtree from the ISO.
    Extract {
        image: PathBuf,
        #[arg(long)]
        path: String,
        /// Destination path, or '-' for stdout. Defaults to the member basename.
        #[arg(long)]
        out: Option<String>,
        #[arg(long)]
        recursive: bool,
    },
    /// Inspect or extract a standalone SquashFS image.
    Squashfs {
        #[command(subcommand)]
        command: SquashfsCommand,
    },
    /// Inspect or extract a standalone ext4 disk image.
    Ext4 {
        #[command(subcommand)]
        command: Ext4Command,
    },
    /// Inspect or extract a standalone EROFS image.
    Erofs {
        #[command(subcommand)]
        command: ErofsCommand,
    },
    /// Materialize the detected live rootfs from an ISO.
    Install {
        image: PathBuf,
        #[arg(long)]
        out: PathBuf,
        #[arg(long)]
        dry_run: bool,
        #[arg(long)]
        force: bool,
        /// Allow an architecture mismatch (useful only for inspection).
        #[arg(long)]
        force_arch: bool,
        /// Emit periodic byte counts on stderr while extracting.
        #[arg(long)]
        progress: bool,
        /// Install source id from casper/install-sources.yaml.
        #[arg(long)]
        source: Option<String>,
    },
}

#[derive(Subcommand)]
enum Ext4Command {
    Extract {
        image: PathBuf,
        #[arg(long)]
        out: PathBuf,
    },
}

#[derive(Subcommand)]
enum ErofsCommand {
    Extract {
        image: PathBuf,
        #[arg(long)]
        out: PathBuf,
    },
}

#[derive(Subcommand)]
enum SquashfsCommand {
    List {
        image: PathBuf,
        #[arg(long)]
        json: bool,
    },
    Extract {
        image: PathBuf,
        #[arg(long)]
        out: PathBuf,
    },
}

fn main() {
    if let Err(error) = run() {
        eprintln!("isolith: {error:#}");
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    let cli = Cli::parse();
    let sessions = parse_session(&cli.session)?;
    match cli.command {
        Command::Inspect { image, json } => {
            let mut image = IsoImage::open_with_sessions(image, sessions)?;
            let report = inspect(&mut image)?;
            if json {
                print_json(&report)?;
            } else {
                print_inspect(&report);
            }
        }
        Command::Ls {
            image,
            json,
            path,
            recursive,
        } => {
            let mut image = IsoImage::open_with_sessions(image, sessions)?;
            let mut entries = image.entries()?;
            if let Some(path) = path {
                let path = clean_path(&path)?.to_ascii_lowercase();
                entries.retain(|entry| {
                    let candidate = entry.path.to_ascii_lowercase();
                    if candidate == path {
                        return true;
                    }
                    let prefix = format!("{path}/");
                    if !candidate.starts_with(&prefix) {
                        return false;
                    }
                    recursive || !candidate[prefix.len()..].contains('/')
                });
            }
            if json {
                print_json(&entries)?;
            } else {
                for entry in entries {
                    if entry.directory {
                        println!("d {:>12} {}", "-", entry.path);
                    } else {
                        println!("f {:>12} {}", entry.size, entry.path);
                    }
                }
            }
        }
        Command::Plan {
            image,
            json,
            source,
        } => {
            let mut image = IsoImage::open_with_sessions(image, sessions)?;
            let plan = plan_with_source(&mut image, source.as_deref())?;
            if json {
                print_json(&plan)?;
            } else {
                print_plan(&plan);
            }
        }
        Command::Extract {
            image,
            path,
            out,
            recursive,
        } => {
            let mut image = IsoImage::open_with_sessions(image, sessions)?;
            let found = image.find(&path)?;
            if found.record.is_dir() && !recursive {
                bail!(
                    "{} is a directory; pass --recursive to extract the tree",
                    found.path
                );
            }
            let destination = out.unwrap_or_else(|| {
                found
                    .path
                    .rsplit('/')
                    .next()
                    .unwrap_or("isolith-output")
                    .to_string()
            });
            if destination == "-" {
                if found.record.is_dir() {
                    bail!("cannot write a directory tree to stdout");
                }
                let mut stdout = io::stdout().lock();
                let bytes = image.copy_record(&found.record, &mut stdout)?;
                stdout.flush()?;
                eprintln!("isolith: wrote {bytes} bytes to stdout");
            } else {
                let stats = image.extract(&found.path, Path::new(&destination), recursive)?;
                eprintln!(
                    "isolith: extracted {} files, {} directories, {} symlinks, {} bytes to {}",
                    stats.files,
                    stats.directories,
                    stats.symlinks,
                    stats.bytes,
                    Path::new(&destination).display()
                );
            }
        }
        Command::Ext4 { command } => match command {
            Ext4Command::Extract { image, out } => {
                let stats = isolith::ext4::extract(&image, &out)?;
                eprintln!(
                    "isolith: extracted {} files, {} directories, {} symlinks, skipped {}, {} bytes to {}",
                    stats.files,
                    stats.directories,
                    stats.symlinks,
                    stats.skipped,
                    stats.bytes,
                    out.display()
                );
            }
        },
        Command::Erofs { command } => match command {
            ErofsCommand::Extract { image, out } => {
                let stats = erofs::extract(&image, &out)?;
                eprintln!(
                    "isolith: extracted {} files, {} directories, {} symlinks, skipped {}, {} bytes to {}",
                    stats.files,
                    stats.directories,
                    stats.symlinks,
                    stats.skipped,
                    stats.bytes,
                    out.display()
                );
            }
        },
        Command::Squashfs { command } => match command {
            SquashfsCommand::List { image, json } => {
                let entries = squashfs::list(&image)?;
                if json {
                    print_json(&entries)?;
                } else {
                    for entry in entries {
                        let kind = match entry.kind {
                            squashfs::EntryKind::Directory => "d",
                            squashfs::EntryKind::File => "f",
                            squashfs::EntryKind::Symlink => "l",
                            squashfs::EntryKind::Special => "?",
                        };
                        println!("{kind} {:>12} {}", entry.size, entry.path);
                    }
                }
            }
            SquashfsCommand::Extract { image, out } => {
                let stats = squashfs::extract(&image, &out)?;
                eprintln!(
                    "isolith: extracted {} files, {} directories, {} symlinks, {} whiteouts, skipped {}, {} bytes to {}",
                    stats.files,
                    stats.directories,
                    stats.symlinks,
                    stats.whiteouts,
                    stats.skipped,
                    stats.bytes,
                    out.display()
                );
            }
        },
        Command::Install {
            image,
            out,
            dry_run,
            force,
            force_arch,
            progress,
            source,
        } => {
            let mut image = IsoImage::open_with_sessions(image, sessions)?;
            let plan = plan_with_source(&mut image, source.as_deref())?;
            if dry_run {
                print_plan(&plan);
                return Ok(());
            }
            if plan.members.is_empty() {
                bail!("the image has no extractable rootfs members");
            }
            if plan.members.iter().any(|member| {
                !matches!(
                    member.role.as_str(),
                    "base" | "overlay" | "live" | "locale" | "nested" | "disk-image"
                )
            }) {
                bail!("the image contains a rootfs role that isolith cannot materialize yet");
            }
            let host = host_arch();
            if plan.architecture != "unknown" && plan.architecture != host && !force_arch {
                bail!(
                    "image architecture {} does not match this host/device ({host}); pass --force-arch only for inspection",
                    plan.architecture
                );
            }
            if out.exists() && out.read_dir()?.next().is_some() && !force {
                bail!(
                    "{} is not empty; pass --force to merge into it",
                    out.display()
                );
            }
            std::fs::create_dir_all(&out)?;
            let _progress = progress.then(|| ProgressReporter::start(out.clone()));
            let parent = out
                .parent()
                .filter(|parent| !parent.as_os_str().is_empty())
                .unwrap_or_else(|| Path::new("."));

            if let Some(member) = plan.members.iter().find(|member| member.role == "nested") {
                let found = image.find(&member.path)?;
                let mut outer = tempfile::Builder::new()
                    .prefix("isolith-nested-")
                    .tempfile_in(parent)?;
                image.copy_record(&found.record, outer.as_file_mut())?;
                outer.as_file_mut().flush()?;
                let stats = match detect(outer.path())? {
                    ImageFormat::Erofs | ImageFormat::Ext4 => {
                        extract_disk_image(outer.path(), &out)
                            .context("could not materialize the Fedora disk rootfs")?
                    }
                    ImageFormat::Squashfs => {
                        let inner = tempfile::Builder::new()
                            .prefix("isolith-rootfs-")
                            .tempfile_in(parent)?;
                        squashfs::extract_member(outer.path(), "LiveOS/rootfs.img", inner.path())
                            .context("could not extract the Fedora disk image from squashfs")?;
                        extract_disk_image(inner.path(), &out)
                            .context("could not materialize the Fedora disk rootfs")?
                    }
                    ImageFormat::Unknown => bail!(
                        "{} does not contain a supported Fedora rootfs image",
                        member.path
                    ),
                };
                eprintln!(
                    "isolith: nested disk rootfs: {} files, {} directories, {} symlinks, {} bytes",
                    stats.files, stats.directories, stats.symlinks, stats.bytes
                );
                eprintln!("isolith: rootfs ready at {}", out.display());
                return Ok(());
            }
            if let Some(member) = plan
                .members
                .iter()
                .find(|member| member.role == "disk-image")
            {
                let found = image.find(&member.path)?;
                let mut disk = tempfile::Builder::new()
                    .prefix("isolith-rootfs-")
                    .tempfile_in(parent)?;
                image.copy_record(&found.record, disk.as_file_mut())?;
                disk.as_file_mut().flush()?;
                let stats = extract_disk_image(disk.path(), &out)
                    .context("could not materialize the openSUSE disk rootfs")?;
                eprintln!(
                    "isolith: disk-image rootfs: {} files, {} directories, {} symlinks, {} bytes",
                    stats.files, stats.directories, stats.symlinks, stats.bytes
                );
                eprintln!("isolith: rootfs ready at {}", out.display());
                return Ok(());
            }
            for member in &plan.members {
                let found = image.find(&member.path)?;
                if found.record.is_dir() {
                    bail!("plan member {} is a directory", member.path);
                }
                let mut temporary = tempfile::Builder::new()
                    .prefix("isolith-member-")
                    .tempfile_in(parent)
                    .with_context(|| {
                        format!("could not create temporary file in {}", parent.display())
                    })?;
                eprintln!("isolith: extracting {} ({})", member.path, member.role);
                let bytes = image.copy_record(&found.record, temporary.as_file_mut())?;
                temporary.as_file_mut().flush()?;
                let stats = squashfs::extract(temporary.path(), &out)
                    .with_context(|| format!("could not materialize {}", member.path))?;
                eprintln!(
                    "isolith:   {} bytes archive, {} files, {} directories, {} symlinks, {} whiteouts, {} bytes written",
                    bytes,
                    stats.files,
                    stats.directories,
                    stats.symlinks,
                    stats.whiteouts,
                    stats.bytes
                );
            }
            eprintln!("isolith: rootfs ready at {}", out.display());
        }
    }
    Ok(())
}

fn extract_disk_image(image: &Path, out: &Path) -> Result<ExtractStats> {
    match detect(image)? {
        ImageFormat::Ext4 => ext4::extract(image, out),
        ImageFormat::Erofs => erofs::extract(image, out),
        ImageFormat::Squashfs => bail!(
            "{} is a SquashFS image, which needs an inner member path",
            image.display()
        ),
        ImageFormat::Unknown => bail!(
            "{} is not a recognized ext4 or EROFS disk image",
            image.display()
        ),
    }
}

struct ProgressReporter {
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl ProgressReporter {
    fn start(root: std::path::PathBuf) -> Self {
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = stop.clone();
        let handle = std::thread::spawn(move || {
            use std::sync::atomic::Ordering;
            while !flag.load(Ordering::Relaxed) {
                std::thread::sleep(std::time::Duration::from_secs(1));
                if flag.load(Ordering::Relaxed) {
                    break;
                }
                let bytes = directory_bytes(&root);
                eprintln!("isolith: progress {bytes}");
            }
        });
        Self {
            stop,
            handle: Some(handle),
        }
    }
}

impl Drop for ProgressReporter {
    fn drop(&mut self) {
        use std::sync::atomic::Ordering;
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn directory_bytes(root: &std::path::Path) -> u64 {
    let mut total = 0u64;
    let mut stack = vec![root.to_path_buf()];
    while let Some(directory) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&directory) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_symlink() {
                continue;
            }
            if file_type.is_dir() {
                stack.push(entry.path());
            } else if let Ok(metadata) = entry.metadata() {
                total = total.saturating_add(metadata.len());
            }
        }
    }
    total
}

fn parse_session(value: &str) -> Result<SessionSelection> {
    match value.to_ascii_lowercase().as_str() {
        "all" => Ok(SessionSelection::All),
        "active" | "last" => Ok(SessionSelection::Active),
        other => other
            .parse::<usize>()
            .map(SessionSelection::Index)
            .with_context(|| format!("invalid session {value:?}; use all, active, or an index")),
    }
}

fn host_arch() -> &'static str {
    match std::env::consts::ARCH {
        "aarch64" => "arm64",
        "x86_64" => "x86_64",
        "x86" => "x86",
        "arm" => "arm",
        other => other,
    }
}

fn print_json(value: &impl serde::Serialize) -> Result<()> {
    let stdout = io::stdout().lock();
    serde_json::to_writer_pretty(stdout, value)?;
    println!();
    Ok(())
}

fn print_inspect(report: &isolith::InspectReport) {
    println!("Image:        {}", report.volume.label);
    println!("System ID:    {}", report.volume.system_id);
    println!("Publisher:    {}", report.volume.publisher);
    println!("Preparer:     {}", report.volume.data_preparer);
    println!("Application:  {}", report.volume.application);
    println!(
        "Extensions:   {}",
        match (report.volume.joliet, report.volume.rock_ridge) {
            (true, true) => "Joliet + Rock Ridge",
            (true, false) => "Joliet",
            (false, true) => "Rock Ridge",
            (false, false) => "none",
        }
    );
    println!("Sessions:     {}", report.volume.sessions);
    println!("Architecture: {}", report.architecture);
    if let Some(info) = &report.image_info {
        println!("Image info:   {info}");
    }
    println!(
        "Contents:     {} files, {} directories, {} bytes",
        report.files, report.directories, report.total_bytes
    );
    println!("Boot files:");
    for path in &report.efi_boot {
        println!("  {path}");
    }
    println!("Rootfs candidates:");
    for candidate in &report.rootfs_candidates {
        println!(
            "  {:>14}  {:<16} {}",
            candidate.size, candidate.kind, candidate.path
        );
    }
    if !report.warnings.is_empty() {
        println!("Warnings:");
        for warning in &report.warnings {
            println!("  - {warning}");
        }
    }
}

fn print_plan(plan: &isolith::Plan) {
    println!("Layout:       {}", plan.layout);
    println!("Architecture: {}", plan.architecture);
    if let Some(distro) = &plan.distro {
        println!("Distribution: {distro}");
    }
    if let Some(release) = &plan.release {
        println!("Release:      {release}");
    }
    println!("Members:");
    for member in &plan.members {
        println!("  {:<8} {:>14}  {}", member.role, member.size, member.path);
    }
    if !plan.notes.is_empty() {
        println!("Notes:");
        for note in &plan.notes {
            println!("  - {note}");
        }
    }
}
