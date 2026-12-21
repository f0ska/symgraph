use std::num::NonZeroUsize;
use std::path::Path;
use std::time::{Duration, Instant};

use symgraph_graph::{Graph, LookupError, Producer, Query, SourceFailure};

pub(crate) type Timings = Vec<(&'static str, Duration)>;

pub(crate) struct QueryResult {
    pub(crate) stdout: String,
    pub(crate) diagnostics: Option<String>,
}

fn phase<T>(timings: &mut Timings, name: &'static str, operation: impl FnOnce() -> T) -> T {
    let start = Instant::now();
    let value = operation();
    timings.push((name, start.elapsed()));
    value
}

fn source_failure(failure: SourceFailure) -> String {
    let source = match failure.producer {
        Producer::Php => "PHP",
        Producer::Container => "debug:container",
        Producer::EventDispatcher => "debug:event-dispatcher",
    };
    format!("{source}: {}", failure.reason)
}

pub(crate) fn build(root: &Path, timings: &mut Timings) -> Result<Graph, String> {
    let php = phase(timings, "php", || symgraph_php::extract(root)).map_err(source_failure)?;
    let console =
        phase(timings, "console", || symgraph_console::extract(root)).map_err(source_failure)?;
    Ok(phase(timings, "graph", || Graph::new([php, console])))
}

pub(crate) fn query(
    graph: &Graph,
    query: Query,
    subject: &str,
    limit: NonZeroUsize,
    offset: usize,
    diagnostics: bool,
    timings: &mut Timings,
) -> Result<QueryResult, String> {
    let answer = phase(timings, "query", || {
        graph.answer(query, subject, limit, offset)
    })
    .map_err(|error| match error {
        LookupError::Unknown => "unknown subject".to_owned(),
        LookupError::NotCallable => "callers requires a PHP method or function".to_owned(),
        LookupError::Ambiguous(candidates) => format!(
            "ambiguous subject: {}",
            serde_json::to_string(&candidates).expect("identity serializes"),
        ),
    })?;
    let diagnostics = diagnostics
        .then(|| serde_json::to_string(&graph.diagnostics()))
        .transpose()
        .map_err(|_| "cannot serialize diagnostics")?;
    let mut stdout = serde_json::to_string(&answer).map_err(|_| "cannot serialize query result")?;
    stdout.push('\n');
    Ok(QueryResult {
        stdout,
        diagnostics,
    })
}
