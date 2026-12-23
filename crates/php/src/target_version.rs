//! The PHP version that `analyze` checks application code for.

use std::fmt;
use std::str::FromStr;

use mago_php_version::PHPVersion;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TargetVersion(pub(crate) PHPVersion);

impl Default for TargetVersion {
    /// The newest stable version that Mago knows.
    fn default() -> Self {
        Self(PHPVersion::LATEST)
    }
}

impl FromStr for TargetVersion {
    type Err = ();

    /// Reads `X.Y` or `X.Y.Z`. `PHPVersion` also reads other forms, and packs each part into a byte.
    fn from_str(version: &str) -> Result<Self, ()> {
        let parts = version
            .split('.')
            .map(|part| {
                part.bytes()
                    .all(|byte| byte.is_ascii_digit())
                    .then(|| part.parse::<u8>().ok())
                    .flatten()
                    .map(u32::from)
            })
            .collect::<Option<Vec<_>>>()
            .ok_or(())?;
        match parts[..] {
            [major, minor] => Ok(Self(PHPVersion::new(major, minor, 0))),
            [major, minor, patch] => Ok(Self(PHPVersion::new(major, minor, patch))),
            _ => Err(()),
        }
    }
}

impl fmt::Display for TargetVersion {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(formatter)
    }
}
