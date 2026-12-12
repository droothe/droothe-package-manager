use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Component, Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

use anyhow::{Context, Result};
use flate2::{read::GzDecoder, write::GzEncoder, Compression};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tar::{Archive, Builder};
use xz2::read::XzDecoder;

static TEMP_ARCHIVE_ID: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct DroManifest {
    pub name: String,
    pub version: String,
    pub arch: String,
    pub description: String,
    pub depends: Vec<String>,
}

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

pub fn read_dro_manifest(dro_path: &Path) -> Result<DroManifest> {
    print!(":: Paket manifesti doğrulanıyor...");
    io::stdout()
        .flush()
        .context("flushing manifest validation status")?;
    let result = read_dro_manifest_inner(dro_path);
    println!();
    result
}

fn read_dro_manifest_inner(dro_path: &Path) -> Result<DroManifest> {
    let file =
        File::open(dro_path).with_context(|| format!("opening package {}", dro_path.display()))?;
    let mut archive = Archive::new(GzDecoder::new(file));
    let mut manifest = None;
    let mut has_data = false;
    let mut scanned_entries = 0usize;
    for entry in archive.entries().context("reading .dro archive")? {
        let mut entry = entry.context("reading .dro archive entry")?;
        scanned_entries += 1;
        let mut stdout = io::stdout().lock();
        write!(
            stdout,
            "\r  Arşiv girdileri doğrulanıyor... {scanned_entries}"
        )
        .context("writing archive validation progress")?;
        stdout
            .flush()
            .context("flushing archive validation progress")?;
        let path = entry
            .path()
            .context("reading .dro entry path")?
            .into_owned();
        let normalized_path = normalize_tar_path(&path)?;
        if normalized_path == Path::new("manifest.json") {
            if manifest.is_some() {
                anyhow::bail!("{} contains multiple root manifests", dro_path.display());
            }
            let mut contents = String::new();
            entry
                .read_to_string(&mut contents)
                .context("reading .dro manifest")?;
            manifest = Some(
                serde_json::from_str::<DroManifest>(&contents).context("parsing .dro manifest")?,
            );
            continue;
        }
        let mut components = normalized_path.components();
        if !matches!(components.next(), Some(Component::Normal(name)) if name == "data") {
            anyhow::bail!("unexpected path in .dro archive: {}", path.display());
        }
        if normalized_path == Path::new("data") && !entry.header().entry_type().is_dir() {
            anyhow::bail!("data/ in .dro archive must be a directory");
        }
        has_data = true;
    }

    let manifest = manifest
        .with_context(|| format!("{} contains no root manifest.json", dro_path.display()))?;
    if !has_data {
        anyhow::bail!("{} contains no data/ directory", dro_path.display());
    }
    validate_manifest(&manifest)?;
    Ok(manifest)
}

pub fn pack_dro(source_dir: &Path, output: Option<&Path>) -> Result<PathBuf> {
    let manifest_path = source_dir.join("manifest.json");
    let data_path = source_dir.join("data");
    if !manifest_path.is_file() {
        anyhow::bail!("{} is missing manifest.json", source_dir.display());
    }
    if !data_path.is_dir() {
        anyhow::bail!("{} is missing the data directory", source_dir.display());
    }

    println!(":: Paket manifesti doğrulanıyor...");
    let manifest: DroManifest = serde_json::from_reader(
        File::open(&manifest_path)
            .with_context(|| format!("opening {}", manifest_path.display()))?,
    )
    .with_context(|| format!("parsing {}", manifest_path.display()))?;
    validate_manifest(&manifest)?;

    let output_path = match output {
        Some(path) => path.to_path_buf(),
        None => std::env::current_dir()
            .context("getting current directory")?
            .join(format!(
                "{}-{}-{}.dro",
                manifest.name, manifest.version, manifest.arch
            )),
    };
    reject_output_inside_payload(&output_path, &manifest_path, &data_path)?;

    println!(":: manifest.json ve data/ arşive ekleniyor...");
    let output_file = File::create(&output_path)
        .with_context(|| format!("creating {}", output_path.display()))?;
    let encoder = GzEncoder::new(output_file, Compression::default());
    let mut archive = Builder::new(encoder);
    archive
        .append_path_with_name(&manifest_path, "manifest.json")
        .context("adding manifest.json to .dro archive")?;
    archive
        .append_dir_all("data", &data_path)
        .with_context(|| format!("adding {} to .dro archive", data_path.display()))?;
    let encoder = archive
        .into_inner()
        .context("finalizing .dro tar archive")?;
    encoder.finish().context("compressing .dro archive")?;

    let size = fs::metadata(&output_path)
        .with_context(|| format!("checking {}", output_path.display()))?
        .len();
    println!(
        ":: Paket oluşturuldu: {} ({size} bayt).",
        output_path.display()
    );
    Ok(output_path)
}

