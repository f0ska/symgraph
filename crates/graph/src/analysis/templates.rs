//! Twig templates that no visible code uses, and the chains of names that decide it.

use std::cmp::Reverse;
use std::collections::BTreeSet;

use crate::{
    Evidence, Identity, Kind, Locator, Query, SourceFailure, Suggestion,
    template_links::{Link, LinkBy, Links, twig_path},
    template_uses::TemplateUses,
};

use super::{Finding, Level, Report, ReportDiagnostics, Undecided, UndecidedCount, UndecidedEntry};

const CHECK: &str = "templates";

/// Which templates are unused, and what prevents a decision.
pub(crate) struct Decisions {
    examined: usize,
    findings: Vec<Finding>,
    undecided: Vec<UndecidedEntry>,
}

pub(super) fn check(
    evidence: &[Evidence],
    unread: Vec<Undecided>,
    routes_unavailable: bool,
    report: &mut Report,
) {
    let unavailable: Option<SourceFailure> = evidence
        .iter()
        .find_map(|source| source.twig_failure.clone());
    let links = Links::of(evidence);
    let decisions = decide(evidence, &links, unread, routes_unavailable);
    report
        .suggestions
        .extend(suggestions(evidence, &links, &decisions));
    report.finish_check(
        CHECK,
        unavailable,
        decisions.examined,
        decisions.findings,
        decisions.undecided,
    );
}

/// Starts at the names outside project templates and follows the names in every template that is
/// reached. A template that only unused templates name is therefore unused too.
pub(crate) fn decide(
    evidence: &[Evidence],
    links: &Links<'_>,
    unread: Vec<Undecided>,
    routes_unavailable: bool,
) -> Decisions {
    let certain = certain(links);
    let doubts = doubts(links, &certain);
    let is_possible = |template: usize| certain[template] || doubts[template].is_some();

    let mut findings = Vec::new();
    let mut undecided = Vec::new();
    let project = links.project();
    for (position, template) in project.iter().enumerate() {
        if certain[position] {
            continue;
        }
        let file = Identity::new(Kind::File, &template.path);
        if let Some(doubt) = &doubts[position] {
            undecided.push(UndecidedEntry {
                subject: Some(file),
                entry: Undecided {
                    reason: doubt.reason,
                    locator: Some(doubt.locator.clone()),
                    source: None,
                },
            });
            continue;
        }
        // Every template that names this one is unused too.
        let user = first_user(links, position);
        findings.push(Finding {
            check: CHECK,
            reason: if user.is_some() {
                "template_used_only_by_unused"
            } else {
                "template_not_used"
            },
            level: Level::Possible,
            doubt: Some("use_not_visible"),
            message: None,
            subject: user.map(|user| Identity::new(Kind::File, &project[user].path)),
            source: Some(file),
            locator: Locator::Twig {
                path: template.path.clone(),
                line: 1,
            },
            registration: None,
            template_possibly_unused: false,
        });
    }
    let examined = project.len() - undecided.len();

    let gaps = evidence
        .iter()
        .flat_map(|source| source.route_gaps.iter().chain(&source.development_gaps))
        .map(super::unread_input);
    let sites = evidence
        .iter()
        .flat_map(|source| &source.undecided_template_names)
        .filter(|site| {
            // A site in a template that nothing uses loads nothing.
            links
                .template_of(site.locator.as_ref())
                .is_none_or(is_possible)
        })
        .cloned();
    let router = routes_unavailable.then_some(Undecided {
        reason: "router_export_unavailable",
        locator: None,
        source: None,
    });
    undecided.extend(
        unread
            .into_iter()
            .chain(gaps)
            .chain(sites)
            .chain(router)
            .map(UndecidedEntry::from),
    );
    Decisions {
        examined,
        findings,
        undecided,
    }
}

impl Decisions {
    /// The paths of the templates that the check reports.
    pub(crate) fn unused(&self) -> BTreeSet<&str> {
        self.findings
            .iter()
            .filter_map(|finding| twig_path(&finding.locator))
            .collect()
    }

    /// What can hide a use of any template, as counts and as the diagnostics of the check.
    pub(crate) fn general_doubts(self) -> (Vec<UndecidedCount>, ReportDiagnostics) {
        let mut report = Report::new(&[], String::new());
        let entries = self
            .undecided
            .into_iter()
            .filter(|entry| entry.subject.is_none())
            .collect();
        report.finish_check(CHECK, None, 0, Vec::new(), entries);
        let counts = report.checks.remove(0).undecided;
        (counts, report.diagnostics)
    }
}

