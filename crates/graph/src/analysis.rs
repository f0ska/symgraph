//! Checks that compare application code with loaded configuration and entity mappings, and
//! report the deprecations, certain errors and unused templates in it.

mod certain_errors;
mod deprecations;
mod entities;
mod events;
mod listeners;
pub(crate) mod templates;
mod workflows;

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;

use crate::{
    ENVIRONMENT, Evidence, Gap, Graph, Identity, Kind, Locator, Producer, Relation, SourceFailure,
    Suggestion,
    query::{Key, key},
    service_classes::ServiceClasses,
};

pub use entities::{MappedProperty, NullRejection};
pub use workflows::Workflow;

const UNDECIDED_SAMPLE_LIMIT: usize = 50;

/// A PHP or Twig call that passes a route name to Symfony.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct RouteReference {
    /// The exact name, or the reason the call cannot be checked.
    pub name: Result<String, &'static str>,
    pub source: Identity,
    pub locator: Locator,
    /// Where the call gets its router. Empty when only a method of Symfony can run.
    pub routers: BTreeSet<RouterSource>,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum RouterSource {
    /// The service with this ID.
    Service(String),
    /// An object whose class can override the called method.
    Descendant,
}

/// The classes that generate URLs.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Routers {
    /// The classes that run the method of Symfony.
    pub stock: BTreeSet<Identity>,
    /// Whether another class has its own method.
    pub has_own: bool,
}

/// One issue that Mago reports. Equal issues are one finding, so the order of the fields is the
/// report order.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct MagoIssue {
    pub locator: Locator,
    pub code: &'static str,
    /// The unchanged message from Mago.
    pub message: String,
    /// The enclosing symbol or file.
    pub source: Identity,
}

impl MagoIssue {
    fn finding(&self, check: &'static str, level: Level) -> Finding {
        Finding {
            check,
            reason: self.code,
            level,
            doubt: None,
            message: Some(self.message.clone()),
            subject: None,
            source: Some(self.source.clone()),
            locator: self.locator.clone(),
            registration: None,
            template_possibly_unused: false,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    /// The code is wrong under the documented assumptions: it uses a name that is absent from
    /// the stock Symfony export, or it throws a PHP `Error` whenever it runs.
    Confirmed,
    /// The finding needs a search before anyone acts on it.
    Possible,
    /// The code works now and must change in a later PHP migration.
    Deprecated,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Complete,
    Unavailable,
}

#[derive(Debug, Serialize)]
pub struct Finding {
    pub check: &'static str,
    pub reason: &'static str,
    pub level: Level,
    /// Why a possible finding can be wrong.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub doubt: Option<&'static str>,
    /// What Mago says about a deprecated use or a certain error. Only this text names the symbol.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subject: Option<Identity>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<Identity>,
    /// The PHP or Twig site or declaration, or the registration when no PHP site is known.
    pub locator: Locator,
    /// The Console record of the registered listener.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub registration: Option<Locator>,
    /// The finding lies in a template that the check `templates` reports.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub template_possibly_unused: bool,
}

#[derive(Debug, Default, Serialize)]
pub struct Totals {
    pub confirmed: usize,
    pub possible: usize,
    pub deprecated: usize,
}

#[derive(Debug, Serialize)]
pub struct UndecidedCount {
    pub reason: &'static str,
    pub count: usize,
}

#[derive(Debug, Serialize)]
pub struct Check {
    pub check: &'static str,
    pub status: Status,
    /// Why the check did not run.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unavailable: Option<SourceFailure>,
    /// References and registrations compared with the configuration, analyzed PHP files, mapped
    /// entity properties, or templates.
    /// Undecided entries are counted separately.
    pub examined: usize,
    pub undecided: Vec<UndecidedCount>,
}

/// One undecided entry. An unread input can have no locator.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct Undecided {
    pub reason: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub locator: Option<Locator>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<Identity>,
}

/// A project template whose use is undecided, with the place that prevents the decision.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct UndecidedTemplate {
    pub subject: Identity,
    #[serde(flatten)]
    pub entry: Undecided,
}

#[derive(Debug, Serialize)]
pub struct CheckDiagnostics {
    pub check: &'static str,
    /// A sample of the entries, without the templates that the report lists.
    pub undecided: Vec<Undecided>,
    pub undecided_count: usize,
    pub undecided_truncated: bool,
}

#[derive(Debug, Serialize)]
pub struct ReportDiagnostics {
    pub environment: &'static str,
    pub checks: Vec<CheckDiagnostics>,
}

/// An input that was missing, unusable or skipped before a check could examine it.
#[derive(Debug, Serialize)]
pub struct LostInput {
    pub check: &'static str,
    pub reason: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub locator: Option<Locator>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub event: Option<Identity>,
}