fn reject_output_inside_payload(
    output_path: &Path,
    manifest_path: &Path,
    data_path: &Path,
) -> Result<()> {
    let output_path = if output_path.exists() {
        output_path
            .canonicalize()
            .with_context(|| format!("resolving output path {}", output_path.display()))?
    } else {
        let parent = output_path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let file_name = output_path
            .file_name()
            .context("output path has no file name")?;
        parent
            .canonicalize()
            .with_context(|| format!("resolving output directory {}", parent.display()))?
            .join(file_name)
    };
    let manifest_path = manifest_path
        .canonicalize()
        .with_context(|| format!("resolving {}", manifest_path.display()))?;
    let data_path = data_path
        .canonicalize()
        .with_context(|| format!("resolving {}", data_path.display()))?;
    if output_path == manifest_path || output_path.starts_with(data_path) {
        anyhow::bail!("output package must not replace its manifest or contain itself");
    }
    Ok(())
}

pub fn extract_dro(dro_path: &Path, destination: &Path) -> Result<Vec<String>> {
    fs::create_dir_all(destination)
        .with_context(|| format!("creating extraction root {}", destination.display()))?;
    let (temporary_tar, temporary_file) = temporary_tar_file()?;
    let result = rewrite_dro_data(dro_path, temporary_file).and_then(|_| {
        let file = File::open(&temporary_tar)
            .with_context(|| format!("opening temporary archive {}", temporary_tar.display()))?;
        unpack_tar(GzDecoder::new(file), destination, true)
    });
    let cleanup = fs::remove_file(&temporary_tar)
        .with_context(|| format!("removing temporary archive {}", temporary_tar.display()));
    match (result, cleanup) {
        (Ok(files), Ok(())) => Ok(files),
        (Err(error), Ok(())) => Err(error),
        (Ok(_), Err(error)) => Err(error),
        (Err(error), Err(cleanup_error)) => Err(error.context(format!(
            "also failed to remove temporary archive: {cleanup_error}"
        ))),
    }
}

fn rewrite_dro_data(dro_path: &Path, temporary_file: File) -> Result<()> {
    let result = rewrite_dro_data_inner(dro_path, temporary_file);
    println!();
    result
}

