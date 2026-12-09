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
        let dependency = dependency.trim();
        if dependency.is_empty() {
            continue;
        }

        let first_alternative = dependency.split('|').next().unwrap_or_default();
        let dependency_name = first_alternative
            .split('(')
            .next()
            .unwrap_or_default()
            .trim()
            .split(':')
            .next()
            .unwrap_or_default()
            .trim();
        if !dependency_name.is_empty() {
            visit(dependency_name, index, installed, visited, ordered)?;
        }
    }

    ordered.push(package.clone());
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::resolve_dependencies;
    use crate::{index::PackageMeta, state::InstalledPackage};

    fn package(name: &str, depends: &[&str]) -> PackageMeta {
        PackageMeta {
            name: name.to_owned(),
            version: "1".to_owned(),
            mirror: String::new(),
            filename: String::new(),
            sha256: String::new(),
            size: 0,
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
}
