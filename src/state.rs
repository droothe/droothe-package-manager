use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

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
            let path = validate_installed_path(file, Path::new("/"))?;
            match fs::remove_file(&path).await {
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
    let removed_files = remove_package_files(names, installed, Path::new("/")).await?;
    save_installed(installed).await?;
    Ok(removed_files)
}

pub(crate) async fn remove_package_files(
    names: &[String],
    installed: &mut HashMap<String, InstalledPackage>,
    filesystem_root: &Path,
) -> Result<usize> {
    let file_count = names.iter().try_fold(0usize, |count, name| {
        let package = installed
            .get(name)
            .with_context(|| format!("package {name} is not installed"))?;
        for file in &package.files {
            validate_installed_path(file, filesystem_root)?;
        }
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
            let path = validate_installed_path(file, filesystem_root)?;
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

    Ok(removed_files)
}

fn validate_installed_path(path: &str, filesystem_root: &Path) -> Result<PathBuf> {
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
    let relative_path = remaining
        .iter()
        .fold(PathBuf::new(), |mut path, component| {
            if let std::path::Component::Normal(part) = component {
                path.push(part);
            }
            path
        });
    Ok(filesystem_root.join(relative_path))
}

#[cfg(test)]
mod tests {
    use std::{collections::HashMap, fs};

    use super::{remove_package_files, InstalledPackage};

    #[tokio::test]
    async fn removes_files_recorded_for_a_native_package() {
        let root = std::env::temp_dir().join(format!(
            "dpm-state-remove-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock is after Unix epoch")
                .as_nanos()
        ));
        let package_file = root.join("usr/share/native/hello.txt");
        fs::create_dir_all(package_file.parent().expect("file has a parent"))
            .expect("create package directory");
        fs::write(&package_file, "native package").expect("write package file");

        let mut installed = HashMap::from([(
            "native-demo".to_owned(),
            InstalledPackage {
                name: "native-demo".to_owned(),
                version: "1".to_owned(),
                files: vec!["/usr/share/native/hello.txt".to_owned()],
                architecture: "x86_64".to_owned(),
                size: 0,
                installed_size: 0,
                depends: Vec::new(),
                sha256: String::new(),
                description: String::new(),
            },
        )]);
        let removed = remove_package_files(&["native-demo".to_owned()], &mut installed, &root)
            .await
            .expect("remove installed package files");

        assert_eq!(removed, 1);
        assert!(!package_file.exists());
        assert!(!installed.contains_key("native-demo"));
        fs::remove_dir_all(&root).expect("remove test directory");
    }
}