fn rewrite_dro_data_inner(dro_path: &Path, temporary_file: File) -> Result<()> {
    let file =
        File::open(dro_path).with_context(|| format!("opening package {}", dro_path.display()))?;
    let mut archive = Archive::new(GzDecoder::new(file));
    let encoder = GzEncoder::new(temporary_file, Compression::default());
    let mut builder = Builder::new(encoder);
    let mut has_manifest = false;
    let mut has_data = false;
    let mut processed_files = 0usize;

    for entry in archive.entries().context("reading .dro archive")? {
        let mut entry = entry.context("reading .dro archive entry")?;
        let path = entry
            .path()
            .context("reading .dro entry path")?
            .into_owned();
        let normalized_path = normalize_tar_path(&path)?;
        if normalized_path == Path::new("manifest.json") {
            if has_manifest {
                anyhow::bail!("{} contains multiple root manifests", dro_path.display());
            }
            has_manifest = true;
            continue;
        }
        let mut components = normalized_path.components();
        if !matches!(components.next(), Some(Component::Normal(name)) if name == "data") {
            anyhow::bail!("unexpected path in .dro archive: {}", path.display());
        }
        has_data = true;
        let relative_path = PathBuf::from_iter(components);
        if relative_path.as_os_str().is_empty() {
            if entry.header().entry_type().is_dir() {
                continue;
            }
            anyhow::bail!("data/ in .dro archive must be a directory");
        }

        let mut header = entry.header().clone();
        let entry_type = header.entry_type();
        if entry_type.is_hard_link() {
            let link_name = header
                .link_name()
                .context("reading .dro hard-link target")?
                .context("missing .dro hard-link target")?
                .into_owned();
            let normalized_link = normalize_tar_path(&link_name)?;
            let relative_link = normalized_link
                .strip_prefix("data")
                .with_context(|| format!("hard link escapes data/: {}", link_name.display()))?;
            if relative_link.as_os_str().is_empty() {
                anyhow::bail!("hard link target cannot be the data/ directory");
            }
            header
                .set_link_name(relative_link)
                .context("rewriting .dro hard-link target")?;
        }
        builder
            .append_data(&mut header, &relative_path, &mut entry)
            .with_context(|| format!("preparing {}", path.display()))?;
        if entry_type.is_file() || entry_type.is_symlink() || entry_type.is_hard_link() {
            processed_files += 1;
            let mut stdout = io::stdout().lock();
            write!(
                stdout,
                "\r  Paket verisi hazırlanıyor... {processed_files} dosya"
            )
            .context("writing package preparation progress")?;
            stdout
                .flush()
                .context("flushing package preparation progress")?;
        }
    }
    let encoder = builder
        .into_inner()
        .context("finalizing temporary tar archive")?;
    encoder
        .finish()
        .context("compressing temporary tar archive")?;

    if !has_manifest {
        anyhow::bail!("{} contains no root manifest.json", dro_path.display());
    }
    if !has_data {
        anyhow::bail!("{} contains no data/ directory", dro_path.display());
    }
    Ok(())
}

fn temporary_tar_file() -> Result<(PathBuf, File)> {
    let temporary_dir = std::env::temp_dir();
    for _ in 0..100 {
        let id = TEMP_ARCHIVE_ID.fetch_add(1, Ordering::Relaxed);
        let path = temporary_dir.join(format!("dpm-dro-{}-{id}.tar.gz", std::process::id()));
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(file) => return Ok((path, file)),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => {
                return Err(error)
                    .with_context(|| format!("creating temporary archive {}", path.display()))
            }
        }
    }
    anyhow::bail!("could not allocate a temporary .dro archive path")
}

