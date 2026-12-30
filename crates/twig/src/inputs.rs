//! Template files under the loaded roots.

use std::{
    collections::BTreeSet,
    ffi::OsStr,
    fs,
    path::{Component, Path, PathBuf},
};

use symgraph_graph::{Gap, TemplateRoot};

use crate::gap;

#[derive(Default)]
pub(crate) struct Inputs {
    /// Canonical paths, so a file under several roots appears once.
    pub templates: BTreeSet<PathBuf>,
    pub gaps: Vec<Gap>,
}

pub(crate) fn discover(project: &Path, roots: &[TemplateRoot], vendor: &[&Path]) -> Inputs {
    let mut inputs = Inputs::default();
    let mut discovery = Discovery {
        project,
        vendor,
        templates: &mut inputs.templates,
        directories: BTreeSet::new(),
    };
    let mut paths = BTreeSet::new();
    // A path can belong to several namespaces.
    for root in roots.iter().filter(|root| paths.insert(&root.path)) {
        let mut unread = BTreeSet::new();
        discovery.collect(&project.join(&root.path), true, &mut unread);
        inputs.gaps.extend(
            unread
                .into_iter()
                .map(|reason| gap(reason, root.locator.clone())),
        );
    }
    inputs
}

struct Discovery<'a> {
    project: &'a Path,
    vendor: &'a [&'a Path],
    templates: &'a mut BTreeSet<PathBuf>,
    directories: BTreeSet<PathBuf>,
}

impl Discovery<'_> {
    /// Collects templates and records why a part of the root stays unread.
    fn collect(&mut self, path: &Path, root: bool, unread: &mut BTreeSet<&'static str>) {
        // A link inside the vendor tree can lead back into the project.
        if self.in_vendor(&normalized(path)) {
            return;
        }
        let template = path.extension() == Some(OsStr::new("twig"));
        let Ok(path) = path.canonicalize() else {
            if root || template {
                unread.insert("twig_root_unavailable");
            }
            return;
        };
        if self.in_vendor(&path) {
            return;
        }
        let directory = path.is_dir();
        if !directory && !template && !root {
            return;
        }
        if !path.starts_with(self.project) {
            unread.insert("twig_root_outside_project");
        } else if directory {
            if !self.directories.insert(path.clone()) {
                return;
            }
            let Ok(entries) = fs::read_dir(&path) else {
                unread.insert("twig_root_unavailable");
                return;
            };
            for entry in entries {
                match entry {
                    Ok(entry) => self.collect(&entry.path(), false, unread),
                    Err(_) => {
                        unread.insert("twig_root_unavailable");
                    }
                }
            }
        } else if root {
            unread.insert("twig_root_unavailable");
        } else {
            self.templates.insert(path);
        }
    }

    fn in_vendor(&self, path: &Path) -> bool {
        is_below(self.vendor, path)
    }
}

pub(crate) fn is_below(directories: &[impl AsRef<Path>], path: &Path) -> bool {
    directories
        .iter()
        .any(|directory| path.starts_with(directory))
}

/// Resolves `..` without following links.
pub(crate) fn normalized(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::ParentDir => {
                normalized.pop();
            }
            component => normalized.push(component),
        }
    }
    normalized
}
