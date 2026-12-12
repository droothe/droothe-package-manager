use std::{
    io::{self, Write},
    path::{Component, Path, PathBuf},
};

use anyhow::{Context, Result};
use futures_util::StreamExt;
use sha2::{Digest, Sha256};
use tokio::{
    fs::{self, File},
    io::{AsyncReadExt, AsyncWriteExt},
};

use crate::{config::ARCHIVES_DIR, index::PackageMeta};

pub fn http_client() -> Result<reqwest::Client> {
    reqwest::Client::builder()
        .user_agent(concat!("dpm/", env!("CARGO_PKG_VERSION")))
        .build()
        .context("building HTTP client")
}

pub async fn download_dro_url(client: &reqwest::Client, url: &str) -> Result<PathBuf> {
    let parsed_url =
        reqwest::Url::parse(url).with_context(|| format!("invalid package URL {url}"))?;
    if !matches!(parsed_url.scheme(), "http" | "https")
        || !parsed_url
            .path_segments()
            .and_then(Iterator::last)
            .is_some_and(|name| name.to_ascii_lowercase().ends_with(".dro"))
    {
        anyhow::bail!("package URL must point to an HTTP(S) .dro file");
    }

    fs::create_dir_all(ARCHIVES_DIR)
        .await
        .with_context(|| format!("creating {ARCHIVES_DIR}"))?;
    let filename = format!(
        "dro-{}.dro",
        hex::encode(Sha256::digest(parsed_url.as_str().as_bytes()))
    );
    let path = Path::new(ARCHIVES_DIR).join(filename);
    println!(":: Paket indiriliyor: {url}...");
    let result = download_url_to_path(client, &parsed_url, &path).await;
    println!();
    if result.is_err() {
        if let Err(error) = fs::remove_file(&path).await {
            if error.kind() != std::io::ErrorKind::NotFound {
                return Err(error)
                    .with_context(|| format!("removing incomplete package {}", path.display()));
            }
        }
    }
    result?;
    Ok(path)
}

async fn download_url_to_path(
    client: &reqwest::Client,
    url: &reqwest::Url,
    path: &Path,
) -> Result<()> {
    let response = client
        .get(url.clone())
        .send()
        .await
        .with_context(|| format!("downloading {url}"))?
        .error_for_status()
        .with_context(|| format!("server returned an error for {url}"))?;
    let content_length = response.content_length();
    let mut stream = response.bytes_stream();
    let mut file = File::create(path)
        .await
        .with_context(|| format!("creating package {}", path.display()))?;
    let mut downloaded = 0u64;
    let mut buffer = [0u8; 8192];

    let result = async {
        while let Some(chunk) = stream
            .next()
            .await
            .transpose()
            .with_context(|| format!("receiving {url}"))?
        {
            for incoming in chunk.chunks(buffer.len()) {
                buffer[..incoming.len()].copy_from_slice(incoming);
                let part = &buffer[..incoming.len()];
                file.write_all(part)
                    .await
                    .with_context(|| format!("writing package {}", path.display()))?;
                downloaded += incoming.len() as u64;
                report_download_progress(downloaded, content_length)?;
            }
        }
        file.flush()
            .await
            .with_context(|| format!("flushing package {}", path.display()))?;
        Ok(())
    }
    .await;
    result
}

pub async fn download_package(
    client: &reqwest::Client,
    package: &PackageMeta,
    step: usize,
    total: usize,
) -> Result<PathBuf> {
    fs::create_dir_all(ARCHIVES_DIR)
        .await
        .with_context(|| format!("creating {ARCHIVES_DIR}"))?;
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
        println!(
            "[{step}/{total}] İndiriliyor: {}... zaten mevcut.",
            package.name
        );
        return Ok(path);
    }

    println!("[{step}/{total}] İndiriliyor: {}...", package.name);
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
    println!();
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
    let content_length = response.content_length();
    let mut stream = response.bytes_stream();
    let mut file = File::create(path)
        .await
        .with_context(|| format!("creating archive {}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut downloaded = 0u64;
    let mut buffer = [0u8; 8192];

    let result = async {
        while let Some(chunk) = stream
            .next()
            .await
            .transpose()
            .with_context(|| format!("receiving {url}"))?
        {
            for incoming in chunk.chunks(buffer.len()) {
                buffer[..incoming.len()].copy_from_slice(incoming);
                let part = &buffer[..incoming.len()];
                hasher.update(part);
                file.write_all(part)
                    .await
                    .with_context(|| format!("writing archive {}", path.display()))?;
                downloaded += part.len() as u64;
                report_download_progress(downloaded, content_length)?;
            }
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
    .await;

    result
}

pub(crate) fn report_download_progress(downloaded: u64, total: Option<u64>) -> Result<()> {
    let mut stdout = io::stdout().lock();
    if let Some(total) = total {
        let percent = if total == 0 {
            100
        } else {
            ((u128::from(downloaded) * 100) / u128::from(total)).min(100) as u64
        };
        let filled = (percent * 20 / 100) as usize;
        let bar = format!("{}{}", "=".repeat(filled), " ".repeat(20 - filled));
        write!(
            stdout,
            "\r  [{bar}] {percent}% ({}/{} KB)",
            downloaded / 1024,
            total / 1024
        )
    } else {
        write!(stdout, "\r  İndiriliyor... {} KB", downloaded / 1024)
    }
    .context("writing download progress")?;
    stdout.flush().context("flushing download progress")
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