#[derive(Debug, Serialize)]
pub struct Report {
    pub environment: &'static str,
    /// The PHP version that the application PHP was analyzed for.
    pub php_version: String,
    pub findings: Vec<Finding>,
    pub total: Totals,
    pub checks: Vec<Check>,
    /// Every undecided template. The check `templates` counts them too.
    pub undecided_templates: Vec<UndecidedTemplate>,
    /// Queries that say more than the findings. The caller adds the command of each.
    #[serde(skip)]
    pub suggestions: Vec<Suggestion>,
    #[serde(skip)]
    pub diagnostics: ReportDiagnostics,
    #[serde(skip)]
    pub lost_inputs: Vec<LostInput>,
}

/// Runs every check. Configuration that cannot be read makes only its own check unavailable.
pub fn analyze(
    evidence: &[Evidence],
    graph: &Graph,
    routes: Result<BTreeSet<String>, SourceFailure>,
    php_version: String,
) -> Report {
    let mut report = Report::new(php_version);
    let unread = unread_application(evidence);
    let routes_unavailable = routes.is_err();
    check_routes(evidence, routes, unread.clone(), &mut report);
    workflows::check(evidence, unread.clone(), &mut report);
    let event_listeners = events::check(evidence, unread.clone(), &mut report);
    deprecations::check(evidence, unread.clone(), &mut report);
    entities::check(evidence, unread.clone(), &mut report);
    certain_errors::check(evidence, unread.clone(), &mut report);
    templates::check(evidence, unread, routes_unavailable, &mut report);
    listener_losses(evidence, &mut report.lost_inputs);
    templates::mark_findings(&mut report.findings);
    report.suggest_php_usages(graph, &event_listeners);
    for finding in &report.findings {
        match finding.level {
            Level::Confirmed => report.total.confirmed += 1,
            Level::Possible => report.total.possible += 1,
            Level::Deprecated => report.total.deprecated += 1,
        }
    }
    report
}

fn listener_losses(evidence: &[Evidence], losses: &mut Vec<LostInput>) {
    let skipped = evidence
        .iter()
        .flat_map(|source| &source.coverage)
        .filter(|coverage| coverage.producer == Producer::EventDispatcher)
        .flat_map(|coverage| &coverage.gaps)
        .filter(|gap| gap.relation == Some(Relation::ListenedBy));
    for gap in skipped {
        if gap.reason != "event has no usable listener list"
            && !(gap.reason == "listener has no identifiable PHP callable"
                && gap.possible_targets.is_none())
        {
            continue;
        }
        let Some(event) = &gap.owner else { continue };
        losses.push(LostInput {
            check: events::CHECK,
            reason: gap.reason,
            locator: gap.locator.clone(),
            event: Some(event.clone()),
        });
        if event.name.starts_with("workflow.") {
            losses.push(LostInput {
                check: workflows::CHECK,
                reason: gap.reason,
                locator: gap.locator.clone(),
                event: Some(event.clone()),
            });
        }
    }
}

fn lost_input(reason: &str) -> bool {
    matches!(
        reason,
        "php_parse_error"
            | "php_file_unreadable"
            | "php_analysis_failed"
            | "php_directory_unreadable"
            | "missing_src_root"
            | "composer_application_root_unavailable"
            | "composer_development_root_unavailable"
            | "composer_manifest_unavailable"
            | "twig_root_unavailable"
            | "twig_root_outside_project"
            | "twig_file_unreadable"
            | "twig_syntax_error"
            | "twig_export_unavailable"
            | "router_export_unavailable"
            | "configuration_directory_unreadable"
            | "configuration_file_unreadable"
            | "configuration_import_unread"
            | "configuration_syntax_error"
            | "class_declaration_unread"
    )
}

/// PHP that was not read can hide a reference from every check.
pub(crate) fn unread_application(evidence: &[Evidence]) -> Vec<Undecided> {
    evidence
        .iter()
        .flat_map(|source| &source.application_gaps)
        .map(unread_input)
        .collect()
}

fn unread_input(gap: &Gap) -> Undecided {
    Undecided {
        reason: gap.reason,
        locator: gap.locator.clone(),
        source: None,
    }
}

