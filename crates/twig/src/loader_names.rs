//! The names under which the Twig filesystem loader opens each template file.

use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsStr,
    fs,
    path::{Path, PathBuf},
};

use symgraph_graph::{NamePart, NameText, TemplateRoot};

use crate::inputs::{is_below, normalized};

#[derive(Default)]
pub(crate) struct LoaderNames {
    /// By canonical path. Files outside `templates` have no entry.
    pub templates: BTreeMap<PathBuf, FileNames>,
    /// The names of all other files.
    pub others: BTreeSet<String>,
    /// The vendor templates by canonical path.
    pub vendor: BTreeMap<PathBuf, VendorFile>,
}

pub(crate) struct VendorFile {
    /// The path that leads to the file in the first root that holds it.
    pub path: PathBuf,
    /// Empty when other files have every name of this one.
    pub names: BTreeSet<String>,
}

#[derive(Default)]
pub(crate) struct FileNames {
    pub names: BTreeSet<String>,
    /// The canonical path of a vendor template that follows this file under one of the names.
    pub replaces: Option<PathBuf>,
}

/// `templates` holds the canonical paths of the project templates. A part of a root that cannot
/// be read has no names.
pub(crate) fn read(
    project: &Path,
    roots: &[TemplateRoot],
    vendor: &[&Path],
    templates: &BTreeSet<PathBuf>,
) -> LoaderNames {
    let mut found = LoaderNames::default();
    let mut listings = BTreeMap::new();
    // The first root that holds a name decides its file.
    let mut owners = BTreeMap::new();
    for root in roots {
        let logical = normalized(&project.join(&root.path));
        let files = listings
            .entry(&root.path)
            .or_insert_with(|| Listing::of(&project.join(&root.path), templates));
        // Without its namespace, a path that starts with `@` would name another one.
        let namespace = root.namespace.as_deref().unwrap_or("__main__");
        for (relative, file) in files {
            let is_template = templates.contains(file);
            let path = logical.join(&relative);
            let is_vendor = !is_template && (is_below(vendor, &path) || is_below(vendor, file));
            if is_vendor {
                let entry = found.vendor.entry(file.clone());
                entry.or_insert(VendorFile {
                    path,
                    names: BTreeSet::new(),
                });
            }
            let name = NameText::new([NamePart::Literal(format!("@{namespace}/{relative}"))]);
            let name = name.complete().expect("a file name is known").to_owned();
            if let Some(owner) = owners.get(&name) {
                if is_vendor && let Some(owner) = found.templates.get_mut(owner) {
                    owner.replaces.get_or_insert_with(|| file.clone());
                }
                continue;
            }
            if is_template {
                let entry = found.templates.entry(file.clone()).or_default();
                entry.names.insert(name.clone());
            } else {
                found.others.insert(name.clone());
                if let Some(vendor) = found.vendor.get_mut(file) {
                    vendor.names.insert(name.clone());
                }
            }
            owners.insert(name, file.clone());
        }
    }
    found
}

/// The template files below one root, each with its path below the root and its canonical path.
struct Listing<'a> {
    templates: &'a BTreeSet<PathBuf>,
    files: Vec<(String, PathBuf)>,
    /// The canonical directories on the current path.
    directories: Vec<PathBuf>,
}

impl<'a> Listing<'a> {
    fn of(root: &Path, templates: &'a BTreeSet<PathBuf>) -> Vec<(String, PathBuf)> {
        let mut listing = Self {
            templates,
            files: Vec::new(),
            directories: Vec::new(),
        };
        if let Ok(root) = root.canonicalize() {
            listing.directory(root, "", false);
        }
        listing.files
    }

    /// `returned` is set after a link back to a directory on the path. A second one would only
    /// repeat the names.
    fn directory(&mut self, directory: PathBuf, relative: &str, returned: bool) {
        let mut entries: Vec<_> = fs::read_dir(&directory)
            .into_iter()
            .flatten()
            .flatten()
            .collect();
        entries.sort_by_key(fs::DirEntry::file_name);
        self.directories.push(directory);
        for entry in entries {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let (path, is_directory) = if kind.is_symlink() {
                let Ok(path) = entry.path().canonicalize() else {
                    continue;
                };
                let is_directory = path.is_dir();
                (path, is_directory)
            } else {
                (entry.path(), kind.is_dir())
            };
            let name = entry.file_name();
            let relative = format!("{relative}{}", name.to_string_lossy());
            if is_directory {
                let returns = kind.is_symlink() && self.directories.contains(&path);
                if !(returns && returned) {
                    self.directory(path, &format!("{relative}/"), returned || returns);
                }
            } else if self.templates.contains(&path)
                || [Path::new(&name), &path]
                    .iter()
                    .any(|path| path.extension() == Some(OsStr::new("twig")))
            {
                self.files.push((relative, path));
            }
        }
        self.directories.pop();
    }
}
