//! Template names in PHP configuration, and the files that this configuration names.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Component, Path, PathBuf};

use mago_allocator::LocalArena;
use mago_database::file::{File, FileType};
use mago_names::resolver::NameResolver;
use mago_span::{HasSpan, Span};
use mago_syntax::{cst::*, parser::parse_file, walker::MutWalker};
use symgraph_graph::{Gap, Undecided};

use super::{Origin, TemplateNames};
use crate::{SourceLocation, arguments::literal, inputs, parse_error};

const PROJECT_DIRECTORY: &str = "%kernel.project_dir%";

pub(crate) struct Configuration<'a> {
    pub(crate) root: &'a Path,
    /// Canonical directories whose configuration is read as a whole.
    pub(crate) directories: &'a [PathBuf],
    pub(crate) vendor: &'a [PathBuf],
    /// Files whose names are read with Mago's types. Here only the files that they name count.
    pub(crate) analyzed: &'a [&'a BTreeSet<PathBuf>],
    /// The canonical Composer roots that hold the analyzed files.
    pub(crate) analyzed_roots: &'a BTreeSet<PathBuf>,
}

impl Configuration<'_> {
    pub(crate) fn read(&self, names: &mut TemplateNames) {
        names.configuration = self
            .directories
            .iter()
            .filter_map(|directory| directory.strip_prefix(self.root).ok())
            .map(Path::to_path_buf)
            .collect();
        let mut pending = Vec::new();
        for directory in self.directories {
            self.list(directory, &mut pending, &mut BTreeSet::new(), names);
        }
        let mut read = BTreeSet::new();
        while let Some(path) = pending.pop() {
            if read.insert(path.clone()) {
                self.read_file(&path, &mut pending, names);
            }
        }
    }

    fn list(
        &self,
        directory: &Path,
        files: &mut Vec<PathBuf>,
        visited: &mut BTreeSet<PathBuf>,
        names: &mut TemplateNames,
    ) {
        if !visited.insert(directory.to_path_buf()) {
            return;
        }
        let Ok(entries) = fs::read_dir(directory) else {
            let gap = inputs::unread("php_directory_unreadable", self.root, directory);
            names.undecided.insert(undecided(gap));
            return;
        };
        for entry in entries.flatten() {
            let Some(path) = self.project_path(&entry.path()) else {
                continue;
            };
            if path.is_dir() {
                self.list(&path, files, visited, names);
            } else if inputs::php_path(&path) {
                files.push(path);
            }
        }
    }

    /// The canonical path when it exists in the project outside the vendor directory.
    fn project_path(&self, path: &Path) -> Option<PathBuf> {
        let path = path.canonicalize().ok()?;
        let is_vendor = self.vendor.iter().any(|vendor| path.starts_with(vendor));
        (path.starts_with(self.root) && !is_vendor).then_some(path)
    }

    fn read_file(&self, path: &Path, pending: &mut Vec<PathBuf>, names: &mut TemplateNames) {
        let is_analyzed = self.analyzed.iter().any(|files| files.contains(path));
        let Ok(file) = File::read(self.root, path, FileType::Host) else {
            if !is_analyzed {
                let gap = inputs::unread("php_file_unreadable", self.root, path);
                names.undecided.insert(undecided(gap));
            }
            return;
        };
        let arena = LocalArena::new();
        let program = parse_file(&arena, &file);
        let location = SourceLocation::of(&file);
        if program.has_errors() {
            if !is_analyzed {
                names
                    .undecided
                    .insert(undecided(parse_error(location.path, &file)));
            }
            return;
        }
        if !is_analyzed {
            let resolved = NameResolver::new(&arena).resolve(program);
            names.read(program, &resolved, &location, None, Origin::Configuration);
        }
        let mut paths = Vec::new();
        NamedPaths.walk_program(program, &mut paths);
        let directory = path.parent().unwrap_or(self.root);
        for (span, named) in paths {
            match self.named(directory, &named) {
                Named::Php(path) => pending.push(path),
                Named::Unread => {
                    names.undecided.insert(Undecided {
                        reason: "configuration_import_unread",
                        locator: Some(location.span_locator(span)),
                        source: None,
                    });
                }
                Named::Nothing => {}
            }
        }
    }

    fn named(&self, directory: &Path, text: &str) -> Named {
        let (base, relative) = match text.strip_prefix(PROJECT_DIRECTORY) {
            Some(rest) => (self.root, rest.trim_start_matches('/')),
            None => (directory, text),
        };
        let Some((_, extension)) = text.rsplit_once('.') else {
            return Named::Nothing;
        };
        let extensions: Vec<_> = extension
            .trim_end_matches('}')
            .trim_start_matches('{')
            .split(',')
            .collect();
        let has = |wanted: &[&str]| {
            extensions.iter().any(|extension| {
                wanted
                    .iter()
                    .any(|name| extension.eq_ignore_ascii_case(name))
            })
        };
        let is_covered = |path: &Path| {
            self.directories
                .iter()
                .any(|directory| path.starts_with(directory))
        };
        let is_php = has(&["php"]);
        let is_other = has(&["yaml", "yml", "xml"]);
        if !is_php && !is_other {
            return Named::Nothing;
        }
        // The names in these files are read anyway.
        let is_analyzed = |path: &Path| {
            !is_other
                && self
                    .analyzed_roots
                    .iter()
                    .any(|root| path.starts_with(root))
        };
        if relative.contains(['*', '?', '[', '{']) {
            let known: PathBuf = Path::new(relative)
                .components()
                .take_while(|component| {
                    !matches!(component, Component::Normal(name)
                        if name.to_string_lossy().contains(['*', '?', '[', '{']))
                })
                .collect();
            return match self.project_path(&base.join(known)) {
                Some(path) if !is_covered(&path) && !is_analyzed(&path) => Named::Unread,
                _ => Named::Nothing,
            };
        }
        match self.project_path(&base.join(relative)) {
            Some(path) if !path.is_file() => Named::Nothing,
            Some(path) if is_php => Named::Php(path),
            Some(path) if !is_covered(&path) => Named::Unread,
            _ => Named::Nothing,
        }
    }
}

enum Named {
    Php(PathBuf),
    /// A file of another format or a file pattern outside the directories that are read.
    Unread,
    Nothing,
}

fn undecided(gap: Gap) -> Undecided {
    Undecided {
        reason: gap.reason,
        locator: gap.locator,
        source: None,
    }
}

/// Collects the strings of a file. `__DIR__ . '/path'` counts as the relative path.
struct NamedPaths;

impl<'ast, 'arena> MutWalker<'ast, 'arena, Vec<(Span, String)>> for NamedPaths {
    fn walk_in_expression(
        &mut self,
        expression: &'ast Expression<'arena>,
        paths: &mut Vec<(Span, String)>,
    ) {
        if let Some(text) = literal(expression) {
            paths.push((expression.span(), text));
        } else if let Expression::Binary(binary) = expression
            && binary.operator.is_concatenation()
            && let Expression::MagicConstant(MagicConstant::Directory(_)) =
                binary.lhs.unparenthesized()
            && let Some(text) = literal(binary.rhs)
        {
            paths.push((expression.span(), text.trim_start_matches('/').to_owned()));
        }
    }
}
