use std::{
    path::{Component, Path, PathBuf},
    sync::Arc,
};

use anyhow::{Context, Result};
use futures_util::{stream, StreamExt, TryStreamExt};
use sha2::{Digest, Sha256};
use tokio::{
    fs::{self, File},
    io::{AsyncReadExt, AsyncWriteExt},
    sync::Semaphore,
};

use crate::{config::ARCHIVES_DIR, index::PackageMeta};

const MAX_CONCURRENT_DOWNLOADS: usize = 6;

pub async fn download_packages(packages: &[PackageMeta]) -> Result<Vec<PathBuf>> {
    fs::create_dir_all(ARCHIVES_DIR)
        .await
        .with_context(|| format!("creating {ARCHIVES_DIR}"))?;
    let client = reqwest::Client::builder()
        .user_agent(concat!("dpm/", env!("CARGO_PKG_VERSION")))
        .build()
        .context("building HTTP client")?;
    let semaphore = Arc::new(Semaphore::new(MAX_CONCURRENT_DOWNLOADS));

    stream::iter(packages.iter().cloned())
        .map(|package| {
            let client = client.clone();
            let semaphore = Arc::clone(&semaphore);
            async move {
                let _permit = semaphore
                    .acquire_owned()
                    .await
                    .context("download semaphore was closed")?;
                download_one(&client, &package).await
            }
        })
        .buffered(MAX_CONCURRENT_DOWNLOADS)
        .try_collect()
        .await
}

async fn download_one(client: &reqwest::Client, package: &PackageMeta) -> Result<PathBuf> {
    let path = cached_path(&package.filename)?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .await
            .with_context(|| format!("creating cache directory {}", parent.display()))?;
    }

    if hash_file(&path)
        .await?
        .is_some_and(|hash| hash.eq_ignore_ascii_case(&package.sha256))
    {
        return Ok(path);
    }

    let url = format!(
        "{}/{}",
        package.mirror.trim_end_matches('/'),
        package.filename.trim_start_matches('/')
    );
    let result = download_to_path(client, package, &url, &path).await;
    if result.is_err() {
        if let Err(error) = fs::remove_file(&path).await {
            if error.kind() != std::io::ErrorKind::NotFound {
                return Err(error)
                    .with_context(|| format!("removing incomplete archive {}", path.display()));
            }
        }
    }
    result?;
    Ok(path)
}

async fn download_to_path(
    client: &reqwest::Client,
    package: &PackageMeta,
    url: &str,
    path: &Path,
) -> Result<()> {
    let response = client
        .get(url)
        .send()
        .await
        .with_context(|| format!("downloading {url}"))?
        .error_for_status()
        .with_context(|| format!("server returned an error for {url}"))?;
    let mut stream = response.bytes_stream();
    let mut file = File::create(path)
        .await
        .with_context(|| format!("creating archive {}", path.display()))?;
    let mut hasher = Sha256::new();

    while let Some(chunk) = stream
        .next()
        .await
        .transpose()
        .with_context(|| format!("receiving {url}"))?
    {
        hasher.update(&chunk);
        file.write_all(&chunk)
            .await
            .with_context(|| format!("writing archive {}", path.display()))?;
    }
    file.flush()
        .await
        .with_context(|| format!("flushing archive {}", path.display()))?;

    let actual_hash = hex::encode(hasher.finalize());
    if !actual_hash.eq_ignore_ascii_case(&package.sha256) {
        anyhow::bail!(
            "SHA256 mismatch for {}: expected {}, got {}",
            package.name,
            package.sha256,
            actual_hash
        );
    }

    Ok(())
}

async fn hash_file(path: &Path) -> Result<Option<String>> {
    let mut file = match File::open(path).await {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(error).with_context(|| format!("opening cached archive {}", path.display()))
        }
    };
    let mut hasher = Sha256::new();
    let mut buffer = [0; 64 * 1024];
    loop {
        let bytes_read = file
            .read(&mut buffer)
            .await
            .with_context(|| format!("reading cached archive {}", path.display()))?;
        if bytes_read == 0 {
            break;
        }
        hasher.update(&buffer[..bytes_read]);
    }
    Ok(Some(hex::encode(hasher.finalize())))
}

fn cached_path(filename: &str) -> Result<PathBuf> {
    let relative = Path::new(filename);
    if relative.as_os_str().is_empty()
        || relative
            .components()
            .any(|component| !matches!(component, Component::Normal(_)))
    {
        anyhow::bail!("unsafe archive filename: {filename}");
    }
    Ok(Path::new(ARCHIVES_DIR).join(relative))
}
