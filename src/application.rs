use std::time::{Duration, Instant};

use symgraph_graph::{Graph, LookupError, Producer, SourceFailure};

use crate::project::Selection;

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

pub(crate) fn build(selection: &Selection, timings: &mut Timings) -> Result<Graph, String> {
    let (console, wiring) = phase(timings, "console", || {
        symgraph_console::extract_with_wiring(&selection.root, &selection.console)
    })
    .map_err(source_failure)?;
    let php = phase(timings, "php", || {
        symgraph_php::extract_with_wiring(&selection.root, &wiring)
    })
    .map_err(source_failure)?;
    Ok(phase(timings, "graph", || Graph::new([php, console])))
}

pub(crate) fn query(
    graph: &Graph,
    operation: &crate::protocol::Operation,
    timings: &mut Timings,
) -> Result<QueryResult, String> {
    let crate::protocol::Operation::Query {
        query,
        subject,
        limit,
        offset,
        argument_filters,
        diagnostics,
    } = operation
    else {
        unreachable!("query requires a query operation");
    };
    let answer = phase(timings, "query", || {
        graph.answer((*query).into(), subject, *limit, *offset, argument_filters)
    })
    .map_err(|error| match error {
        LookupError::Unknown => "unknown subject".to_owned(),
        LookupError::NotCallable if matches!(query, crate::protocol::Query::Origins) => {
            "origins requires a PHP method or function".to_owned()
        }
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
