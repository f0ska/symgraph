use std::io::{self, Read, Write};
use std::num::NonZeroUsize;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use symgraph_php::TargetVersion;

use crate::hints::Command;
use crate::project::Provenance;

#[derive(Clone, Copy, Serialize, Deserialize)]
pub(crate) enum Query {
    Usages,
    Dependencies,
}

impl From<Query> for symgraph_graph::Query {
    fn from(query: Query) -> Self {
        match query {
            Query::Usages => Self::Usages,
            Query::Dependencies => Self::Dependencies,
        }
    }
}

pub(crate) const VERSION: u32 = 6;
pub(crate) const BUILD: &str = env!("SYMGRAPH_BUILD_ID");

#[derive(Serialize, Deserialize)]
pub(crate) struct Identity {
    pub(crate) version: u32,
    pub(crate) build: String,
}

#[derive(Serialize, Deserialize)]
pub(crate) enum Handshake {
    Identify,
    Drain,
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) enum Operation {
    Query {
        query: Query,
        subject: String,
        limit: NonZeroUsize,
        offset: usize,
        argument_filters: Vec<(usize, String)>,
        diagnostics: bool,
    },
    /// Finds the uses of a Twig template.
    TemplateUses {
        /// The text after `template:`.
        template: String,
        limit: NonZeroUsize,
        offset: usize,
        /// The current command, which a suggested one repeats.
        command: Command,
        diagnostics: bool,
    },
    Analyze {
        #[serde(with = "version_text")]
        target: TargetVersion,
        /// The current command, which a suggested one repeats.
        command: Command,
        diagnostics: bool,
    },
    Rebuild,
}

impl Operation {
    /// The PHP target of the new snapshot that the operation needs. None accepts a snapshot that
    /// exists, with any target.
    pub(crate) fn fresh_target(&self) -> Option<TargetVersion> {
        match self {
            Self::Analyze { target, .. } => Some(*target),
            Self::Rebuild => Some(TargetVersion::default()),
            Self::Query { .. } | Self::TemplateUses { .. } => None,
        }
    }
}

mod version_text {
    use serde::{Deserialize, Deserializer, Serializer, de::Error};
    use symgraph_php::TargetVersion;

    pub(super) fn serialize<S: Serializer>(
        target: &TargetVersion,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        serializer.collect_str(target)
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<TargetVersion, D::Error> {
        let version = String::deserialize(deserializer)?;
        version
            .parse()
            .map_err(|()| D::Error::custom("invalid PHP version"))
    }
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Request {
    pub(crate) identity: Identity,
    pub(crate) tree: String,
    pub(crate) operation: Operation,
}

impl Request {
    pub(crate) fn new(tree: String, operation: Operation) -> Self {
        Self {
            identity: Identity {
                version: VERSION,
                build: BUILD.to_owned(),
            },
            tree,
            operation,
        }
    }
}

#[derive(Serialize, Deserialize)]
pub(crate) enum Output {
    Query {
        stdout: String,
        diagnostics: Option<String>,
    },
    Analyze(Box<Analysis>),
    Rebuilt,
    TreeUnavailable,
    Failed(String),
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Analysis {
    pub(crate) report: serde_json::Value,
    pub(crate) diagnostics: Option<String>,
    pub(crate) provenance: Provenance,
    pub(crate) lost_inputs: Vec<serde_json::Value>,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Response {
    pub(crate) output: Output,
    pub(crate) cache: Option<String>,
    pub(crate) timings: Vec<(String, Duration)>,
}

pub(crate) fn send(writer: &mut impl Write, value: &impl Serialize) -> io::Result<()> {
    let bytes = serde_json::to_vec(value)?;
    let size = u32::try_from(bytes.len()).map_err(io::Error::other)?;
    writer.write_all(&size.to_be_bytes())?;
    writer.write_all(&bytes)
}

pub(crate) fn receive<T: for<'de> Deserialize<'de>>(
    reader: &mut impl Read,
    max_size: u32,
) -> io::Result<T> {
    let mut size = [0; 4];
    reader.read_exact(&mut size)?;
    let size = u32::from_be_bytes(size);
    if size > max_size {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "oversized frame",
        ));
    }
    let mut bytes = Vec::new();
    (&mut *reader)
        .take(u64::from(size))
        .read_to_end(&mut bytes)?;
    if bytes.len() != size as usize {
        return Err(io::Error::from(io::ErrorKind::UnexpectedEof));
    }
    serde_json::from_slice(&bytes).map_err(Into::into)
}
