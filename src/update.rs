//! Update check, its notice and `symgraph update` of release builds.

mod check;
mod release;
#[cfg(test)]
mod tests;

use std::env;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::process::{self, Command, Stdio};
use std::time::Duration;

use crate::runtime::verify_executable;
use release::{Releases, Version};

pub(crate) use check::{INVOCATION as CHECK_INVOCATION, on_launch, run as run_check};

const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(10 * 60);

/// Installs the latest release over the running executable if it is newer.
pub(crate) fn run() -> Result<(), String> {
    let installed = env::current_exe().map_err(|_| "installed executable unavailable")?;
    let running = Version::running();
    let message = match install_newer(&Releases::github(DOWNLOAD_TIMEOUT), &installed, running)? {
        Some(version) => format!("symgraph updated from {running} to {version}"),
        None => up_to_date(running),
    };
    // The outcome stands even when nobody reads the message.
    let _ = writeln!(io::stdout(), "{message}");
    Ok(())
}

/// Asks for the latest release now and names it if it is newer. Changes nothing, not even the
/// record of the daily check.
pub(crate) fn run_requested_check() -> Result<(), String> {
    let message = compare(&Releases::github(check::TIMEOUT), Version::running())?;
    crate::print_information(&format!("{message}\n"))
}

fn compare(releases: &Releases, running: Version) -> Result<String, String> {
    Ok(match newer(releases, running)? {
        Some(version) => available(version),
        None => up_to_date(running),
    })
}

fn available(version: Version) -> String {
    format!("symgraph {version} is available, run symgraph update to install it")
}

fn up_to_date(running: Version) -> String {
    format!("symgraph {running} is up to date")
}

fn newer(releases: &Releases, running: Version) -> Result<Option<Version>, String> {
    Ok(releases.latest()?.filter(|version| *version > running))
}

fn install_newer(
    releases: &Releases,
    installed: &Path,
    running: Version,
) -> Result<Option<Version>, String> {
    let Some(version) = newer(releases, running)? else {
        return Ok(None);
    };
    // The executable stays in memory until it is verified, so an interrupted
    // download leaves no file behind.
    let executable = releases.executable(version)?;
    replace(installed, &executable, version)?;
    Ok(Some(version))
}

fn replace(installed: &Path, executable: &[u8], version: Version) -> Result<(), String> {
    let failed = |error: io::Error| format!("cannot replace {}: {error}", installed.display());
    let temporary = installed.with_file_name(format!(".symgraph-update-{}", process::id()));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&temporary)
        .map_err(failed)?;
    let result = (|| {
        file.write_all(executable).map_err(failed)?;
        let permissions = fs::metadata(installed).map_err(failed)?.permissions();
        file.set_permissions(permissions).map_err(failed)?;
        file.sync_all().map_err(failed)?;
        // Linux refuses to run a file that is open for writing.
        drop(file);
        if !runs(&temporary) {
            return Err(format!("symgraph {version} does not run on this system"));
        }
        verify_executable(Some(installed)).map_err(|_| "installed executable changed")?;
        fs::rename(&temporary, installed).map_err(failed)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

/// A release needs a newer glibc than some systems have on which a build from source works.
fn runs(executable: &Path) -> bool {
    Command::new(executable)
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}
