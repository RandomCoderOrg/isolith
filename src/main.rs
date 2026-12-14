use std::io::{self, Write};
use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use isolith::{IsoImage, clean_path, inspect, plan};

#[derive(Parser)]
#[command(
    name = "isolith",
    version,
    about = "Userspace ISO image toolkit for uDroid and Termux"
)]
struct Cli {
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
    },
    /// Extract one file from the image.
    Extract {
        image: PathBuf,
        #[arg(long)]
        path: String,
        /// Destination file, or '-' for stdout. Defaults to the member basename.
        #[arg(long)]
        out: Option<String>,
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
    match cli.command {
        Command::Inspect { image, json } => {
            let mut image = IsoImage::open(image)?;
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
            let mut image = IsoImage::open(image)?;
            let mut entries = image.entries()?;
            if let Some(path) = path {
                let path = clean_path(&path)?;
                entries.retain(|entry| {
                    if entry.path == path {
                        return true;
                    }
                    if !entry.path.starts_with(&format!("{path}/")) {
                        return false;
                    }
                    recursive || !entry.path[path.len() + 1..].contains('/')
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
        Command::Plan { image, json } => {
            let mut image = IsoImage::open(image)?;
            let plan = plan(&mut image)?;
            if json {
                print_json(&plan)?;
            } else {
                print_plan(&plan);
            }
        }
        Command::Extract { image, path, out } => {
            let mut image = IsoImage::open(image)?;
            let found = image.find(&path)?;
            if found.record.is_dir() {
                bail!("{} is a directory; directory extraction is not implemented yet", found.path);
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
                let mut stdout = io::stdout().lock();
                let bytes = image.copy_record(&found.record, &mut stdout)?;
                stdout.flush()?;
                eprintln!("isolith: wrote {bytes} bytes to stdout");
            } else {
                let destination = PathBuf::from(destination);
                if let Some(parent) = destination.parent() {
                    if !parent.as_os_str().is_empty() {
                        std::fs::create_dir_all(parent).with_context(|| {
                            format!("could not create {}", parent.display())
                        })?;
                    }
                }
                let mut file = std::fs::File::create(&destination)
                    .with_context(|| format!("could not create {}", destination.display()))?;
                let bytes = image.copy_record(&found.record, &mut file)?;
                file.flush()?;
                eprintln!(
                    "isolith: wrote {bytes} bytes from {} to {}",
                    found.path,
                    destination.display()
                );
            }
        }
    }
    Ok(())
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
