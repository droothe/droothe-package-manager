use std::{
    fs::File,
    io::Read,
    path::{Component, Path, PathBuf},
};

use anyhow::{Context, Result};
use flate2::read::GzDecoder;
use sha2::{Digest, Sha256};
use tar::Archive;
use xz2::read::XzDecoder;

#[derive(Debug)]
pub struct DebControl {
    pub package: String,
    pub version: String,
    pub architecture: String,
    pub installed_size: u64,
    pub depends: Vec<String>,
    pub description: String,
}

pub fn archive_metadata(path: &Path) -> Result<(u64, String)> {
    let size = std::fs::metadata(path)
        .with_context(|| format!("checking archive {}", path.display()))?
        .len();
    let mut file =
        File::open(path).with_context(|| format!("opening archive {}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buffer = [0; 64 * 1024];
    loop {
        let bytes_read = file
            .read(&mut buffer)
            .with_context(|| format!("reading archive {}", path.display()))?;
        if bytes_read == 0 {
            break;
        }
        hasher.update(&buffer[..bytes_read]);
    }
    Ok((size, hex::encode(hasher.finalize())))
}

pub fn read_control_metadata(deb_path: &Path) -> Result<DebControl> {
    let file =
        File::open(deb_path).with_context(|| format!("opening archive {}", deb_path.display()))?;
    let mut deb = ar::Archive::new(file);

    while let Some(entry) = deb.next_entry() {
        let entry = entry.context("reading ar archive entry")?;
        let name = archive_member_name(entry.header().identifier());
        if !name.starts_with("control.tar") {
            continue;
        }

        let control = if name.ends_with(".gz") {
            read_control_tar(GzDecoder::new(entry))?
        } else if name.ends_with(".xz") {
            read_control_tar(XzDecoder::new(entry))?
        } else if name.ends_with(".zst") {
            let decoder =
                ruzstd::StreamingDecoder::new(entry).context("opening zstd control archive")?;
            read_control_tar(decoder)?
        } else if name == "control.tar" {
            read_control_tar(entry)?
        } else {
            anyhow::bail!(
                "{} contains an unsupported control archive",
                deb_path.display()
            )
        };
        return parse_control(&control);
    }

    anyhow::bail!(
        "{} contains no supported control archive",
        deb_path.display()
    )
}

pub fn extract_deb(deb_path: &Path) -> Result<Vec<String>> {
    let file =
        File::open(deb_path).with_context(|| format!("opening archive {}", deb_path.display()))?;
    let mut deb = ar::Archive::new(file);

    while let Some(entry) = deb.next_entry() {
        let entry = entry.context("reading ar archive entry")?;
        let name = archive_member_name(entry.header().identifier());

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
        if name == "data.tar" {
            return unpack_tar(entry);
        }
    }

    anyhow::bail!("{} contains no supported data archive", deb_path.display())
}

fn parse_control(contents: &str) -> Result<DebControl> {
    let fields = crate::index::parse_stanzas(contents)
        .into_iter()
        .next()
        .context("control archive has no control file fields")?;
    let required = |key: &str| {
        fields
            .get(key)
            .with_context(|| format!("control file has no {key} field"))
    };
    let installed_size = fields
        .get("installed-size")
        .map(|value| {
            value
                .parse::<u64>()
                .context("control file has invalid Installed-Size")
        })
        .transpose()?
        .unwrap_or_default();

    Ok(DebControl {
        package: required("package")?.clone(),
        version: required("version")?.clone(),
        architecture: fields
            .get("architecture")
            .cloned()
            .unwrap_or_else(|| "unknown".to_owned()),
        installed_size,
        depends: fields
            .get("depends")
            .map(|value| value.split(',').map(str::trim).map(str::to_owned).collect())
            .unwrap_or_default(),
        description: fields.get("description").cloned().unwrap_or_default(),
    })
}

fn archive_member_name(identifier: &[u8]) -> String {
    String::from_utf8_lossy(identifier)
        .trim()
        .trim_end_matches('/')
        .to_owned()
}

fn read_control_tar<R: Read>(reader: R) -> Result<String> {
    let mut archive = Archive::new(reader);
    for entry in archive.entries().context("reading control tar archive")? {
        let mut entry = entry.context("reading control tar entry")?;
        let path = entry
            .path()
            .context("reading control tar path")?
            .into_owned();
        if path.file_name().is_some_and(|name| name == "control") {
            let mut contents = String::new();
            entry
                .read_to_string(&mut contents)
                .context("reading package control file")?;
            return Ok(contents);
        }
    }
    anyhow::bail!("control archive has no control file")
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
        let record_path =
            entry_type.is_file() || entry_type.is_symlink() || entry_type.is_hard_link();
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

#[cfg(test)]
mod tests {
    use super::parse_control;

    #[test]
    fn parses_local_deb_control_metadata() {
        let control = parse_control(
            "Package: sample\nVersion: 2:1.4-3\nArchitecture: amd64\nInstalled-Size: 128\nDepends: libc6 (>= 2.34), helper\nDescription: sample package\n detail\n",
        )
        .expect("valid control data");

        assert_eq!(control.package, "sample");
        assert_eq!(control.version, "2:1.4-3");
        assert_eq!(control.architecture, "amd64");
        assert_eq!(control.installed_size, 128);
        assert_eq!(control.depends, ["libc6 (>= 2.34)", "helper"]);
        assert_eq!(control.description, "sample package\ndetail");
    }
}
