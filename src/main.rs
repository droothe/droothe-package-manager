mod config;
mod downloader;
mod extractor;
mod index;
mod resolver;
mod state;

use std::path::Path;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use state::InstalledPackage;

#[derive(Parser)]
#[command(
    name = "dpm",
    version = "0.1.0",
    about = "Droothe Package Manager (dpm) — Static Debian package manager for Ranix OS",
    long_about = "Droothe Package Manager (dpm) — Lightweight, dependency-resolving static Debian (.deb) package manager built in Rust for Ranix OS by Yavuz Selim Aydın (Droothe Design)."
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    Update,
    Search { query: String },
    Install { packages: Vec<String> },
    Remove { packages: Vec<String> },
    List,
    Clean,
    About,
}

#[tokio::main]
async fn main() -> Result<()> {
    let command = Cli::parse().command;
    if let Command::About = &command {
        about();
        return Ok(());
    }

    config::init_directories().await?;
    match command {
        Command::Update => {
            let packages = index::update_index().await?;
            println!("Updated package index ({} packages).", packages.len());
        }
        Command::Search { query } => search(&query).await?,
        Command::Install { packages } => install(&packages).await?,
        Command::Remove { packages } => remove(&packages).await?,
        Command::List => list().await?,
        Command::Clean => clean().await?,
        Command::About => unreachable!("about is handled before directory initialization"),
    }
    Ok(())
}

fn about() {
    println!(
        "Droothe Package Manager (dpm) v0.1.0\n\
         Author: Yavuz Selim Aydın (Droothe Design — https://droothedesign.com.tr)\n\
         Target: Static x86_64-unknown-linux-musl binary designed for Ranix OS\n\
         Features: Debian Packages.gz indexing, recursive dependency resolution,\n\
                   SHA256 verification, .deb extraction (ar + tar + gzip/xz/zstd),\n\
                   package removal, and cache cleanup."
    );
}

async fn search(query: &str) -> Result<()> {
    let index = index::load_index().await?;
    let query = query.to_lowercase();
    for package in index.values().filter(|package| {
        package.name.to_lowercase().contains(&query)
            || package.description.to_lowercase().contains(&query)
    }) {
        println!(
            "{} - {}",
            package.name,
            package.description.lines().next().unwrap_or("")
        );
    }
    Ok(())
}

async fn install(targets: &[String]) -> Result<()> {
    if targets.is_empty() {
        anyhow::bail!("specify at least one package to install");
    }

    let package_index = index::load_index().await?;
    let mut installed = state::load_installed().await?;
    let packages = resolver::resolve_dependencies(targets, &package_index, &installed)?;
    if packages.is_empty() {
        println!("All requested packages are already installed.");
        return Ok(());
    }

    let archives = downloader::download_packages(&packages).await?;
    for (package, archive) in packages.iter().zip(archives) {
        let files = extractor::extract_deb(Path::new(&archive))
            .with_context(|| format!("installing package {}", package.name))?;
        installed.insert(
            package.name.clone(),
            InstalledPackage {
                name: package.name.clone(),
                version: package.version.clone(),
                files,
            },
        );
        state::save_installed(&installed).await?;
    }
    println!("Installed {} package(s).", packages.len());
    Ok(())
}

async fn remove(packages: &[String]) -> Result<()> {
    if packages.is_empty() {
        anyhow::bail!("specify at least one package to remove");
    }
    let mut installed = state::load_installed().await?;
    state::remove_packages(packages, &mut installed).await?;
    println!("Removed {} package(s).", packages.len());
    Ok(())
}

async fn list() -> Result<()> {
    let installed = state::load_installed().await?;
    let mut packages: Vec<_> = installed.values().collect();
    packages.sort_by(|left, right| left.name.cmp(&right.name));
    for package in packages {
        println!("{} {}", package.name, package.version);
    }
    Ok(())
}

async fn clean() -> Result<()> {
    let mut entries = tokio::fs::read_dir(config::ARCHIVES_DIR)
        .await
        .with_context(|| format!("reading {}", config::ARCHIVES_DIR))?;
    let mut removed = 0usize;
    while let Some(entry) = entries
        .next_entry()
        .await
        .with_context(|| format!("reading {}", config::ARCHIVES_DIR))?
    {
        let file_type = entry
            .file_type()
            .await
            .with_context(|| format!("checking {}", entry.path().display()))?;
        if file_type.is_file() {
            tokio::fs::remove_file(entry.path())
                .await
                .with_context(|| format!("removing {}", entry.path().display()))?;
            removed += 1;
        } else if file_type.is_dir() {
            tokio::fs::remove_dir_all(entry.path())
                .await
                .with_context(|| format!("removing {}", entry.path().display()))?;
            removed += 1;
        }
    }
    println!("Removed {removed} cached archive item(s).");
    Ok(())
}
