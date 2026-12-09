use anyhow::{Context, Result};
use tokio::fs;

pub const SOURCES_LIST: &str = "/etc/dpm/sources.list";
pub const ARCHIVES_DIR: &str = "/var/cache/dpm/archives";
pub const INDEX_FILE: &str = "/var/lib/dpm/index.json";
pub const INSTALLED_FILE: &str = "/var/lib/dpm/installed.json";
pub const DEFAULT_SOURCE: &str = "http://deb.debian.org/debian bookworm main";

pub async fn init_directories() -> Result<()> {
    fs::create_dir_all("/etc/dpm")
        .await
        .context("creating /etc/dpm")?;
    fs::create_dir_all(ARCHIVES_DIR)
        .await
        .with_context(|| format!("creating {ARCHIVES_DIR}"))?;
    fs::create_dir_all("/var/lib/dpm")
        .await
        .context("creating /var/lib/dpm")?;

    ensure_file(SOURCES_LIST, format!("{DEFAULT_SOURCE}\n").as_bytes()).await?;
    ensure_file(INDEX_FILE, b"{}\n").await?;
    ensure_file(INSTALLED_FILE, b"{}\n").await?;
    Ok(())
}

async fn ensure_file(path: &str, initial_contents: &[u8]) -> Result<()> {
    if fs::try_exists(path)
        .await
        .with_context(|| format!("checking {path}"))?
    {
        return Ok(());
    }

    fs::write(path, initial_contents)
        .await
        .with_context(|| format!("creating {path}"))
}
