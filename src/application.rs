use std::collections::BTreeSet;
use std::num::NonZeroU64;
use std::time::{Duration, Instant};

use serde::Serialize;
use symgraph_graph::{Evidence, Gap, Graph, Identity, Kind, LookupError, Producer, SourceFailure};
use symgraph_php::TargetVersion;

use crate::hints::Hint;
use crate::project::{Provenance, Selection};
use crate::protocol::{Analysis, Operation, Output};

/// The error for `--arg` with a subject that nothing can call.
pub(crate) const FILTER_NEEDS_CALLABLE: &str = "--arg requires a PHP method or function";

pub(crate) type Timings = Vec<(&'static str, Duration)>;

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

/// Everything that one build reads from the application files and the Console exports. Every
/// report and answer comes from a snapshot.
pub(crate) struct Snapshot {
    evidence: [Evidence; 5],
    /// The names of the loaded routes.
    routes: Result<BTreeSet<String>, SourceFailure>,
    /// The joined PHP and container evidence.
    graph: Graph,
    target: TargetVersion,
    provenance: Option<Provenance>,
}

impl Snapshot {
    /// Reads the files and the configuration of the application as they are now. A failed router
    /// or Twig export does not fail the build.
    pub(crate) fn build(
        selection: &Selection,
        target: TargetVersion,
        analyze: bool,
        timings: &mut Timings,
    ) -> Result<Self, String> {
        let provenance = analyze.then(|| Provenance::capture(&selection.root));
        let (console, wiring) = phase(timings, "console", || {
            symgraph_console::extract(&selection.root, &selection.console)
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
            let configuration =
                symgraph_twig::extract_configuration(&symgraph_twig::Configuration {
                    root: &selection.root,
                    directories: &paths.directories,
                    vendor: &vendor,
                    php_files: &paths.php_files,
                    php_roots: &paths.php_roots,
                });
            let twig = match symgraph_console::template_roots(
                &selection.root,
                &selection.console,
                &console,
            ) {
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
            symgraph_php::extract(&selection.root, &wiring, target)
        })
        .map_err(source_failure)?;
        let graph = phase(timings, "graph", || Graph::new([&php, &console]));
        Ok(Self {
            evidence: [php, twig, configuration, router, console],
            routes,
            graph,
            target,
            provenance,
        })
    }

    /// Produces the output of `operation`. `changed_files` counts the files that changed after
    /// the build.
    pub(crate) fn run(
        &self,
        operation: &Operation,
        changed_files: u64,
        timings: &mut Timings,
    ) -> Output {
        match operation {
            Operation::Query {
                query,
                subject,
                limit,
                offset,
                argument_filters,
                diagnostics,
            } => phase(timings, "query", || {
                let query = (*query).into();
                self.graph
                    .answer(query, subject, *limit, *offset, argument_filters)
            })
            .map_err(|error| lookup_failure(error, changed_files))
            .and_then(|answer| {
                let diagnostics = diagnostics.then(|| self.graph.diagnostics());
                output(&answer, Vec::new(), changed_files, diagnostics)
            }),
            Operation::TemplateUses {
                template,
                limit,
                offset,
                command,
                diagnostics,
            } => self
                .twig_failure()
                .and_then(|()| {
                    phase(timings, "query", || {
                        symgraph_graph::template_uses(
                            &self.evidence,
                            self.routes.is_err(),
                            template,
                            *limit,
                            *offset,
                        )
                    })
                    .map_err(|error| lookup_failure(error, changed_files))
                })
                .and_then(|answer| {
                    let hints = command.hints(&answer.suggestions);
                    let diagnostics = diagnostics.then_some(&answer.diagnostics);
                    output(&answer, hints, changed_files, diagnostics)
                }),
            Operation::Analyze {
                command,
                diagnostics,
                ..
            } => {
                let report = phase(timings, "checks", || {
                    let target = self.target.to_string();
                    symgraph_graph::analyze(
                        &self.evidence,
                        &self.graph,
                        self.routes.clone(),
                        target,
                    )
                });
                let hints = command.hints(&report.suggestions);
                let diagnostics = diagnostics.then_some(&report.diagnostics);
                let printed = Printed {
                    result: &report,
                    hints,
                    changed_files: NonZeroU64::new(changed_files),
                };
                (|| {
                    Ok(Output::Analyze(Box::new(Analysis {
                        report: serde_json::to_value(printed)
                            .map_err(|_| "cannot serialize result")?,
                        diagnostics: encode_diagnostics(diagnostics)?,
                        provenance: self
                            .provenance
                            .clone()
                            .expect("analyze requires a fresh extraction"),
                        lost_inputs: report
                            .lost_inputs
                            .iter()
                            .map(serde_json::to_value)
                            .collect::<Result<_, _>>()
                            .map_err(|_| "cannot serialize lost inputs")?,
                    })))
                })()
            }
            Operation::Rebuild => Ok(Output::Rebuilt),
        }
        .unwrap_or_else(Output::Failed)
    }

    /// Fails when no template was read.
    fn twig_failure(&self) -> Result<(), String> {
        let mut failures = self
            .evidence
            .iter()
            .filter_map(|source| source.twig_failure.clone());
        failures
            .next()
            .map_or(Ok(()), |failure| Err(source_failure(failure)))
    }
}

/// A report or an answer as the output shows it.
#[derive(Serialize)]
struct Printed<'a, T> {
    #[serde(flatten)]
    result: &'a T,
    #[serde(rename = "suggestions", skip_serializing_if = "Vec::is_empty")]
    hints: Vec<Hint<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    changed_files: Option<NonZeroU64>,
}

fn output(
    result: &impl Serialize,
    hints: Vec<Hint<'_>>,
    changed_files: u64,
    diagnostics: Option<impl Serialize>,
) -> Result<Output, String> {
    let printed = Printed {
        result,
        hints,
        changed_files: NonZeroU64::new(changed_files),
    };
    let mut stdout = serde_json::to_string(&printed).map_err(|_| "cannot serialize result")?;
    stdout.push('\n');
    let diagnostics = encode_diagnostics(diagnostics)?;
    Ok(Output::Query {
        stdout,
        diagnostics,
    })
}

fn encode_diagnostics(diagnostics: Option<impl Serialize>) -> Result<Option<String>, String> {
    diagnostics
        .map(|diagnostics| serde_json::to_string(&diagnostics))
        .transpose()
        .map_err(|_| "cannot serialize diagnostics".into())
}

/// Says how to include files that changed after the build of the snapshot.
pub(crate) fn changed_files_notice(count: u64) -> String {
    let files = if count == 1 { "file" } else { "files" };
    format!(
        "{count} {files} changed after the snapshot, run symgraph rebuild or symgraph analyze to include them"
    )
}

/// The subject that selects exactly this template.
pub(crate) fn template_subject(template: &Identity) -> String {
    format!("template:./{}", template.name)
}

fn lookup_failure(error: LookupError, changed_files: u64) -> String {
    let mut message = match error {
        LookupError::Unknown => "unknown subject".to_owned(),
        LookupError::NotCallable => FILTER_NEEDS_CALLABLE.to_owned(),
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
    };
    // The subject can be new.
    if changed_files > 0 {
        message.push_str(". ");
        message.push_str(&changed_files_notice(changed_files));
    }
    message
}