fn validate_manifest(manifest: &DroManifest) -> Result<()> {
    for (field, value) in [
        ("name", manifest.name.as_str()),
        ("version", manifest.version.as_str()),
        ("arch", manifest.arch.as_str()),
    ] {
        if value.trim().is_empty() || value.contains(['/', '\\']) || value.contains('\0') {
            anyhow::bail!("invalid {field} in .dro manifest");
        }
    }
    Ok(())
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
            return unpack_tar(GzDecoder::new(entry), Path::new("/"), false);
        }
        if name == "data.tar.xz" {
            return unpack_tar(XzDecoder::new(entry), Path::new("/"), false);
        }
        if name == "data.tar.zst" {
            let decoder =
                ruzstd::StreamingDecoder::new(entry).context("opening zstd data archive")?;
            return unpack_tar(decoder, Path::new("/"), false);
        }
        if name == "data.tar" {
            return unpack_tar(entry, Path::new("/"), false);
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

fn unpack_tar<R: Read>(reader: R, destination: &Path, show_progress: bool) -> Result<Vec<String>> {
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
        let absolute_path = destination.join(&normalized_path);

        let extracted = entry
            .unpack_in(destination)
            .with_context(|| format!("extracting {}", absolute_path.display()))?;
        if !extracted {
            anyhow::bail!(
                "package archive entry was not extracted: {}",
                absolute_path.display()
            );
        }
        if record_path {
            extracted_files.push(absolute_path.to_string_lossy().into_owned());
            if show_progress {
                let mut stdout = io::stdout().lock();
                write!(stdout, "\r  Açılıyor... {} dosya", extracted_files.len())
                    .context("writing extraction progress")?;
                stdout.flush().context("flushing extraction progress")?;
            }
        }
    }

    if show_progress {
        println!();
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
    use std::{
        fs,
        path::{Path, PathBuf},
    };

    use super::{extract_dro, pack_dro, parse_control, read_dro_manifest};

    fn temporary_directory(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "dpm-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock is after Unix epoch")
                .as_nanos()
        ))
    }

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

    #[tokio::test]
    async fn packs_installs_and_removes_a_native_package() {
        let root = temporary_directory("dro-roundtrip");
        let source = root.join("source");
        let package_path = root.join("native-demo-1.0-x86_64.dro");
        let destination = root.join("installed");
        fs::create_dir_all(source.join("data/usr/share/native-demo"))
            .expect("create package data directory");
        fs::write(
            source.join("manifest.json"),
            r#"{"name":"native-demo","version":"1.0","arch":"x86_64","description":"Native test package","depends":[]}"#,
        )
        .expect("write package manifest");
        fs::write(
            source.join("data/usr/share/native-demo/hello.txt"),
            "hello from .dro",
        )
        .expect("write package payload");

        pack_dro(&source, Some(&package_path)).expect("pack native package");
        let manifest = read_dro_manifest(&package_path).expect("read native package manifest");
        let files = extract_dro(&package_path, &destination).expect("extract native package");

        assert_eq!(manifest.name, "native-demo");
        assert_eq!(manifest.arch, "x86_64");
        assert_eq!(
            fs::read_to_string(destination.join("usr/share/native-demo/hello.txt"))
                .expect("read installed payload"),
            "hello from .dro"
        );
        assert_eq!(files.len(), 1);
        assert!(Path::new(&files[0]).ends_with("usr/share/native-demo/hello.txt"));
        let recorded_files: Vec<_> = files
            .iter()
            .map(|file| {
                let relative = Path::new(file)
                    .strip_prefix(&destination)
                    .expect("extracted path is inside destination");
                format!("/{}", relative.to_string_lossy().replace('\\', "/"))
            })
            .collect();
        let package_name = manifest.name.clone();
        let mut installed = std::collections::HashMap::from([(
            package_name.clone(),
            crate::state::InstalledPackage {
                name: package_name.clone(),
                version: manifest.version,
                files: recorded_files,
                architecture: manifest.arch,
                size: 0,
                installed_size: 0,
                depends: manifest.depends,
                sha256: String::new(),
                description: manifest.description,
            },
        )]);
        let removed = crate::state::remove_package_files(
            &[package_name.clone()],
            &mut installed,
            &destination,
        )
        .await
        .expect("remove installed native package");

        assert_eq!(removed, 1);
        assert!(!destination.join("usr/share/native-demo/hello.txt").exists());
        fs::remove_dir_all(&root).expect("remove test directory");
    }

    #[test]
    fn rejects_native_manifests_without_required_data() {
        let root = temporary_directory("dro-invalid");
        fs::create_dir_all(&root).expect("create source directory");
        fs::write(
            root.join("manifest.json"),
            r#"{"name":"demo","version":"1","arch":"x86_64","description":"","depends":[]}"#,
        )
        .expect("write package manifest");

        assert!(pack_dro(&root, Some(&root.join("invalid.dro"))).is_err());
        fs::remove_dir_all(&root).expect("remove test directory");
    }
}
