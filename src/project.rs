use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::SystemTime;

use serde::{Deserialize, Serialize};

pub(crate) const DEFAULT_CONSOLE: [&str; 2] = ["php", "bin/console"];

pub(crate) struct Selection {
    pub(crate) root: PathBuf,
    pub(crate) console: Vec<String>,
}

pub(crate) fn parse_console(value: &str) -> Option<Vec<String>> {
    shlex::split(value)
        .filter(|words| words.first().is_some_and(|word| !word.is_empty()) && !value.contains('\0'))
}

/// Runs a lone script path with PHP unless its shebang line names another interpreter.
pub(crate) fn console_command(root: &Path, mut words: Vec<String>) -> Vec<String> {
    if let [script] = words.as_slice()
        && script.contains('/')
        && !has_other_interpreter(&root.join(script))
    {
        words.insert(0, "php".to_owned());
    }
    words
}

fn has_other_interpreter(script: &Path) -> bool {
    // Linux reads at most 256 bytes of a shebang line.
    let mut start = Vec::new();
    if !script.is_file()
        || File::open(script)
            .and_then(|file| file.take(256).read_to_end(&mut start))
            .is_err()
    {
        return false;
    }
    let line = start
        .split(|byte| *byte == b'\n')
        .next()
        .unwrap_or_default();
    let Some(interpreter) = line.strip_prefix(b"#!") else {
        return false;
    };
    // The name can follow `env` and can carry a version, as in `php8.4`.
    !interpreter
        .split(u8::is_ascii_whitespace)
        .filter_map(|word| word.rsplit(|byte| *byte == b'/').next())
        .any(|name| name.starts_with(b"php"))
}

/// Starts the definition of a Git command that finds the repository from `root` alone.
pub(crate) fn git(root: &Path) -> Command {
    let mut command = Command::new("git");
    command
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_COMMON_DIR")
        .env_remove("GIT_NAMESPACE")
        .env_remove("GIT_OBJECT_DIRECTORY")
        .env_remove("GIT_ALTERNATE_OBJECT_DIRECTORIES")
        .env_remove("GIT_INDEX_FILE")
        .env_remove("GIT_SHALLOW_FILE")
        .env_remove("GIT_GRAFT_FILE")
        .env_remove("GIT_REPLACE_REF_BASE")
        .current_dir(root)
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    command
}

pub(crate) fn tree(root: &Path) -> Option<String> {
    let output = git(root)
        .args(["rev-parse", "--verify", "HEAD^{tree}"])
        .output()
        .ok()?;
    let tree = String::from_utf8(output.stdout).ok()?;
    let tree = tree.strip_suffix('\n')?;
    (output.status.success()
        && matches!(tree.len(), 40 | 64)
        && tree.bytes().all(|byte| byte.is_ascii_hexdigit()))
    .then(|| tree.to_owned())
}

/// Git information sampled at the extraction boundary, before any producer runs.
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Provenance {
    pub(crate) time: SystemTime,
    pub(crate) branch: Option<String>,
    pub(crate) commit: Option<String>,
    pub(crate) dirty: Option<bool>,
}

impl Provenance {
    pub(crate) fn capture(root: &Path) -> Self {
        fn read(root: &Path, arguments: &[&str]) -> Option<Vec<u8>> {
            let output = git(root)
                .env("GIT_OPTIONAL_LOCKS", "0")
                .args(arguments)
                .output()
                .ok()?;
            output.status.success().then_some(output.stdout)
        }
        let text = |arguments: &[&str]| {
            let raw = read(root, arguments)?;
            let value = raw.strip_suffix(b"\n")?;
            (!value.is_empty()).then(|| String::from_utf8_lossy(value).into_owned())
        };
        Self {
            time: SystemTime::now(),
            branch: text(&["symbolic-ref", "--quiet", "--short", "HEAD"]),
            commit: text(&["rev-parse", "--verify", "HEAD^{commit}"]).filter(|id| {
                matches!(id.len(), 40 | 64) && id.bytes().all(|b| b.is_ascii_hexdigit())
            }),
            dirty: read(
                root,
                &[
                    "status",
                    "--porcelain",
                    "-z",
                    "--untracked-files=all",
                    "--",
                    ".",
                ],
            )
            .map(|status| !status.is_empty()),
        }
    }
}
