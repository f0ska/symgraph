use std::io::{self, Read, Write};
use std::num::NonZeroUsize;
use std::time::Duration;

use serde::{Deserialize, Serialize};
#[derive(Clone, Copy, Serialize, Deserialize)]
pub(crate) enum Query {
    References,
    Dependencies,
    Callers,
    Origins,
}

impl From<Query> for symgraph_graph::Query {
    fn from(query: Query) -> Self {
        match query {
            Query::References => Self::References,
            Query::Dependencies => Self::Dependencies,
            Query::Callers => Self::Callers,
            Query::Origins => Self::Origins,
        }
    }
}

pub(crate) const VERSION: u32 = 3;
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
    Rebuild,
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
    Rebuilt,
    TreeUnavailable,
    Failed(String),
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
