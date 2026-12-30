//! The daily background check and the notice about a newer release.
//!
//! A launched command only reads the record. The check process it starts is the
//! only writer and holds the lock from reading the record to storing the result.

use std::env;
use std::fs::{self, DirBuilder, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use super::release::{Releases, Version};

pub(crate) const INVOCATION: &str = "--internal-update-check";

const DISABLE: &str = "SYMGRAPH_NO_UPDATE_CHECK";
const RECORD: &str = "update.json";
const INTERVAL: u64 = 24 * 60 * 60;
const TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Default, Deserialize, Serialize)]
pub(super) struct Record {
    /// Unix time in seconds, stored before the request.
    attempted_at: u64,
    pub(super) latest: Option<Version>,
}

impl Record {
    /// A missing or unreadable record equals one that was never checked.
    pub(super) fn read(directory: &Path) -> Self {
        fs::read(directory.join(RECORD))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    fn store(&self, directory: &Path) -> io::Result<()> {
        // The lock makes this name exclusive.
        let temporary = directory.join(format!("{RECORD}.new"));
        fs::write(&temporary, serde_json::to_vec(self)?)?;
        fs::rename(temporary, directory.join(RECORD))
    }

    fn is_due(&self) -> bool {
        // An attempt in the future has no age.
        now()
            .checked_sub(self.attempted_at)
            .is_none_or(|age| age >= INTERVAL)
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn state_directory() -> Option<PathBuf> {
    env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| Some(env::home_dir()?.join(".local/state")))
        .filter(|path| path.is_absolute())
        .map(|path| path.join("symgraph"))
}

/// Names a known newer release on stderr and starts a due check without waiting for it.
pub(crate) fn on_launch() {
    if env::var_os(DISABLE).is_some_and(|value| !value.is_empty()) {
        return;
    }
    let Some(directory) = state_directory() else {
        return;
    };
    let record = Record::read(&directory);
    if let Some(version) = record.latest.filter(|latest| *latest > Version::running()) {
        let _ = writeln!(
            io::stderr(),
            "symgraph {version} is available, run symgraph update to install it"
        );
    }
    if record.is_due() {
        let _ = Command::new("/proc/self/exe")
            .arg(INVOCATION)
            .current_dir("/")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn();
    }
}

/// Runs the check process. Every failure is silent.
pub(crate) fn run() {
    if let Some(directory) = state_directory() {
        let _ = refresh(&directory, &Releases::github(TIMEOUT));
    }
}

pub(super) fn refresh(directory: &Path, releases: &Releases) -> io::Result<()> {
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(directory)?;
    let lock = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(directory.join("update.lock"))?;
    lock.try_lock()?;
    let mut record = Record::read(directory);
    if !record.is_due() {
        return Ok(());
    }
    record.attempted_at = now();
    record.store(directory)?;
    record.latest = releases.latest().map_err(io::Error::other)?;
    record.store(directory)
}
