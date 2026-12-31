//! The files that extraction can read and that changed after a build, as far as Git reports them.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::project;

/// The modification time and the size, or None for a file that does not exist.
type State = Option<(SystemTime, u64)>;

/// The changed and untracked files of an application, each with its state.
pub(super) struct ChangedFiles(BTreeMap<PathBuf, State>);

impl ChangedFiles {
    /// Returns None when Git fails.
    pub(super) fn read(root: &Path) -> Option<Self> {
        // The path of the application in the repository, which starts each path of the status.
        let prefix = git(root, &["rev-parse", "--show-prefix"])?;
        let prefix = OsStr::from_bytes(prefix.strip_suffix(b"\n")?);
        let status = git(
            root,
            &[
                "status",
                "--porcelain",
                "-z",
                "--no-renames",
                "--untracked-files=all",
                "--",
                ".",
            ],
        )?;
        let files = status
            .split(|byte| *byte == 0)
            // Two letters and a space precede each path.
            .filter_map(|entry| entry.get(3..))
            .filter_map(|path| Path::new(OsStr::from_bytes(path)).strip_prefix(prefix).ok())
            .filter(|path| can_be_extracted(path))
            .map(|path| (path.to_path_buf(), state(&root.join(path))))
            .collect();
        Some(Self(files))
    }

    /// Counts the files that differ now. The count is zero when Git fails.
    pub(super) fn count_since(&self, root: &Path) -> u64 {
        let Some(Self(now)) = Self::read(root) else {
            return 0;
        };
        let Self(before) = self;
        let changed = now
            .iter()
            .filter(|(path, state)| before.get(*path) != Some(*state));
        // Git no longer reports a file that has the committed content again or that it now ignores.
        let unreported = before.iter().filter(|(path, before)| {
            !now.contains_key(*path) && state(&root.join(path)) != **before
        });
        (changed.count() + unreported.count()) as u64
    }
}

fn git(root: &Path, arguments: &[&str]) -> Option<Vec<u8>> {
    let output = project::git(root)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .args(arguments)
        .output()
        .ok()?;
    output.status.success().then_some(output.stdout)
}

/// Whether the build can read the file at `path` in the application.
fn can_be_extracted(path: &Path) -> bool {
    const EXTENSIONS: [&str; 6] = ["php", "inc", "twig", "yaml", "yml", "xml"];
    path == Path::new("composer.json")
        || path.extension().is_some_and(|extension| {
            EXTENSIONS
                .iter()
                .any(|known| extension.eq_ignore_ascii_case(known))
        })
}

fn state(path: &Path) -> State {
    let metadata = fs::symlink_metadata(path).ok()?;
    Some((metadata.modified().ok()?, metadata.len()))
}
