use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde_json::Value;
use symgraph_graph::{Coverage, Gap};

pub(crate) struct Inputs {
    pub application: BTreeSet<PathBuf>,
    pub vendor: BTreeSet<PathBuf>,
    pub manifest: Value,
}

pub(crate) fn discover(root: &Path, coverage: &mut Coverage) -> io::Result<Inputs> {
    let mut application = BTreeSet::new();
    let mut vendor = BTreeSet::new();
    let source = root.join("src");
    if source.is_dir() {
        coverage.roots.push("src".into());
        collect(&source, &mut application)?;
    } else {
        missing(coverage, "missing_src_root");
    }

    let manifest = json(&root.join("composer.json")).unwrap_or(Value::Null);
    if manifest.is_null() {
        missing(coverage, "composer_manifest_unavailable");
    }
    let vendor_dir = manifest
        .pointer("/config/vendor-dir")
        .and_then(Value::as_str)
        .unwrap_or("vendor");
    let vendor_root = root.join(vendor_dir);
    if let Ok(vendor_root) = vendor_root.canonicalize()
        && vendor_root.starts_with(root)
        && vendor_root.is_dir()
    {
        let composer = vendor_root.join("composer");
        let metadata = json(&composer.join("installed.json")).unwrap_or(Value::Null);
        let packages = metadata
            .as_array()
            .or_else(|| metadata.get("packages")?.as_array());
        if let Some(packages) = packages {
            for package in packages {
                let path = package
                    .get("install-path")
                    .and_then(Value::as_str)
                    .map(|path| composer.join(path))
                    .or_else(|| {
                        package
                            .get("name")
                            .and_then(Value::as_str)
                            .map(|name| vendor_root.join(name))
                    });
                if let Some(path) = path
                    && let Ok(path) = path.canonicalize()
                    && path.starts_with(root)
                    && path.is_dir()
                {
                    collect_package(&path, package, &mut vendor)?;
                } else {
                    missing(coverage, "composer_package_unavailable");
                }
            }
        } else {
            missing(coverage, "composer_installed_metadata_unavailable");
            collect(&vendor_root, &mut vendor)?;
        }
        vendor.retain(|path| !application.contains(path));
        coverage.counts.insert("vendor_files".into(), vendor.len());
    } else {
        missing(coverage, "composer_vendor_root_unavailable");
    }
    coverage
        .counts
        .insert("application_files".into(), application.len());
    Ok(Inputs {
        application,
        vendor,
        manifest,
    })
}

fn collect_package(
    package: &Path,
    metadata: &Value,
    files: &mut BTreeSet<PathBuf>,
) -> io::Result<()> {
    let Some(autoload) = metadata.get("autoload").and_then(Value::as_object) else {
        return collect(package, files);
    };
    let paths = autoload
        .iter()
        .flat_map(|(kind, value)| match kind.as_str() {
            "psr-0" | "psr-4" => value
                .as_object()
                .into_iter()
                .flat_map(|prefixes| prefixes.values())
                .collect::<Vec<_>>(),
            "classmap" | "files" => vec![value],
            _ => Vec::new(),
        })
        .flat_map(|value| {
            if let Some(paths) = value.as_array() {
                paths.iter().filter_map(Value::as_str).collect::<Vec<_>>()
            } else {
                value.as_str().into_iter().collect()
            }
        });
    for path in paths {
        if let Ok(path) = package.join(path).canonicalize()
            && path.starts_with(package)
        {
            if path.is_dir() {
                collect(&path, files)?;
            } else if php_path(&path) {
                files.insert(path);
            }
        }
    }
    Ok(())
}

fn json(path: &Path) -> Option<Value> {
    serde_json::from_slice(&fs::read(path).ok()?).ok()
}

fn collect(root: &Path, files: &mut BTreeSet<PathBuf>) -> io::Result<()> {
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let path = entry.path();
        if kind.is_dir() {
            collect(&path, files)?;
        } else if kind.is_file() && php_path(&path) {
            files.insert(path);
        }
    }
    Ok(())
}

fn php_path(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("php"))
}

fn missing(coverage: &mut Coverage, reason: &'static str) {
    coverage.gaps.push(Gap {
        bus: None,
        reason,
        locator: None,
        owner: None,
        relation: None,
        target_kind: None,
        possible_targets: None,
    });
}
