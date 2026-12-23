use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde_json::Value;
use symgraph_graph::{Coverage, Gap, Locator};

pub(crate) struct Inputs {
    pub application: BTreeSet<PathBuf>,
    pub vendor: BTreeSet<PathBuf>,
    pub manifest: Value,
    /// Gaps that can leave application PHP outside `application`.
    pub application_gaps: Vec<Gap>,
    /// PHP of the root package's `autoload-dev` paths that is not in `application`.
    pub development: BTreeSet<PathBuf>,
    pub development_gaps: Vec<Gap>,
}

/// Finds the PHP of the project. The `development` inputs stay empty unless requested.
pub(crate) fn discover(
    root: &Path,
    with_development: bool,
    coverage: &mut Coverage,
) -> io::Result<Inputs> {
    let mut vendor = BTreeSet::new();
    let manifest = json(&root.join("composer.json")).unwrap_or(Value::Null);
    if manifest.is_null() {
        missing(coverage, "composer_manifest_unavailable");
    }
    let mut application_gaps = coverage.gaps.clone();
    let mut packages_roots = BTreeSet::new();
    let vendor_exclusions = vendor_directories(root, &manifest);
    let canonical_vendor = vendor_exclusions[0].canonicalize().ok();
    let vendor_root = canonical_vendor.filter(|path| path.starts_with(root) && path.is_dir());
    if let Some(vendor_root) = &vendor_root {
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
                    packages_roots.insert(path);
                } else {
                    missing(coverage, "composer_package_unavailable");
                }
            }
        } else {
            missing(coverage, "composer_installed_metadata_unavailable");
            collect(vendor_root, &mut vendor)?;
        }
    } else {
        missing(coverage, "composer_vendor_root_unavailable");
    }
    let discovery = ApplicationDiscovery {
        project: root,
        vendor: &vendor_exclusions,
        packages: &packages_roots,
    };
    let first_root_gap = coverage.gaps.len();
    let application = discovery.collect_application(&manifest, coverage)?;
    application_gaps.extend_from_slice(&coverage.gaps[first_root_gap..]);
    vendor.retain(|path| !application.contains(path));
    let (mut development, development_gaps) = if with_development {
        discovery.collect_development(&manifest)
    } else {
        Default::default()
    };
    development.retain(|path| !application.contains(path) && !vendor.contains(path));
    if vendor_root.is_some() {
        coverage.counts.insert("vendor_files".into(), vendor.len());
    }
    coverage
        .counts
        .insert("application_files".into(), application.len());
    Ok(Inputs {
        application,
        vendor,
        manifest,
        application_gaps,
        development,
        development_gaps,
    })
}

/// The configured vendor directory, followed by its canonical path when it exists.
fn vendor_directories(root: &Path, manifest: &Value) -> Vec<PathBuf> {
    let directory = manifest
        .pointer("/config/vendor-dir")
        .and_then(Value::as_str)
        .unwrap_or("vendor");
    let configured = root.join(directory);
    let canonical = configured.canonicalize().ok();
    std::iter::once(configured).chain(canonical).collect()
}

/// The paths that hold Composer dependencies of the project at the canonical `root`.
/// A path under any of them is outside the application.
pub fn vendor_paths(root: &Path) -> Vec<PathBuf> {
    vendor_directories(
        root,
        &json(&root.join("composer.json")).unwrap_or(Value::Null),
    )
}

fn collect_package(
    package: &Path,
    metadata: &Value,
    files: &mut BTreeSet<PathBuf>,
) -> io::Result<()> {
    let Some(autoload) = metadata.get("autoload").and_then(Value::as_object) else {
        return collect(package, files);
    };
    let paths = autoload_paths(autoload).filter_map(|(_, value)| value?.as_str());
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mapping {
    Psr,
    Classmap,
    Files,
}

fn autoload_paths(
    autoload: &serde_json::Map<String, Value>,
) -> impl Iterator<Item = (Mapping, Option<&Value>)> {
    autoload.iter().flat_map(|(kind, value)| {
        let (mapping, entries) = match kind.as_str() {
            "psr-0" | "psr-4" => (
                Mapping::Psr,
                value.as_object().map_or_else(
                    || vec![None],
                    |prefixes| prefixes.values().map(Some).collect(),
                ),
            ),
            "classmap" => (Mapping::Classmap, vec![Some(value)]),
            "files" => (Mapping::Files, vec![Some(value)]),
            _ => (Mapping::Psr, Vec::new()),
        };
        entries.into_iter().flat_map(move |value| {
            if let Some(paths) = value.and_then(Value::as_array) {
                paths.iter().map(Some).collect::<Vec<_>>()
            } else {
                vec![value]
            }
            .into_iter()
            .map(move |path| (mapping, path))
        })
    })
}

#[derive(Default)]
struct Collected {
    files: BTreeSet<PathBuf>,
    roots: BTreeSet<PathBuf>,
    /// The directories skipped because they cannot be read. None makes them an error.
    unreadable: Option<BTreeSet<PathBuf>>,
}

struct ApplicationDiscovery<'a> {
    project: &'a Path,
    vendor: &'a [PathBuf],
    packages: &'a BTreeSet<PathBuf>,
}

