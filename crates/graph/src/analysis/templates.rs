//! Twig templates that no visible code uses, and the chains of names that decide it.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};

use crate::{Evidence, Identity, Kind, Locator, SourceFailure, Template, TemplateName};

use super::{Finding, Level, Report, Undecided, UndecidedEntry};

const CHECK: &str = "templates";

/// Starts at the names outside project templates and follows the names in every template that is
/// reached. A template that only unused templates name is therefore unused too.
pub(super) fn check(
    evidence: &[Evidence],
    unread: Vec<Undecided>,
    routes_unavailable: bool,
    report: &mut Report,
) {
    let unavailable: Option<SourceFailure> = evidence
        .iter()
        .find_map(|source| source.twig_failure.clone());
    let index = Index::of(evidence);
    let names = Names::of(evidence, &index);
    let certain = names.certain(index.templates.len());
    let doubts = names.doubts(&index, &certain);
    let is_possible = |template: usize| certain[template] || doubts[template].is_some();

    let mut findings = Vec::new();
    let mut undecided = Vec::new();
    for (position, template) in index.templates.iter().enumerate() {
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
        let user = names.first_user(position);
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
            subject: user.map(|user| Identity::new(Kind::File, &index.templates[user].path)),
            source: Some(file),
            locator: Locator::Twig {
                path: template.path.clone(),
                line: 1,
            },
            registration: None,
            template_possibly_unused: false,
        });
    }
    let examined = certain.iter().filter(|&&is_certain| is_certain).count() + findings.len();

    let gaps = evidence
        .iter()
        .flat_map(|source| source.route_gaps.iter().chain(&source.development_gaps))
        .map(super::unread_input);
    let sites = evidence
        .iter()
        .flat_map(|source| &source.undecided_template_names)
        .filter(|site| {
            // A site in a template that nothing uses loads nothing.
            index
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
    report.finish_check(CHECK, unavailable, examined, findings, undecided);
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

fn twig_path(locator: &Locator) -> Option<&str> {
    match locator {
        Locator::Twig { path, .. } => Some(path),
        _ => None,
    }
}

/// The templates of the project by path and by loader name.
struct Index<'a> {
    templates: Vec<&'a Template>,
    paths: BTreeMap<&'a str, usize>,
    names: BTreeMap<&'a str, usize>,
    others: BTreeSet<&'a str>,
}

impl<'a> Index<'a> {
    fn of(evidence: &'a [Evidence]) -> Self {
        let mut templates: Vec<_> = evidence
            .iter()
            .flat_map(|source| &source.templates)
            .collect();
        templates.sort();
        let entries = || templates.iter().copied().enumerate();
        Self {
            paths: entries()
                .map(|(position, template)| (template.path.as_str(), position))
                .collect(),
            names: entries()
                .flat_map(|(position, template)| {
                    template
                        .names
                        .iter()
                        .map(move |name| (name.as_str(), position))
                })
                .collect(),
            others: evidence
                .iter()
                .flat_map(|source| &source.other_template_names)
                .map(String::as_str)
                .collect(),
            templates,
        }
    }

    /// The project template that contains the place.
    fn template_of(&self, locator: Option<&Locator>) -> Option<usize> {
        self.paths.get(twig_path(locator?)?).copied()
    }

    /// The template that `name` opens.
    fn used(&self, name: &TemplateName) -> Option<usize> {
        self.names.get(name.text.complete()?).copied()
    }

    /// The templates that `name` can open, depending on what its text does not show.
    fn possible(&self, name: &TemplateName) -> BTreeSet<usize> {
        let text = &name.text;
        let start = text.literal_start();
        // A stock loading site opens exactly its complete name.
        let is_start = !text.ends_in_twig()
            && text.can_name_template(false)
            && !(name.loading_site && text.complete().is_some());
        let is_whole = text.complete().is_none() && (text.ends_in_twig() || name.loading_site);
        let mut found = BTreeSet::new();
        match text.complete() {
            Some(complete) if text.ends_in_twig() => {
                if !name.exact && !self.others.contains(complete) {
                    let end = format!("/{complete}");
                    found.extend(
                        self.names
                            .iter()
                            .filter(|(name, _)| name.ends_with(&end))
                            .map(|(_, &template)| template),
                    );
                }
            }
            _ => found.extend(
                self.names
                    .range(start..)
                    .take_while(|(name, _)| name.starts_with(start))
                    .filter(|(name, _)| {
                        is_whole && text.can_equal(name) || is_start && text.can_start(name)
                    })
                    .map(|(_, &template)| template),
            ),
        }
        found
    }
}

/// What one origin names.
#[derive(Default)]
struct Uses<'a> {
    certain: BTreeSet<usize>,
    possible: Vec<(&'a TemplateName, BTreeSet<usize>)>,
}

impl Uses<'_> {
    fn all(&self) -> impl Iterator<Item = usize> {
        self.certain
            .iter()
            .chain(self.possible.iter().flat_map(|(_, templates)| templates))
            .copied()
    }
}

