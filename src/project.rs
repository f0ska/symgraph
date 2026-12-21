use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub(crate) const DEFAULT_CONSOLE: [&str; 2] = ["php", "bin/console"];

pub(crate) struct Selection {
    pub(crate) root: PathBuf,
    pub(crate) console: Vec<String>,
}

pub(crate) fn tree(root: &Path) -> Option<String> {
    let output = Command::new("git")
        .args(["rev-parse", "--verify", "HEAD^{tree}"])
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
        .stderr(Stdio::null())
        .output()
        .ok()?;
    let tree = String::from_utf8(output.stdout).ok()?;
    let tree = tree.strip_suffix('\n')?;
    (output.status.success()
        && matches!(tree.len(), 40 | 64)
        && tree.bytes().all(|byte| byte.is_ascii_hexdigit()))
    .then(|| tree.to_owned())
}