impl ApplicationDiscovery<'_> {
    fn collect_application(
        &self,
        manifest: &Value,
        coverage: &mut Coverage,
    ) -> io::Result<BTreeSet<PathBuf>> {
        let mut collected = Collected::default();
        let mut mappings = manifest
            .get("autoload")
            .and_then(Value::as_object)
            .into_iter()
            .flat_map(autoload_paths)
            .peekable();
        if mappings.peek().is_none() {
            if let Some(path) = self.entry(self.project, OsStr::new("src"), 0)?
                && path.is_dir()
            {
                self.collect_root(&path, Mapping::Psr, false, &mut collected)?;
            } else {
                missing(coverage, "missing_src_root");
            }
        }

        for (mapping, value) in mappings {
            if !self.collect_mapping(mapping, value, &mut collected)? {
                missing(coverage, "composer_application_root_unavailable");
            }
        }

        coverage
            .roots
            .extend(collected.roots.into_iter().map(|path| {
                let relative = path
                    .strip_prefix(self.project)
                    .expect("application root is within project");
                if relative.as_os_str().is_empty() {
                    ".".into()
                } else {
                    relative.to_string_lossy().into_owned()
                }
            }));
        Ok(collected.files)
    }

    /// Reads what it can, because this code must not prevent the analysis of the application.
    fn collect_development(&self, manifest: &Value) -> (BTreeSet<PathBuf>, Vec<Gap>) {
        let mut collected = Collected {
            unreadable: Some(BTreeSet::new()),
            ..Collected::default()
        };
        let mut gaps = Vec::new();
        let mappings = manifest
            .get("autoload-dev")
            .and_then(Value::as_object)
            .into_iter()
            .flat_map(autoload_paths);
        for (mapping, value) in mappings {
            // Projects map test helpers of their dependencies here. They are not project code.
            let dependency = value
                .and_then(Value::as_str)
                .is_some_and(|path| self.in_vendor(&self.project.join(path)));
            if !dependency
                && !self
                    .collect_mapping(mapping, value, &mut collected)
                    .unwrap_or(false)
            {
                gaps.push(gap("composer_development_root_unavailable"));
            }
        }
        for path in collected.unreadable.into_iter().flatten() {
            gaps.push(unread("php_directory_unreadable", self.project, &path));
        }
        (collected.files, gaps)
    }

    /// Returns whether the mapping names a readable root inside the project.
    fn collect_mapping(
        &self,
        mapping: Mapping,
        value: Option<&Value>,
        collected: &mut Collected,
    ) -> io::Result<bool> {
        let mut accepted = false;
        if let Some(path) = value.and_then(Value::as_str) {
            let path = Path::new(path);
            let classmap_file = mapping == Mapping::Classmap && classmap_path(path);
            for target in self.resolve(path, mapping == Mapping::Classmap)? {
                accepted |= self.collect_root(&target, mapping, classmap_file, collected)?;
            }
        }
        Ok(accepted)
    }

    fn collect_root(
        &self,
        path: &Path,
        mapping: Mapping,
        classmap_file: bool,
        collected: &mut Collected,
    ) -> io::Result<bool> {
        let classmap = mapping == Mapping::Classmap;
        if mapping != Mapping::Files && path.is_dir() {
            self.collect_directory(
                path,
                path == self.project,
                classmap,
                collected,
                &mut BTreeSet::new(),
            )?;
        } else if path.is_file() && (mapping == Mapping::Files || classmap_file) {
            collected.files.insert(path.to_path_buf());
        } else {
            return Ok(false);
        }
        collected.roots.insert(path.to_path_buf());
        Ok(true)
    }

    fn collect_directory(
        &self,
        directory: &Path,
        exclude_packages: bool,
        classmap: bool,
        collected: &mut Collected,
        visited: &mut BTreeSet<PathBuf>,
    ) -> io::Result<()> {
        let result = self.read_directory(directory, exclude_packages, classmap, collected, visited);
        match (&result, &mut collected.unreadable) {
            (Err(_), Some(unreadable)) => {
                unreadable.insert(directory.to_path_buf());
                Ok(())
            }
            _ => result,
        }
    }

    fn read_directory(
        &self,
        directory: &Path,
        exclude_packages: bool,
        classmap: bool,
        collected: &mut Collected,
        visited: &mut BTreeSet<PathBuf>,
    ) -> io::Result<()> {
        if !visited.insert(directory.to_path_buf()) {
            return Ok(());
        }

        for entry in fs::read_dir(directory)? {
            let name = entry?.file_name();
            let logical_path = Path::new(&name);
            let eligible_file = php_path(logical_path) || classmap && classmap_path(logical_path);
            let Some(path) = self.entry(directory, &name, 0)? else {
                continue;
            };
            if exclude_packages
                && self
                    .packages
                    .iter()
                    .any(|package| path.starts_with(package))
            {
                continue;
            }
            if path.is_dir() {
                if !directory.starts_with(&path) {
                    self.collect_directory(&path, exclude_packages, classmap, collected, visited)?;
                }
            } else if eligible_file && path.is_file() {
                collected.files.insert(path);
            }
        }
        Ok(())
    }

    fn resolve(&self, path: &Path, wildcard: bool) -> io::Result<Vec<PathBuf>> {
        let Some(relative) = self.relative(path) else {
            return Ok(Vec::new());
        };
        let mut paths = vec![self.project.to_path_buf()];
        for part in relative.components() {
            let name = part.as_os_str();
            let mut next = Vec::new();
            for path in paths.into_iter().filter(|path| path.is_dir()) {
                if wildcard && name.as_encoded_bytes().contains(&b'*') {
                    for entry in fs::read_dir(&path)? {
                        let entry = entry?;
                        if matches_component(
                            name.as_encoded_bytes(),
                            entry.file_name().as_encoded_bytes(),
                        ) && let Some(target) = self.entry(&path, &entry.file_name(), 0)?
                            && target.is_dir()
                        {
                            next.push(target);
                        }
                    }
                } else if let Some(target) = self.entry(&path, name, 0)? {
                    next.push(target);
                }
            }
            paths = next;
        }
        paths.retain(|path| !self.in_vendor(path));
        Ok(paths)
    }

    fn relative<'a>(&self, path: &'a Path) -> Option<&'a Path> {
        if path.is_absolute() {
            path.strip_prefix(self.project).ok()
        } else {
            Some(path)
        }
    }

    fn in_vendor(&self, path: &Path) -> bool {
        self.vendor.iter().any(|root| path.starts_with(root))
    }

    // Check each intermediate path before following symlinks, including paths
    // through vendor symlinks that ultimately point back into the project.
    fn entry(&self, base: &Path, name: &OsStr, links: usize) -> io::Result<Option<PathBuf>> {
        let path = if name == "." {
            base.to_path_buf()
        } else if name == ".." {
            base.parent().unwrap_or(base).to_path_buf()
        } else {
            base.join(name)
        };
        if !path.starts_with(self.project) || self.in_vendor(&path) || links >= 40 {
            return Ok(None);
        }
        let metadata = match fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound
                        | io::ErrorKind::NotADirectory
                        | io::ErrorKind::InvalidInput
                ) =>
            {
                return Ok(None);
            }
            Err(error) => return Err(error),
        };
        if !metadata.is_symlink() {
            return Ok(Some(path));
        }
        let target = fs::read_link(&path)?;
        let Some(relative) = self.relative(&target) else {
            return Ok(None);
        };
        let mut resolved = if target.is_absolute() {
            self.project.to_path_buf()
        } else {
            base.to_path_buf()
        };
        for part in relative.components() {
            if !resolved.is_dir() {
                return Ok(None);
            }
            let Some(next) = self.entry(&resolved, part.as_os_str(), links + 1)? else {
                return Ok(None);
            };
            resolved = next;
        }
        Ok(Some(resolved))
    }
}

