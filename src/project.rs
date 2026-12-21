use std::path::Path;
use std::process::{Command, Stdio};

pub(crate) fn tree(root: &Path) -> Option<String> {
    let output = Command::new("git")
        .args(["rev-parse", "--verify", "HEAD^{tree}"])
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
