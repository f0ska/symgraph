//! Saved Console selection for a canonical application directory.

use std::fs::{self, DirBuilder, OpenOptions, Permissions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::project::parse_console;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Config<T> {
    console: T,
}

fn path(root: &Path) -> Option<PathBuf> {
    let home = PathBuf::from(std::env::var_os("HOME")?);
    if !home.is_absolute() || !home.is_dir() {
        return None;
    }
    let digest = blake3::hash(root.as_os_str().as_encoded_bytes()).to_hex();
    Some(home.join(".config/symgraph").join(format!("{digest}.json")))
}

pub(crate) fn load(root: &Path) -> Result<Option<Vec<String>>, &'static str> {
    const ERROR: &str = "cannot load saved Console command";
    let Some(path) = path(root) else {
        return Ok(None);
    };
    // Reject final symlinks and open FIFOs without waiting for a writer.
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_NOCTTY)
        .open(path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(ERROR),
    };
    let metadata = file.metadata().map_err(|_| ERROR)?;
    // SAFETY: geteuid takes no arguments and has no caller preconditions.
    let user = unsafe { libc::geteuid() };
    if !metadata.is_file() || metadata.uid() != user || metadata.mode() & 0o022 != 0 {
        return Err(ERROR);
    }
    let Config { console } =
        serde_json::from_reader::<_, Config<String>>(file).map_err(|_| ERROR)?;
    parse_console(&console).map(Some).ok_or(ERROR)
}

pub(crate) fn save(root: &Path, console: &str) -> Result<(), &'static str> {
    const ERROR: &str = "cannot save Console command";
    let path = path(root).ok_or(ERROR)?;
    let directory = path.parent().ok_or(ERROR)?;
    let bytes = serde_json::to_vec(&Config { console }).map_err(|_| ERROR)?;
    publish(directory, &path, &bytes).map_err(|_| ERROR)
}

fn publish(directory: &Path, destination: &Path, bytes: &[u8]) -> io::Result<()> {
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(directory)?;
    let process = std::process::id();
    let mut attempt = 0u64;
    loop {
        let temporary = directory.join(format!(".console-{process}-{attempt}.tmp"));
        let mut file = match OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temporary)
        {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                attempt += 1;
                continue;
            }
            Err(error) => return Err(error),
        };
        let result = file
            .set_permissions(Permissions::from_mode(0o600))
            .and_then(|()| file.write_all(bytes))
            .and_then(|()| file.sync_all())
            .and_then(|()| fs::rename(&temporary, destination));
        if result.is_err() {
            let _ = fs::remove_file(temporary);
        }
        return result;
    }
}