fn matches_component(pattern: &[u8], name: &[u8]) -> bool {
    let mut parts = pattern.split(|byte| *byte == b'*');
    let prefix = parts.next().unwrap_or_default();
    let Some(suffix) = parts.next_back() else {
        return pattern == name;
    };
    let Some(mut middle) = name
        .strip_prefix(prefix)
        .and_then(|name| name.strip_suffix(suffix))
    else {
        return false;
    };
    for part in parts.filter(|part| !part.is_empty()) {
        let Some(offset) = middle.windows(part.len()).position(|window| window == part) else {
            return false;
        };
        middle = &middle[offset + part.len()..];
    }
    true
}

fn classmap_path(path: &Path) -> bool {
    php_path(path)
        || path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("inc"))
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
    coverage.gaps.push(gap(reason));
}

/// The gap of a file or directory that could not be read.
pub(crate) fn unread(reason: &'static str, root: &Path, path: &Path) -> Gap {
    let path = path.strip_prefix(root).unwrap_or(path);
    Gap {
        locator: Some(Locator::Php {
            path: path.to_string_lossy().into_owned(),
            line: 1,
            start: 0,
            end: 0,
        }),
        ..gap(reason)
    }
}

fn gap(reason: &'static str) -> Gap {
    Gap {
        bus: None,
        reason,
        locator: None,
        owner: None,
        relation: None,
        target_kind: None,
        possible_targets: None,
    }
}
