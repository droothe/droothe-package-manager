use std::{collections::HashMap, path::Path};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use tokio::fs;

use crate::config::INSTALLED_FILE;

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct InstalledPackage {
    pub name: String,
    pub version: String,
    pub files: Vec<String>,
    #[serde(default)]
    pub architecture: String,
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub installed_size: u64,
    #[serde(default)]
    pub depends: Vec<String>,
    #[serde(default)]
    pub sha256: String,
    #[serde(default)]
    pub description: String,
}

pub async fn load_installed() -> Result<HashMap<String, InstalledPackage>> {
    let contents = fs::read(INSTALLED_FILE)
        .await
        .with_context(|| format!("reading {INSTALLED_FILE}"))?;
    serde_json::from_slice(&contents).with_context(|| format!("parsing {INSTALLED_FILE}"))
}

pub async fn save_installed(packages: &HashMap<String, InstalledPackage>) -> Result<()> {
    let contents = serde_json::to_vec_pretty(packages).context("serializing installed packages")?;
    fs::write(INSTALLED_FILE, contents)
        .await
        .with_context(|| format!("writing {INSTALLED_FILE}"))
}

pub async fn record_installed(
    package: InstalledPackage,
    installed: &mut HashMap<String, InstalledPackage>,
) -> Result<()> {
    if let Some(previous) = installed.get(&package.name) {
        for file in &previous.files {
            if package.files.contains(file) {
                continue;
            }
            let path = validate_installed_path(file)?;
            match fs::remove_file(path).await {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => {
                    return Err(error).with_context(|| {
                        format!("removing obsolete package file {}", path.display())
                    })
                }
            }
        }
    }

    installed.insert(package.name.clone(), package);
    save_installed(installed).await
}

pub async fn remove_packages(
    names: &[String],
    installed: &mut HashMap<String, InstalledPackage>,
) -> Result<usize> {
    let file_count = names.iter().try_fold(0usize, |count, name| {
        let package = installed
            .get(name)
            .with_context(|| format!("package {name} is not installed"))?;
        Ok::<_, anyhow::Error>(count + package.files.len())
    })?;
    println!(":: Kaldırılacak dosya sayısı: {file_count}");

    let mut removed_files = 0;
    for (index, name) in names.iter().enumerate() {
        let package = installed
            .get(name)
            .with_context(|| format!("package {name} is not installed"))?;
        let mut package_removed = 0;
        println!("[{}/{}] Kaldırılıyor: {}...", index + 1, names.len(), name);
        for file in package.files.iter().rev() {
            let path = validate_installed_path(file)?;
            match fs::remove_file(&path).await {
                Ok(()) => {
                    package_removed += 1;
                    removed_files += 1;
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => {
                    return Err(error)
                        .with_context(|| format!("removing installed file {}", path.display()))
                }
            }
        }
        installed.remove(name);
        println!(" tamam ({package_removed} dosya).");
    }

    save_installed(installed).await?;
    Ok(removed_files)
}

fn validate_installed_path(path: &str) -> Result<&Path> {
    let parsed = Path::new(path);
    let mut components = parsed.components();
    if !matches!(components.next(), Some(std::path::Component::RootDir)) {
        anyhow::bail!("unsafe installed path in state: {path}");
    }
    let remaining: Vec<_> = components.collect();
    if remaining.is_empty()
        || remaining
            .iter()
            .any(|component| !matches!(component, std::path::Component::Normal(_)))
    {
        anyhow::bail!("unsafe installed path in state: {path}");
    }
    Ok(parsed)
}
