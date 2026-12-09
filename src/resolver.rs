use std::collections::{HashMap, HashSet};

use anyhow::{Context, Result};

use crate::{index::PackageMeta, state::InstalledPackage};

pub fn resolve_dependencies(
    targets: &[String],
    index: &HashMap<String, PackageMeta>,
    installed: &HashMap<String, InstalledPackage>,
) -> Result<Vec<PackageMeta>> {
    let mut visited = HashSet::new();
    let mut ordered = Vec::new();

    for target in targets {
        visit(target, index, installed, &mut visited, &mut ordered)?;
    }

    Ok(ordered)
}

fn visit(
    name: &str,
    index: &HashMap<String, PackageMeta>,
    installed: &HashMap<String, InstalledPackage>,
    visited: &mut HashSet<String>,
    ordered: &mut Vec<PackageMeta>,
) -> Result<()> {
    if installed.contains_key(name) || !visited.insert(name.to_owned()) {
        return Ok(());
    }

    let package = index
        .get(name)
        .with_context(|| format!("package {name} was not found in the index"))?;
    for dependency in &package.depends {
        let alternatives = dependency_names(dependency);
        let dependency_name = alternatives
            .iter()
            .find(|candidate| installed.contains_key(**candidate))
            .or_else(|| {
                alternatives
                    .iter()
                    .find(|candidate| index.contains_key(**candidate))
            })
            .or_else(|| alternatives.first());
        if let Some(dependency_name) = dependency_name {
            visit(dependency_name, index, installed, visited, ordered)?;
        }
    }

    ordered.push(package.clone());
    Ok(())
}

pub fn dependency_names(dependency: &str) -> Vec<&str> {
    dependency
        .split('|')
        .filter_map(dependency_name_part)
        .collect()
}

fn dependency_name_part(dependency: &str) -> Option<&str> {
    let name = dependency
        .split(['(', '[', '<'])
        .next()?
        .trim()
        .split(':')
        .next()?
        .trim();
    (!name.is_empty()).then_some(name)
}

pub fn compare_debian_versions(left: &str, right: &str) -> std::cmp::Ordering {
    let (left_epoch, left_version) = split_epoch(left);
    let (right_epoch, right_version) = split_epoch(right);
    compare_numeric_strings(left_epoch, right_epoch).then_with(|| {
        let (left_upstream, left_revision) = split_revision(left_version);
        let (right_upstream, right_revision) = split_revision(right_version);
        verrevcmp(left_upstream, right_upstream)
            .then_with(|| verrevcmp(left_revision, right_revision))
    })
}

fn split_epoch(version: &str) -> (&str, &str) {
    match version.split_once(':') {
        Some((epoch, rest)) if epoch.bytes().all(|byte| byte.is_ascii_digit()) => (epoch, rest),
        _ => ("0", version),
    }
}

fn split_revision(version: &str) -> (&str, &str) {
    version.rsplit_once('-').unwrap_or((version, "0"))
}

fn compare_numeric_strings(left: &str, right: &str) -> std::cmp::Ordering {
    let left = left.trim_start_matches('0');
    let right = right.trim_start_matches('0');
    left.len().cmp(&right.len()).then_with(|| left.cmp(right))
}

fn verrevcmp(left: &str, right: &str) -> std::cmp::Ordering {
    let left = left.as_bytes();
    let right = right.as_bytes();
    let (mut left_index, mut right_index) = (0, 0);

    while left_index < left.len() || right_index < right.len() {
        while (left_index < left.len() && !left[left_index].is_ascii_digit())
            || (right_index < right.len() && !right[right_index].is_ascii_digit())
        {
            let left_char = left.get(left_index).copied().unwrap_or_default();
            let right_char = right.get(right_index).copied().unwrap_or_default();
            let order = order_char(left_char).cmp(&order_char(right_char));
            if order != std::cmp::Ordering::Equal {
                return order;
            }
            if left_index < left.len() {
                left_index += 1;
            }
            if right_index < right.len() {
                right_index += 1;
            }
        }

        while left.get(left_index) == Some(&b'0') {
            left_index += 1;
        }
        while right.get(right_index) == Some(&b'0') {
            right_index += 1;
        }

        let left_start = left_index;
        let right_start = right_index;
        while left
            .get(left_index)
            .is_some_and(|byte| byte.is_ascii_digit())
        {
            left_index += 1;
        }
        while right
            .get(right_index)
            .is_some_and(|byte| byte.is_ascii_digit())
        {
            right_index += 1;
        }
        let left_digits = &left[left_start..left_index];
        let right_digits = &right[right_start..right_index];
        let number_order = left_digits
            .len()
            .cmp(&right_digits.len())
            .then_with(|| left_digits.cmp(right_digits));
        if number_order != std::cmp::Ordering::Equal {
            return number_order;
        }
    }

    std::cmp::Ordering::Equal
}

