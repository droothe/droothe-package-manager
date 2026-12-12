use std::{
    collections::HashMap,
    io::{self, Read, Write},
};

use anyhow::{Context, Result};
use flate2::read::GzDecoder;
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use tokio::fs;

use crate::{
    config::{INDEX_FILE, SOURCES_LIST},
    downloader::report_download_progress,
};

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct PackageMeta {
    pub name: String,
    pub version: String,
    pub mirror: String,
    pub filename: String,
    pub sha256: String,
    pub size: u64,
    #[serde(default)]
    pub architecture: String,
    #[serde(default)]
    pub installed_size: u64,
    pub depends: Vec<String>,
    pub description: String,
}

pub async fn update_index() -> Result<HashMap<String, PackageMeta>> {
    let sources = fs::read_to_string(SOURCES_LIST)
        .await
        .with_context(|| format!("reading {SOURCES_LIST}"))?;
    let client = crate::downloader::http_client()?;
    let mut packages = HashMap::new();

    for (line_number, line) in sources.lines().enumerate() {
        let line = line.split('#').next().unwrap_or_default().trim();
        if line.is_empty() {
            continue;
        }

        let mut fields = line.split_whitespace();
        let mirror = fields.next().context("missing mirror in source line")?;
        let suite = fields.next().context("missing suite in source line")?;
        let components: Vec<_> = fields.collect();
        if components.is_empty() {
            anyhow::bail!(
                "source line {} must specify at least one component",
                line_number + 1
            );
        }

        let mirror = mirror.trim_end_matches('/');
        for component in components {
            let url = format!("{mirror}/dists/{suite}/{component}/binary-amd64/Packages.gz");
            println!(":: Depo güncelleniyor: {url}...");
            let response = client
                .get(&url)
                .send()
                .await
                .with_context(|| format!("fetching {url}"))?
                .error_for_status()
                .with_context(|| format!("server returned an error for {url}"))?;
            let content_length = response.content_length();
            let mut response_stream = response.bytes_stream();
            let mut compressed = Vec::new();
            let mut downloaded = 0u64;
            let mut buffer = [0u8; 8192];
            let download_result: Result<()> = async {
                while let Some(chunk) = response_stream
                    .next()
                    .await
                    .transpose()
                    .with_context(|| format!("reading {url}"))?
                {
                    for incoming in chunk.chunks(buffer.len()) {
                        buffer[..incoming.len()].copy_from_slice(incoming);
                        compressed.extend_from_slice(&buffer[..incoming.len()]);
                        downloaded += incoming.len() as u64;
                        report_download_progress(downloaded, content_length)?;
                    }
                }
                Ok(())
            }
            .await;
            println!();
            download_result?;

            print!(":: Paket indeksi ayrıştırılıyor...");
            io::stdout()
                .flush()
                .context("flushing index parsing status")?;
            let mut decoder = GzDecoder::new(compressed.as_slice());
            let mut contents = String::new();
            let parse_result = decoder
                .read_to_string(&mut contents)
                .with_context(|| format!("decompressing package index from {url}"))
                .and_then(|_| {
                    for stanza in parse_stanzas(&contents) {
                        if let Some(package) = parse_package(&stanza, mirror)? {
                            packages.insert(package.name.clone(), package);
                        }
                    }
                    Ok(())
                });
            if let Err(error) = parse_result {
                println!();
                return Err(error);
            }

            println!(" tamamlandı ({} paket).", packages.len());
        }
    }

    let serialized = serde_json::to_vec_pretty(&packages).context("serializing package index")?;
    fs::write(INDEX_FILE, serialized)
        .await
        .with_context(|| format!("writing {INDEX_FILE}"))?;
    Ok(packages)
}

pub async fn load_index() -> Result<HashMap<String, PackageMeta>> {
    let contents = fs::read(INDEX_FILE)
        .await
        .with_context(|| format!("reading {INDEX_FILE}"))?;
    serde_json::from_slice(&contents).with_context(|| format!("parsing {INDEX_FILE}"))
}

pub(crate) fn parse_stanzas(contents: &str) -> Vec<HashMap<String, String>> {
    let mut stanzas = Vec::new();
    let mut stanza: HashMap<String, String> = HashMap::new();
    let mut current_field: Option<String> = None;

    for line in contents.lines().chain(std::iter::once("")) {
        if line.is_empty() {
            if !stanza.is_empty() {
                stanzas.push(std::mem::take(&mut stanza));
            }
            current_field = None;
            continue;
        }

        if line.starts_with(' ') || line.starts_with('\t') {
            if let Some(field) = current_field.as_ref() {
                let value = stanza.entry(field.clone()).or_default();
                value.push('\n');
                value.push_str(line.trim());
            }
            continue;
        }

        if let Some((field, value)) = line.split_once(':') {
            let field = field.trim().to_ascii_lowercase();
            current_field = Some(field.clone());
            stanza.insert(field, value.trim().to_owned());
        } else {
            current_field = None;
        }
    }

    stanzas
}

fn parse_package(fields: &HashMap<String, String>, mirror: &str) -> Result<Option<PackageMeta>> {
    let Some(name) = fields.get("package") else {
        return Ok(None);
    };
    let required = |key: &str| {
        fields
            .get(key)
            .with_context(|| format!("package {name} has no {key} field"))
    };

    let size = required("size")?
        .parse::<u64>()
        .with_context(|| format!("package {name} has invalid Size"))?;
    let installed_size = fields
        .get("installed-size")
        .map(|value| {
            value
                .parse::<u64>()
                .with_context(|| format!("package {name} has invalid Installed-Size"))
        })
        .unwrap_or(Ok(0))?;
    Ok(Some(PackageMeta {
        name: name.clone(),
        version: required("version")?.clone(),
        mirror: mirror.to_owned(),
        filename: required("filename")?.clone(),
        sha256: required("sha256")?.clone(),
        size,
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
    }))
}

#[cfg(test)]
mod tests {
    use super::{parse_package, parse_stanzas};

    #[test]
    fn parses_package_fields_and_folded_description() {
        let contents = "Package: sample\nVersion: 1.2\nArchitecture: amd64\nFilename: pool/sample.deb\nSHA256: abc\nSize: 42\nInstalled-Size: 8\nDepends: base (>= 1.0), helper | fallback\nDescription: short summary\n long description\n";
        let stanzas = parse_stanzas(contents);
        let package = parse_package(&stanzas[0], "https://mirror.invalid")
            .expect("valid stanza")
            .expect("package stanza");

        assert_eq!(package.name, "sample");
        assert_eq!(package.depends, ["base (>= 1.0)", "helper | fallback"]);
        assert_eq!(package.description, "short summary\nlong description");
        assert_eq!(package.mirror, "https://mirror.invalid");
        assert_eq!(package.architecture, "amd64");
        assert_eq!(package.installed_size, 8);
    }
}
