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

use crate::{ENVIRONMENT, Evidence, Gap, Identity, Kind, Locator, SourceFailure, Suggestion};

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

/// An undecided entry in the diagnostics of a check.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct UndecidedEntry {
    #[serde(flatten)]
    pub entry: Undecided,
    /// The template whose use is undecided. Entries with a template are always listed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subject: Option<Identity>,
}

impl From<Undecided> for UndecidedEntry {
    fn from(entry: Undecided) -> Self {
        Self {
            entry,
            subject: None,
        }
    }
}

#[derive(Debug, Serialize)]
pub struct CheckDiagnostics {
    pub check: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unavailable: Option<SourceFailure>,
    /// Every entry with a template, then a sample of the others.
    pub undecided: Vec<UndecidedEntry>,
    pub undecided_count: usize,
    pub undecided_truncated: bool,
}

#[derive(Debug, Serialize)]
pub struct ReportDiagnostics {
    pub environment: &'static str,
    /// Why no Twig template was read. The route check still reports PHP references, and the
    /// check `templates` is unavailable.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub twig_unavailable: Option<SourceFailure>,
    pub checks: Vec<CheckDiagnostics>,
}

#[derive(Debug, Serialize)]
pub struct Report {
    pub environment: &'static str,
    /// The PHP version that the application PHP was analyzed for.
    pub php_version: String,
    pub findings: Vec<Finding>,
    pub total: Totals,
    pub checks: Vec<Check>,
    /// Queries that say more than the findings and the undecided entries. The caller adds the
    /// command of each.
    #[serde(skip)]
    pub suggestions: Vec<Suggestion>,
    #[serde(skip)]
    pub diagnostics: ReportDiagnostics,
}

/// Runs every check. Configuration that cannot be read makes only its own check unavailable.
pub fn analyze(
    evidence: &[Evidence],
    routes: Result<BTreeSet<String>, SourceFailure>,
    php_version: String,
) -> Report {
    let mut report = Report::new(evidence, php_version);
    let unread = unread_application(evidence);
    let routes_unavailable = routes.is_err();
    check_routes(evidence, routes, unread.clone(), &mut report);
    workflows::check(evidence, unread.clone(), &mut report);
    events::check(evidence, unread.clone(), &mut report);
    deprecations::check(evidence, unread.clone(), &mut report);
    entities::check(evidence, unread.clone(), &mut report);
    certain_errors::check(evidence, unread.clone(), &mut report);
    templates::check(evidence, unread, routes_unavailable, &mut report);
    templates::mark_findings(&mut report.findings);
    for finding in &report.findings {
        match finding.level {
            Level::Confirmed => report.total.confirmed += 1,
            Level::Possible => report.total.possible += 1,
            Level::Deprecated => report.total.deprecated += 1,
        }
    }
    report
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
                    findings.push(Finding {
                        check: CHECK,
                        reason: "route_not_loaded",
                        level: Level::Confirmed,
                        doubt: None,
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
    fn new(evidence: &[Evidence], php_version: String) -> Self {
        Self {
            environment: ENVIRONMENT,
            php_version,
            findings: Vec::new(),
            total: Totals::default(),
            checks: Vec::new(),
            suggestions: Vec::new(),
            diagnostics: ReportDiagnostics {
                environment: ENVIRONMENT,
                twig_unavailable: evidence
                    .iter()
                    .find_map(|source| source.twig_failure.clone()),
                checks: Vec::new(),
            },
        }
    }

    fn finish_check(
        &mut self,
        check: &'static str,
        unavailable: Option<SourceFailure>,
        examined: usize,
        mut findings: Vec<Finding>,
        undecided: Vec<impl Into<UndecidedEntry>>,
    ) {
        findings.sort_by(|a, b| {
            (&a.locator, &a.subject, &a.registration).cmp(&(
                &b.locator,
                &b.subject,
                &b.registration,
            ))
        });
        self.findings.extend(findings);

        let undecided: Vec<UndecidedEntry> = undecided.into_iter().map(Into::into).collect();
        let mut counts = BTreeMap::<_, usize>::new();
        for undecided in &undecided {
            *counts.entry(undecided.entry.reason).or_default() += 1;
        }
        self.checks.push(Check {
            check,
            status: if unavailable.is_some() {
                Status::Unavailable
            } else {
                Status::Complete
            },
            examined,
            undecided: counts
                .into_iter()
                .map(|(reason, count)| UndecidedCount { reason, count })
                .collect(),
        });

        let undecided_count = undecided.len();
        let (mut listed, mut sample): (Vec<_>, Vec<_>) = undecided
            .into_iter()
            .partition(|undecided| undecided.subject.is_some());
        listed.sort_by(|a, b| (&a.subject, &a.entry).cmp(&(&b.subject, &b.entry)));
        sample.sort();
        let is_truncated = sample.len() > UNDECIDED_SAMPLE_LIMIT;
        sample.truncate(UNDECIDED_SAMPLE_LIMIT);
        listed.extend(sample);
        self.diagnostics.checks.push(CheckDiagnostics {
            check,
            unavailable,
            undecided: listed,
            undecided_count,
            undecided_truncated: is_truncated,
        });
    }
}