fn order_char(byte: u8) -> i32 {
    match byte {
        b'~' => -1,
        0 => 0,
        byte if byte.is_ascii_digit() => 0,
        byte if byte.is_ascii_alphabetic() => i32::from(byte),
        byte => i32::from(byte) + 256,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::{compare_debian_versions, resolve_dependencies};
    use crate::{index::PackageMeta, state::InstalledPackage};

    fn package(name: &str, depends: &[&str]) -> PackageMeta {
        PackageMeta {
            name: name.to_owned(),
            version: "1".to_owned(),
            mirror: String::new(),
            filename: String::new(),
            sha256: String::new(),
            size: 0,
            architecture: "amd64".to_owned(),
            installed_size: 0,
            depends: depends
                .iter()
                .map(|dependency| (*dependency).to_owned())
                .collect(),
            description: String::new(),
        }
    }

    #[test]
    fn resolves_first_alternative_in_dependency_order_and_skips_installed() {
        let index = HashMap::from([
            ("app".to_owned(), package("app", &["base (>= 1) | other"])),
            ("base".to_owned(), package("base", &["shared"])),
            ("other".to_owned(), package("other", &[])),
            ("shared".to_owned(), package("shared", &[])),
        ]);
        let installed = HashMap::from([(
            "shared".to_owned(),
            InstalledPackage {
                name: "shared".to_owned(),
                version: "1".to_owned(),
                files: Vec::new(),
                architecture: "amd64".to_owned(),
                size: 0,
                installed_size: 0,
                depends: Vec::new(),
                sha256: String::new(),
                description: String::new(),
            },
        )]);

        let resolved = resolve_dependencies(&["app".to_owned()], &index, &installed)
            .expect("dependencies resolve");
        let names: Vec<_> = resolved
            .iter()
            .map(|package| package.name.as_str())
            .collect();

        assert_eq!(names, ["base", "app"]);
    }

    #[test]
    fn resolves_an_available_alternative_when_the_first_is_missing() {
        let index = HashMap::from([
            ("app".to_owned(), package("app", &["missing | present"])),
            ("present".to_owned(), package("present", &[])),
        ]);
        let resolved = resolve_dependencies(&["app".to_owned()], &index, &HashMap::new())
            .expect("an available alternative resolves");

        assert_eq!(
            resolved
                .iter()
                .map(|package| package.name.as_str())
                .collect::<Vec<_>>(),
            ["present", "app"]
        );
    }

    #[test]
    fn cycles_do_not_duplicate_packages() {
        let index = HashMap::from([
            ("first".to_owned(), package("first", &["second"])),
            ("second".to_owned(), package("second", &["first"])),
        ]);
        let resolved = resolve_dependencies(&["first".to_owned()], &index, &HashMap::new())
            .expect("cyclic dependencies resolve");
        let names: Vec<_> = resolved
            .iter()
            .map(|package| package.name.as_str())
            .collect();

        assert_eq!(names, ["second", "first"]);
    }

    #[test]
    fn compares_debian_versions_with_epochs_revisions_and_tildes() {
        assert!(compare_debian_versions("1:1.0", "9.0").is_gt());
        assert!(compare_debian_versions("2.0~rc1", "2.0").is_lt());
        assert!(compare_debian_versions("1.0-2", "1.0-1").is_gt());
        assert_eq!(
            compare_debian_versions("1.02", "1.2"),
            std::cmp::Ordering::Equal
        );
    }
}