struct Names<'a> {
    /// The uses outside project templates. A vendor template counts as used.
    outside: Uses<'a>,
    /// The uses in each project template.
    templates: Vec<Uses<'a>>,
}

/// The first link of a chain to a template that is not certain.
struct Doubt<'a> {
    reason: &'static str,
    locator: &'a Locator,
}

impl<'a> Names<'a> {
    fn of(evidence: &'a [Evidence], index: &Index<'_>) -> Self {
        let mut names = Self {
            outside: Uses::default(),
            templates: index.templates.iter().map(|_| Uses::default()).collect(),
        };
        for name in evidence.iter().flat_map(|source| &source.template_names) {
            let uses = match index.template_of(Some(&name.locator)) {
                Some(template) => &mut names.templates[template],
                None => &mut names.outside,
            };
            if let Some(template) = index.used(name) {
                uses.certain.insert(template);
                continue;
            }
            let possible = index.possible(name);
            if !possible.is_empty() {
                uses.possible.push((name, possible));
            }
        }
        names
    }

    fn certain(&self, count: usize) -> Vec<bool> {
        let mut reached = vec![false; count];
        let mut open: Vec<_> = self.outside.certain.iter().copied().collect();
        while let Some(template) = open.pop() {
            if !std::mem::replace(&mut reached[template], true) {
                open.extend(&self.templates[template].certain);
            }
        }
        reached
    }

    /// The doubt of each template that only an uncertain link reaches.
    fn doubts(&self, index: &Index<'a>, certain: &[bool]) -> Vec<Option<Doubt<'a>>> {
        const OVERRIDE: &str = "vendor_template_overridden";
        const COMPONENT: &str = "component_template";
        // The narrowest link comes first. One that concerns a single template is the narrowest.
        let mut links = Vec::new();
        let reached = self
            .templates
            .iter()
            .zip(certain)
            .filter_map(|(uses, &is_certain)| is_certain.then_some(uses));
        for (name, templates) in std::iter::once(&self.outside)
            .chain(reached)
            .flat_map(|uses| &uses.possible)
        {
            let width = Reverse(name.text.literal_length());
            links.extend(
                templates
                    .iter()
                    .map(|&template| (width, "template_name_dynamic", &name.locator, template)),
            );
        }
        for (position, &template) in index.templates.iter().enumerate() {
            for (reason, locator) in [
                (OVERRIDE, &template.replaces),
                (COMPONENT, &template.component_finder),
            ] {
                links.extend(
                    locator
                        .iter()
                        .map(|locator| (Reverse(usize::MAX), reason, locator, position)),
                );
            }
        }
        links.sort();
        let mut doubts: Vec<_> = certain.iter().map(|_| None).collect();
        for (_, reason, locator, template) in links {
            let mut open = vec![template];
            while let Some(template) = open.pop() {
                if !certain[template] && doubts[template].is_none() {
                    doubts[template] = Some(Doubt { reason, locator });
                    open.extend(self.templates[template].all());
                }
            }
        }
        doubts
    }

    /// The first other template by path that names `template` or can name it.
    fn first_user(&self, template: usize) -> Option<usize> {
        self.templates
            .iter()
            .enumerate()
            .position(|(user, uses)| user != template && uses.all().any(|named| named == template))
    }
}
