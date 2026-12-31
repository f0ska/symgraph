//! Template names in YAML and XML configuration, and the files that this configuration names.

mod xml;
mod yaml;

use std::{
    collections::BTreeSet,
    fs,
    path::{Component, Path, PathBuf},
};

use symgraph_graph::{Evidence, Locator, NameOrigin, NamePart, NameText, TemplateName, Undecided};

use crate::inputs::is_below;

const PROJECT_DIRECTORY: &str = "%kernel.project_dir%";
const EXTENSIONS: [&str; 3] = ["yaml", "yml", "xml"];

/// Where the configuration of a project lies. Every path is canonical.
pub struct Configuration<'a> {
    pub root: &'a Path,
    /// Directories whose configuration is read as a whole.
    pub directories: &'a [PathBuf],
    /// The directories of the Composer dependencies, which are not read.
    pub vendor: &'a [PathBuf],
    /// PHP outside `directories` that is read for template names elsewhere.
    pub php_files: &'a BTreeSet<PathBuf>,
    /// The Composer roots that hold `php_files`.
    pub php_roots: &'a BTreeSet<PathBuf>,
}

/// A string of a file with the offset where it starts.
type Text = (usize, String);

/// The strings of a file outside comments, in their order.
#[derive(Default)]
struct Strings {
    texts: Vec<Text>,
    /// The offset of a string, comment or tag that has no end. The rest of the file is unread.
    unclosed: Option<usize>,
}

/// Reads the template names in YAML and XML configuration of every environment.
pub fn extract_configuration(configuration: &Configuration<'_>) -> Evidence {
    let mut evidence = Evidence::default();
    let mut pending = Vec::new();
    let mut listed = BTreeSet::new();
    for directory in configuration.directories {
        configuration.list(directory, &mut pending, &mut listed, &mut evidence);
    }
    let mut read = BTreeSet::new();
    while let Some(path) = pending.pop() {
        if read.insert(path.clone()) {
            configuration.read_file(&path, &mut pending, &mut evidence);
        }
    }
    evidence
}

impl Configuration<'_> {
    fn list(
        &self,
        directory: &Path,
        files: &mut Vec<PathBuf>,
        listed: &mut BTreeSet<PathBuf>,
        evidence: &mut Evidence,
    ) {
        if !listed.insert(directory.to_path_buf()) {
            return;
        }
        let Ok(entries) = fs::read_dir(directory) else {
            self.undecided("configuration_directory_unreadable", directory, 1, evidence);
            return;
        };
        for entry in entries.flatten() {
            let Some(path) = self.project_path(&entry.path()) else {
                continue;
            };
            if path.is_dir() {
                self.list(&path, files, listed, evidence);
            } else if has_extension(&path, &EXTENSIONS) {
                files.push(path);
            }
        }
    }

    /// The canonical path when it exists in the project outside the vendor directory.
    fn project_path(&self, path: &Path) -> Option<PathBuf> {
        let path = path.canonicalize().ok()?;
        (path.starts_with(self.root) && !is_below(self.vendor, &path)).then_some(path)
    }

    fn read_file(&self, path: &Path, pending: &mut Vec<PathBuf>, evidence: &mut Evidence) {
        let Ok(source) = fs::read(path) else {
            self.undecided("configuration_file_unreadable", path, 1, evidence);
            return;
        };
        let source = String::from_utf8_lossy(&source);
        let strings = if has_extension(path, &["xml"]) {
            xml::strings(&source)
        } else {
            yaml::strings(&source)
        };
        let mut line = 1;
        let mut counted = 0;
        let mut line_at = |offset: usize| {
            line += source[counted..offset].matches('\n').count() as u32;
            counted = offset;
            line
        };
        let directory = path.parent().unwrap_or(self.root);
        for (offset, text) in strings.texts {
            let line = line_at(offset);
            match self.named(directory, &text) {
                Named::File(path) => pending.push(path),
                Named::Unread => {
                    self.undecided("configuration_import_unread", path, line, evidence);
                }
                Named::Nothing => {}
            }
            let text = NameText::of_configuration([NamePart::Literal(text)]);
            if text.ends_in_twig() {
                evidence.template_names.insert(TemplateName {
                    text,
                    locator: self.locator(path, line),
                    loading_site: false,
                    exact: true,
                    origin: NameOrigin::Place,
                });
            }
        }
        if let Some(offset) = strings.unclosed {
            let line = line_at(offset);
            self.undecided("configuration_syntax_error", path, line, evidence);
        }
    }

    fn named(&self, directory: &Path, text: &str) -> Named {
        let Some((_, extensions)) = text.rsplit_once('.') else {
            return Named::Nothing;
        };
        let extensions: Vec<_> = extensions
            .trim_end_matches('}')
            .trim_start_matches('{')
            .split(',')
            .collect();
        let has = |wanted: &[&str]| {
            extensions
                .iter()
                .any(|extension| is_one_of(extension, wanted))
        };
        let is_own = has(&EXTENSIONS);
        if !is_own && !has(&["php"]) {
            return Named::Nothing;
        }
        let path = match text.strip_prefix(PROJECT_DIRECTORY) {
            Some(rest) => self.root.join(rest.trim_start_matches('/')),
            None => directory.join(text),
        };
        let is_pattern = |text: &str| text.contains(['*', '?', '[', '{']);
        if is_pattern(text) {
            let known: PathBuf = path
                .strip_prefix(self.root)
                .unwrap_or(&path)
                .components()
                .take_while(|component| {
                    !matches!(component, Component::Normal(name)
                        if is_pattern(&name.to_string_lossy()))
                })
                .collect();
            return match self.project_path(&self.root.join(known)) {
                Some(path)
                    if !is_below(self.directories, &path)
                        && (is_own
                            || !self.php_roots.iter().any(|root| path.starts_with(root))) =>
                {
                    Named::Unread
                }
                _ => Named::Nothing,
            };
        }
        match self.project_path(&path) {
            Some(path) if !path.is_file() => Named::Nothing,
            Some(path) if is_own => Named::File(path),
            Some(path) if !is_below(self.directories, &path) && !self.php_files.contains(&path) => {
                Named::Unread
            }
            _ => Named::Nothing,
        }
    }

    fn locator(&self, path: &Path, line: u32) -> Locator {
        let path = path.strip_prefix(self.root).unwrap_or(path);
        Locator::Config {
            path: path.to_string_lossy().into_owned(),
            line,
        }
    }

    fn undecided(&self, reason: &'static str, path: &Path, line: u32, evidence: &mut Evidence) {
        evidence.undecided_template_names.insert(Undecided {
            reason,
            locator: Some(self.locator(path, line)),
            source: None,
        });
    }
}

enum Named {
    File(PathBuf),
    /// A PHP file that is read nowhere, or a file pattern outside the directories that are read.
    Unread,
    Nothing,
}

fn has_extension(path: &Path, wanted: &[&str]) -> bool {
    path.extension()
        .is_some_and(|extension| is_one_of(&extension.to_string_lossy(), wanted))
}

fn is_one_of(extension: &str, wanted: &[&str]) -> bool {
    wanted
        .iter()
        .any(|wanted| extension.eq_ignore_ascii_case(wanted))
}