/// One suggestion for each reason with a template whose uses say more than the report.
fn suggestions(evidence: &[Evidence], links: &Links<'_>, decisions: &Decisions) -> Vec<Suggestion> {
    let mut suggestions: Vec<Suggestion> = Vec::new();
    let findings = decisions
        .findings
        .iter()
        .filter(|finding| finding.subject.is_some())
        .map(|finding| (finding.reason, &finding.source, None, &finding.subject));
    let undecided = decisions.undecided.iter().map(|entry| {
        (
            entry.entry.reason,
            &entry.subject,
            entry.entry.locator.as_ref(),
            &None,
        )
    });
    let mut uses = None;
    for (reason, template, place, user) in findings.chain(undecided) {
        let Some(path) = template.as_ref().map(|template| template.name.as_str()) else {
            continue;
        };
        let uses = uses.get_or_insert_with(|| TemplateUses::new(evidence, links));
        let user = user.as_ref().map(|user| user.name.as_str());
        if !uses.add_to(path, place, user) {
            continue;
        }
        match suggestions.iter_mut().find(|known| known.reason == reason) {
            Some(known) => known.count += 1,
            None => suggestions.push(Suggestion {
                check: Some(CHECK),
                reason,
                count: 1,
                query: Query::References,
                subject: Identity::new(Kind::Template, path),
            }),
        }
    }
    suggestions
}

/// Marks the findings of the other checks in templates that this check reports.
pub(super) fn mark_findings(findings: &mut [Finding]) {
    let unused: BTreeSet<_> = findings
        .iter()
        .filter(|finding| finding.check == CHECK)
        .filter_map(|finding| twig_path(&finding.locator))
        .map(str::to_owned)
        .collect();
    for finding in findings.iter_mut().filter(|finding| finding.check != CHECK) {
        finding.template_possibly_unused =
            twig_path(&finding.locator).is_some_and(|path| unused.contains(path));
    }
}

/// The first link of a chain to a template that is not certain.
struct Doubt<'a> {
    reason: &'static str,
    locator: &'a Locator,
}

fn certain(links: &Links<'_>) -> Vec<bool> {
    let certain = |links: &[Link<'_>]| -> Vec<usize> {
        let links = links.iter().filter(|link| link.is_certain());
        links.map(|link| link.template).collect()
    };
    let mut reached = vec![false; links.templates.len()];
    let mut open = certain(&links.outside);
    while let Some(template) = open.pop() {
        if !std::mem::replace(&mut reached[template], true) {
            open.extend(certain(links.inside(template)));
        }
    }
    reached
}

/// The doubt of each template that only an uncertain link reaches.
fn doubts<'a>(links: &Links<'a>, certain: &[bool]) -> Vec<Option<Doubt<'a>>> {
    let reached = links
        .inside
        .iter()
        .zip(certain)
        .filter_map(|(inside, &is_certain)| is_certain.then_some(inside));
    // The narrowest link comes first.
    let mut possible: Vec<_> = std::iter::once(&links.outside)
        .chain(reached)
        .flatten()
        .filter(|link| !link.is_certain())
        .map(|link| {
            let reason = match link.by {
                LinkBy::Name(_) => "template_name_dynamic",
                LinkBy::Place(reason) => reason,
            };
            let width = Reverse(link.known_length());
            (width, reason, link.locator, link.template)
        })
        .collect();
    possible.sort();
    let mut doubts: Vec<_> = certain.iter().map(|_| None).collect();
    for (_, reason, locator, template) in possible {
        let mut open = vec![template];
        while let Some(template) = open.pop() {
            if !certain[template] && doubts[template].is_none() {
                doubts[template] = Some(Doubt { reason, locator });
                open.extend(links.inside(template).iter().map(|link| link.template));
            }
        }
    }
    doubts
}

/// The first other template by path that names `template` or can name it.
fn first_user(links: &Links<'_>, template: usize) -> Option<usize> {
    links.inside.iter().enumerate().position(|(user, inside)| {
        user != template && inside.iter().any(|link| link.template == template)
    })
}