fn check_routes(
    evidence: &[Evidence],
    routes: Result<BTreeSet<String>, SourceFailure>,
    mut undecided: Vec<Undecided>,
    report: &mut Report,
) {
    const CHECK: &str = "routes";
    let (routes, unavailable) = match routes {
        Ok(routes) => (Some(routes), None),
        Err(failure) => (None, Some(failure)),
    };
    undecided.extend(
        evidence
            .iter()
            .flat_map(|source| &source.route_gaps)
            .map(unread_input),
    );
    let services = ServiceClasses::of(evidence);
    let has_own = evidence.iter().any(|source| source.routers.has_own);
    let stock: BTreeSet<_> = evidence
        .iter()
        .flat_map(|source| &source.routers.stock)
        .map(key)
        .collect();
    let is_stock = |router: &RouterSource| match router {
        RouterSource::Descendant => false,
        RouterSource::Service(service) => match services.class(services.target(service)) {
            Some(Some(class)) => {
                stock.is_empty() || stock.contains(&key(&Identity::new(Kind::Class, class)))
            }
            _ => !has_own,
        },
    };
    let mut examined = 0;
    let mut findings = Vec::new();
    for reference in evidence.iter().flat_map(|source| &source.route_references) {
        match (&reference.name, &routes) {
            (Err(reason), _) => undecided.push(Undecided {
                reason,
                locator: Some(reference.locator.clone()),
                source: Some(reference.source.clone()),
            }),
            (Ok(_), None) => {}
            (Ok(name), Some(routes)) => {
                examined += 1;
                if !routes.contains(name) {
                    let (level, doubt) = if reference.routers.iter().all(is_stock) {
                        (Level::Confirmed, None)
                    } else {
                        (Level::Possible, Some("route_method_may_be_overridden"))
                    };
                    findings.push(Finding {
                        check: CHECK,
                        reason: "route_not_loaded",
                        level,
                        doubt,
                        message: None,
                        subject: Some(Identity::new(Kind::Route, name)),
                        source: Some(reference.source.clone()),
                        locator: reference.locator.clone(),
                        registration: None,
                        template_possibly_unused: false,
                    });
                }
            }
        }
    }
    report.finish_check(CHECK, unavailable, examined, findings, undecided);
}

impl Report {
    fn new(php_version: String) -> Self {
        Self {
            environment: ENVIRONMENT,
            php_version,
            findings: Vec::new(),
            total: Totals::default(),
            checks: Vec::new(),
            undecided_templates: Vec::new(),
            suggestions: Vec::new(),
            lost_inputs: Vec::new(),
            diagnostics: ReportDiagnostics {
                environment: ENVIRONMENT,
                checks: Vec::new(),
            },
        }
    }

    fn suggest_php_usages(
        &mut self,
        graph: &Graph,
        event_listeners: &BTreeMap<Key, BTreeSet<Key>>,
    ) {
        let candidates: Vec<_> = self
            .findings
            .iter()
            .filter_map(|finding| {
                let subject = match (finding.check, finding.reason) {
                    ("certain_errors" | "deprecations", _)
                    | ("entity_nullability", "getter_rejects_null") => finding
                        .source
                        .as_ref()
                        .filter(|source| source.kind == Kind::Method),
                    ("event_classes", "event_class_not_constructed") => finding.subject.as_ref(),
                    _ => None,
                }?;
                Some((
                    (finding.check, finding.reason),
                    graph.php_usage_subject(subject)?,
                ))
            })
            .collect();
        let subjects = candidates.iter().map(|(_, subject)| *subject).collect();
        let eligible = graph.php_usage_leads(subjects, event_listeners);
        let mut seen = BTreeSet::new();
        let mut groups = BTreeMap::new();
        for (group, subject) in candidates {
            if !eligible.contains(subject) || !seen.insert((group, subject)) {
                continue;
            }
            let (check, reason) = group;
            let index = *groups.entry(group).or_insert_with(|| {
                let index = self.suggestions.len();
                self.suggestions.push(Suggestion {
                    check: Some(check),
                    reason,
                    count: 0,
                    subject: subject.clone(),
                    first_use: graph.first_php_usage_lead(subject, event_listeners),
                });
                index
            });
            self.suggestions[index].count += 1;
        }
    }

    fn finish_check(
        &mut self,
        check: &'static str,
        unavailable: Option<SourceFailure>,
        examined: usize,
        mut findings: Vec<Finding>,
        mut undecided: Vec<Undecided>,
    ) {
        findings.sort_by(|a, b| {
            (&a.locator, &a.subject, &a.registration).cmp(&(
                &b.locator,
                &b.subject,
                &b.registration,
            ))
        });
        self.findings.extend(findings);

        self.checks.push(Check {
            check,
            status: if unavailable.is_some() {
                Status::Unavailable
            } else {
                Status::Complete
            },
            unavailable,
            examined,
            undecided: undecided_counts(&undecided),
        });

        self.lost_inputs.extend(
            undecided
                .iter()
                .filter(|entry| lost_input(entry.reason))
                .map(|entry| LostInput {
                    check,
                    reason: entry.reason,
                    locator: entry.locator.clone(),
                    event: None,
                }),
        );
        let undecided_count = undecided.len();
        undecided.sort();
        undecided.truncate(UNDECIDED_SAMPLE_LIMIT);
        self.diagnostics.checks.push(CheckDiagnostics {
            check,
            undecided,
            undecided_count,
            undecided_truncated: undecided_count > UNDECIDED_SAMPLE_LIMIT,
        });
    }
}

fn undecided_counts<'a>(entries: impl IntoIterator<Item = &'a Undecided>) -> Vec<UndecidedCount> {
    let mut counts = BTreeMap::<_, usize>::new();
    for entry in entries {
        *counts.entry(entry.reason).or_default() += 1;
    }
    counts
        .into_iter()
        .map(|(reason, count)| UndecidedCount { reason, count })
        .collect()
}
