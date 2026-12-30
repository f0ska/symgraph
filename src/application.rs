use std::time::{Duration, Instant};

use symgraph_graph::{Evidence, Gap, Graph, LookupError, Producer, SourceFailure};
use symgraph_php::TargetVersion;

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
        Producer::Router => "debug:router",
        Producer::Twig => "debug:twig",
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

/// Reads the current files and configuration once and checks them against each other.
pub(crate) fn analyze(
    selection: &Selection,
    target: TargetVersion,
    timings: &mut Timings,
) -> Result<QueryResult, String> {
    let console: Evidence = phase(timings, "console", || {
        symgraph_console::extract_for_analysis(&selection.root, &selection.console)
    })
    .map_err(source_failure)?;
    let routes = phase(timings, "routes", || {
        symgraph_console::loaded_routes(&selection.root, &selection.console)
    });
    let (routes, router) = match routes {
        Ok(loaded) => (
            Ok(loaded.names),
            Evidence {
                template_names: loaded.template_names,
                ..Evidence::default()
            },
        ),
        Err(failure) => (Err(failure), Evidence::default()),
    };
    let vendor = symgraph_php::vendor_paths(&selection.root);
    let (twig, configuration) = phase(timings, "twig", || {
        let paths = symgraph_php::configuration_paths(&selection.root);
        let configuration = symgraph_twig::extract_configuration(&symgraph_twig::Configuration {
            root: &selection.root,
            directories: &paths.directories,
            vendor: &vendor,
            php_files: &paths.php_files,
            php_roots: &paths.php_roots,
        });
        let twig =
            match symgraph_console::template_roots(&selection.root, &selection.console, &console) {
                Ok(roots) => symgraph_twig::extract(
                    &selection.root,
                    &roots,
                    &vendor,
                    console.component_templates.as_ref(),
                ),
                // Templates only add references, so PHP references still report.
                Err(failure) => Evidence {
                    twig_failure: Some(failure),
                    route_gaps: vec![Gap {
                        reason: "twig_export_unavailable",
                        locator: None,
                        owner: None,
                        relation: None,
                        target_kind: None,
                        possible_targets: None,
                        bus: None,
                    }],
                    ..Evidence::default()
                },
            };
        (twig, configuration)
    });
    let php = phase(timings, "php", || {
        symgraph_php::extract_for_analysis(&selection.root, target)
    })
    .map_err(source_failure)?;
    let report = phase(timings, "checks", || {
        symgraph_graph::analyze(
            &[php, twig, configuration, router, console],
            routes,
            target.to_string(),
        )
    });
    let mut stdout = serde_json::to_string(&report).map_err(|_| "cannot serialize report")?;
    stdout.push('\n');
    let diagnostics =
        serde_json::to_string(&report.diagnostics).map_err(|_| "cannot serialize diagnostics")?;
    Ok(QueryResult {
        stdout,
        diagnostics: Some(diagnostics),
    })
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
        LookupError::Ambiguous(candidates) => {
            let candidates: Vec<_> = candidates
                .iter()
                .map(|candidate| {
                    let kind = format!("{:?}", candidate.kind).to_lowercase();
                    format!("{kind} {}", candidate.name)
                })
                .collect();
            format!("ambiguous subject: {}", candidates.join(", "))
        }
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
