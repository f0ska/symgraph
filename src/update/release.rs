//! The contract between published GitHub releases and this program.

use std::fmt;
use std::str::FromStr;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use ureq::Agent;

const REPOSITORY: &str = "https://github.com/f0ska/symgraph";
const ASSET: &str = concat!("symgraph-", env!("SYMGRAPH_TARGET"));
const CHECKSUM_LIMIT: u64 = 4 * 1024;
const EXECUTABLE_LIMIT: u64 = 256 * 1024 * 1024;

/// A release version `X.Y.Z`. Its tag is `vX.Y.Z`.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub(super) struct Version(u64, u64, u64);

impl Version {
    pub(super) fn running() -> Self {
        env!("CARGO_PKG_VERSION")
            .parse()
            .expect("package version must be X.Y.Z")
    }
}

impl FromStr for Version {
    type Err = ();

    fn from_str(text: &str) -> Result<Self, ()> {
        let mut parts = text.split('.').map(|part| part.parse().map_err(|_| ()));
        let mut part = || parts.next().ok_or(())?;
        let version = Self(part()?, part()?, part()?);
        // Rejects further parts and every other spelling, such as leading zeros.
        (version.to_string() == text).then_some(version).ok_or(())
    }
}

impl fmt::Display for Version {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}.{}.{}", self.0, self.1, self.2)
    }
}

pub(super) struct Releases {
    repository: String,
    agent: Agent,
}

impl Releases {
    /// `timeout` bounds each request, including its redirects and body.
    pub(super) fn github(timeout: Duration) -> Self {
        Self {
            repository: REPOSITORY.into(),
            agent: Agent::config_builder()
                .https_only(true)
                .timeout_global(Some(timeout))
                .build()
                .into(),
        }
    }

    #[cfg(test)]
    pub(super) fn local(repository: String) -> Self {
        Self {
            repository,
            agent: Agent::config_builder()
                .proxy(None)
                .timeout_global(Some(Duration::from_secs(10)))
                .build()
                .into(),
        }
    }

    /// Reads the version from the redirect of `releases/latest` in one request.
    /// Returns `None` when the repository has no release.
    pub(super) fn latest(&self) -> Result<Option<Version>, String> {
        let response = self
            .agent
            .get(format!("{}/releases/latest", self.repository))
            .config()
            .max_redirects(0)
            .build()
            .call()
            .map_err(|error| format!("cannot find the latest release: {error}"))?;
        let location = response
            .headers()
            .get("location")
            .and_then(|location| location.to_str().ok())
            .unwrap_or_default();
        if location.ends_with("/releases") {
            return Ok(None);
        }
        location
            .rsplit_once("/releases/tag/v")
            .and_then(|(_, version)| version.parse().ok())
            .map(Some)
            .ok_or_else(|| "cannot find the latest release: unexpected answer".into())
    }

    /// Downloads the executable of `version` for this target and verifies its checksum.
    pub(super) fn executable(&self, version: Version) -> Result<Vec<u8>, String> {
        let checksum = self.download(version, &format!("{ASSET}.sha256"), CHECKSUM_LIMIT)?;
        let executable = self.download(version, ASSET, EXECUTABLE_LIMIT)?;
        let actual: String = Sha256::digest(&executable)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        // `sha256sum` prints the digest, whitespace and the file name.
        let expected = checksum.split(u8::is_ascii_whitespace).next();
        if expected != Some(actual.as_bytes()) {
            return Err(format!("checksum of {ASSET} {version} does not match"));
        }
        Ok(executable)
    }

    fn download(&self, version: Version, asset: &str, limit: u64) -> Result<Vec<u8>, String> {
        self.agent
            .get(format!(
                "{}/releases/download/v{version}/{asset}",
                self.repository
            ))
            .call()
            .and_then(|mut response| response.body_mut().with_config().limit(limit).read_to_vec())
            .map_err(|error| format!("cannot download {asset} {version}: {error}"))
    }
}
