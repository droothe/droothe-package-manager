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
    version = "0.2.0",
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
    Info { package: String },
    Upgrade { package: Option<String> },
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
        Command::Info { package } => info(&package).await?,
        Command::Upgrade { package } => upgrade(package.as_deref()).await?,
        Command::Remove { packages } => remove(&packages).await?,
        Command::List => list().await?,
        Command::Clean => clean().await?,
        Command::About => unreachable!("about is handled before directory initialization"),
    }
    Ok(())
}

fn about() {
    println!(
        "Droothe Package Manager (dpm) v0.2.0\n\
         Author: Yavuz Selim Aydın (Droothe Design — https://droothedesign.com.tr)\n\
         Repository: https://github.com/droothe/ranix-dpm\n\
         Target: Static x86_64-unknown-linux-musl binary designed for Ranix OS\n\
         Features: Debian Packages.gz indexing, recursive dependency resolution,\n\
                   SHA256 verification, local and repository .deb installation,\n\
                   package inspection and upgrades, removal, and cache cleanup."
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

    println!(":: Bağımlılıklar çözülüyor...");
    let package_index = index::load_index().await?;
    let mut installed = state::load_installed().await?;
    let (local_archives, package_names): (Vec<_>, Vec<_>) =
        targets.iter().partition(|target| is_local_deb(target));

    let packages = if package_names.is_empty() {
        Vec::new()
    } else {
        resolver::resolve_dependencies(
            &package_names.into_iter().cloned().collect::<Vec<_>>(),
            &package_index,
            &installed,
        )?
    };
    if packages.is_empty() && local_archives.is_empty() {
        println!("All requested packages are already installed.");
        return Ok(());
    }

    let mut installed_count = install_packages(&packages, &mut installed).await?;
    for archive in local_archives {
        installed_count += install_local_deb(archive, &package_index, &mut installed).await?;
    }
    println!("Installed {installed_count} package(s).");
    Ok(())
}

async fn install_packages(
    packages: &[index::PackageMeta],
    installed: &mut std::collections::HashMap<String, InstalledPackage>,
) -> Result<usize> {
    if packages.is_empty() {
        return Ok(0);
    }
    println!(
        ":: Kurulacak paketler ({}): {}",
        packages.len(),
        packages
            .iter()
            .map(|package| package.name.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    );
    let client = downloader::http_client()?;
    for (index, package) in packages.iter().enumerate() {
        let step = index + 1;
        let archive = downloader::download_package(&client, package, step, packages.len()).await?;
        println!(
            "[{step}/{}] Açılıyor ve kuruluyor: {}...",
            packages.len(),
            package.name
        );
        let files = extractor::extract_deb(Path::new(&archive))
            .with_context(|| format!("installing package {}", package.name))?;
        state::record_installed(
            InstalledPackage {
                name: package.name.clone(),
                version: package.version.clone(),
                files,
                architecture: package.architecture.clone(),
                size: package.size,
                installed_size: package.installed_size,
                depends: package.depends.clone(),
                sha256: package.sha256.clone(),
                description: package.description.clone(),
            },
            installed,
        )
        .await?;
        println!(" tamam.");
    }
    Ok(packages.len())
}

async fn install_local_deb(
    archive: &str,
    package_index: &std::collections::HashMap<String, index::PackageMeta>,
    installed: &mut std::collections::HashMap<String, InstalledPackage>,
) -> Result<usize> {
    let path = Path::new(archive);
    let control = extractor::read_control_metadata(path)?;
    let missing_dependencies: Vec<String> = control
        .depends
        .iter()
        .filter_map(|dependency| {
            let alternatives = resolver::dependency_names(dependency);
            if alternatives
                .iter()
                .any(|dependency| installed.contains_key(*dependency))
            {
                return None;
            }
            alternatives
                .iter()
                .find(|dependency| package_index.contains_key(**dependency))
                .or_else(|| alternatives.first())
                .map(|dependency| (*dependency).to_owned())
        })
        .collect();

    if !missing_dependencies.is_empty() && package_index.is_empty() {
        eprintln!(
            "Warning: package index is empty; cannot resolve dependencies for {}: {}. Install these dependencies manually.",
            control.package,
            missing_dependencies.join(", ")
        );
    } else if !missing_dependencies.is_empty() {
        let dependencies =
            resolver::resolve_dependencies(&missing_dependencies, package_index, installed)
                .with_context(|| format!("resolving dependencies for {}", control.package))?;
        install_packages(&dependencies, installed).await?;
    }

    println!(":: Kurulacak paketler (1): {}", control.package);
    println!("[1/1] Açılıyor ve kuruluyor: {}...", control.package);
    let (size, sha256) = extractor::archive_metadata(path)?;
    let files = extractor::extract_deb(path)
        .with_context(|| format!("installing local package {}", control.package))?;
    state::record_installed(
        InstalledPackage {
            name: control.package,
            version: control.version,
            files,
            architecture: control.architecture,
            size,
            installed_size: control.installed_size,
            depends: control.depends,
            sha256,
            description: control.description,
        },
        installed,
    )
    .await?;
    println!(" tamam.");
    Ok(1)
}

fn is_local_deb(target: &str) -> bool {
    Path::new(target)
        .extension()
        .and_then(|extension| extension.to_str())
        == Some("deb")
        || Path::new(target).is_file()
}

async fn info(name: &str) -> Result<()> {
    let package_index = index::load_index().await?;
    let installed = state::load_installed().await?;
    let metadata = package_index.get(name);
    let installed_package = installed.get(name);
    if metadata.is_none() && installed_package.is_none() {
        anyhow::bail!("package {name} was not found in the local index or installed state");
    }

    println!("Package: {name}");
    let version = installed_package
        .map(|package| package.version.as_str())
        .or_else(|| metadata.map(|package| package.version.as_str()))
        .unwrap_or("unknown");
    let architecture = metadata
        .map(|package| package.architecture.as_str())
        .or_else(|| installed_package.map(|package| package.architecture.as_str()))
        .filter(|value| !value.is_empty())
        .unwrap_or("unknown");
    let size = metadata
        .map(|package| package.size)
        .or_else(|| installed_package.map(|package| package.size))
        .unwrap_or_default();
    let installed_size = metadata
        .map(|package| package.installed_size)
        .or_else(|| installed_package.map(|package| package.installed_size))
        .unwrap_or_default();
    let depends = metadata
        .map(|package| package.depends.as_slice())
        .or_else(|| installed_package.map(|package| package.depends.as_slice()))
        .unwrap_or_default()
        .join(", ");
    let sha256 = metadata
        .map(|package| package.sha256.as_str())
        .or_else(|| installed_package.map(|package| package.sha256.as_str()))
        .filter(|value| !value.is_empty())
        .unwrap_or("unknown");
    let description = metadata
        .map(|package| package.description.as_str())
        .or_else(|| installed_package.map(|package| package.description.as_str()))
        .filter(|value| !value.is_empty())
        .unwrap_or("unknown");

    println!("Version: {version}");
    println!("Architecture: {architecture}");
    println!("Size: {size}");
    println!("Installed-Size: {installed_size}");
    println!(
        "Depends: {}",
        if depends.is_empty() { "none" } else { &depends }
    );
    println!("SHA256: {sha256}");
    println!("Description: {description}");
    println!(
        "Status: {}",
        if installed_package.is_some() {
            "installed"
        } else {
            "not installed"
        }
    );
    Ok(())
}

async fn upgrade(name: Option<&str>) -> Result<()> {
    let package_index = index::load_index().await?;
    let mut installed = state::load_installed().await?;
    let candidates: Vec<index::PackageMeta> = match name {
        Some(name) => {
            let current = installed
                .get(name)
                .with_context(|| format!("package {name} is not installed"))?;
            let candidate = package_index
                .get(name)
                .with_context(|| format!("package {name} was not found in the index"))?;
            if resolver::compare_debian_versions(&candidate.version, &current.version).is_gt() {
                vec![candidate.clone()]
            } else {
                Vec::new()
            }
        }
        None => {
            let mut candidates = Vec::new();
            for current in installed.values() {
                if let Some(candidate) = package_index.get(&current.name) {
                    if resolver::compare_debian_versions(&candidate.version, &current.version)
                        .is_gt()
                    {
                        candidates.push(candidate.clone());
                    }
                }
            }
            candidates.sort_by(|left, right| left.name.cmp(&right.name));
            candidates
        }
    };

    if candidates.is_empty() {
        println!("All selected packages are up to date.");
        return Ok(());
    }
    let count = install_packages(&candidates, &mut installed).await?;
    println!("Upgraded {count} package(s).");
    Ok(())
}

async fn remove(packages: &[String]) -> Result<()> {
    if packages.is_empty() {
        anyhow::bail!("specify at least one package to remove");
    }
    let mut installed = state::load_installed().await?;
    let removed_files = state::remove_packages(packages, &mut installed).await?;
    println!(
        "Removed {removed_files} file(s) from {} package(s).",
        packages.len()
    );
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
