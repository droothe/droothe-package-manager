use std::{
    fs::File,
    io::Read,
    path::{Component, Path, PathBuf},
};

use anyhow::{Context, Result};
use flate2::read::GzDecoder;
use tar::Archive;
use xz2::read::XzDecoder;

pub fn extract_deb(deb_path: &Path) -> Result<Vec<String>> {
    let file =
        File::open(deb_path).with_context(|| format!("opening archive {}", deb_path.display()))?;
    let mut deb = ar::Archive::new(file);

    while let Some(entry) = deb.next_entry() {
        let entry = entry.context("reading ar archive entry")?;
        let name = String::from_utf8_lossy(entry.header().identifier())
            .trim()
            .trim_end_matches('/')
            .to_owned();

        if name == "data.tar.gz" {
            return unpack_tar(GzDecoder::new(entry));
        }
        if name == "data.tar.xz" {
            return unpack_tar(XzDecoder::new(entry));
        }
        if name == "data.tar.zst" {
            let decoder =
                ruzstd::StreamingDecoder::new(entry).context("opening zstd data archive")?;
            return unpack_tar(decoder);
        }
    }

    anyhow::bail!("{} contains no supported data archive", deb_path.display())
}

fn unpack_tar<R: Read>(reader: R) -> Result<Vec<String>> {
    let mut archive = Archive::new(reader);
    let mut extracted_files = Vec::new();

    for entry in archive.entries().context("reading package tar archive")? {
        let mut entry = entry.context("reading package tar entry")?;
        let path = entry
            .path()
            .context("reading package tar path")?
            .into_owned();
        let entry_type = entry.header().entry_type();
        let record_path = entry_type.is_file() || entry_type.is_symlink();
        let normalized_path = normalize_tar_path(&path)?;
        if normalized_path.as_os_str().is_empty() && record_path {
            anyhow::bail!("package archive contains a file with an empty path");
        }
        let absolute_path = format!("/{}", normalized_path.to_string_lossy());

        let extracted = entry
            .unpack_in("/")
            .with_context(|| format!("extracting {}", absolute_path))?;
        if !extracted {
            anyhow::bail!("package archive entry was not extracted: {absolute_path}");
        }
        if record_path {
            extracted_files.push(absolute_path);
        }
    }

    Ok(extracted_files)
}

fn normalize_tar_path(path: &Path) -> Result<PathBuf> {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Normal(part) => normalized.push(part),
            Component::CurDir => {}
            _ => anyhow::bail!("unsafe path in package archive: {}", path.display()),
        }
    }
    Ok(normalized)
}
