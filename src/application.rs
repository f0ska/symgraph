use std::collections::BTreeSet;
use std::num::NonZeroUsize;
use std::time::{Duration, Instant};

use serde::Serialize;
use symgraph_graph::{
    Evidence, Gap, Graph, Identity, Kind, LookupError, Producer, SourceFailure, Suggestion,
};
use symgraph_php::TargetVersion;

use crate::hints::{Command, WithHints};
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

/// What the current files and the current configuration show.
struct Current {
    evidence: [Evidence; 5],
    routes: Result<BTreeSet<String>, SourceFailure>,
}

/// Reads the current files and configuration once, with the parts that the cached graph lacks.
fn read_current(
    selection: &Selection,
    target: TargetVersion,
    timings: &mut Timings,
) -> Result<Current, String> {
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
                routes: loaded.routes,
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
    Ok(Current {
        evidence: [php, twig, configuration, router, console],
        routes,
    })
}

/// Checks the current files and configuration against each other.
pub(crate) fn analyze(
    selection: &Selection,
    target: TargetVersion,
    command: &Command,
    timings: &mut Timings,
) -> Result<QueryResult, String> {
    let current = read_current(selection, target, timings)?;
    let report = phase(timings, "checks", || {
        symgraph_graph::analyze(&current.evidence, current.routes, target.to_string())
    });
    with_hints(&report, &report.suggestions, &report.diagnostics, command)
}

/// Finds the uses of the template that `subject` selects in the current files.
pub(crate) fn template_uses(
    selection: &Selection,
    target: TargetVersion,
    (subject, limit, offset): (&str, NonZeroUsize, usize),
    command: &Command,
    timings: &mut Timings,
) -> Result<QueryResult, String> {
    let current = read_current(selection, target, timings)?;
    let failure = current
        .evidence
        .iter()
        .find_map(|source| source.twig_failure.clone());
    if let Some(failure) = failure {
        return Err(source_failure(failure));
    }
    let answer = phase(timings, "query", || {
        let routes_unavailable = current.routes.is_err();
        symgraph_graph::template_uses(
            &current.evidence,
            routes_unavailable,
            subject,
            limit,
            offset,
        )
    })
    .map_err(|error| lookup_failure(error, "references"))?;
    with_hints(&answer, &answer.suggestions, &answer.diagnostics, command)
}

fn with_hints(
    result: &impl Serialize,
    suggestions: &[Suggestion],
    diagnostics: &impl Serialize,
    command: &Command,
) -> Result<QueryResult, String> {
    let hints = command.hints(suggestions);
    let mut stdout = serde_json::to_string(&WithHints { result, hints })
        .map_err(|_| "cannot serialize result")?;
    stdout.push('\n');
    let diagnostics =
        serde_json::to_string(diagnostics).map_err(|_| "cannot serialize diagnostics")?;
    Ok(QueryResult {
        stdout,
        diagnostics: Some(diagnostics),
    })
}

/// The subject that selects exactly this template.
pub(crate) fn template_subject(template: &Identity) -> String {
    format!("template:./{}", template.name)
}

fn lookup_failure(error: LookupError, query: &str) -> String {
    match error {
        LookupError::Unknown => "unknown subject".to_owned(),
        LookupError::NotCallable => format!("{query} requires a PHP method or function"),
        LookupError::Ambiguous(candidates) => {
            let candidates: Vec<_> = candidates
                .iter()
                .map(|candidate| {
                    if candidate.kind == Kind::Template {
                        return template_subject(candidate);
                    }
                    let kind = format!("{:?}", candidate.kind).to_lowercase();
                    format!("{kind} {}", candidate.name)
                })
                .collect();
            format!("ambiguous subject: {}", candidates.join(", "))
        }
    }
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
    .map_err(|error| {
        let query = match query {
            crate::protocol::Query::Origins => "origins",
            _ => "callers",
        };
        lookup_failure(error, query)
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
