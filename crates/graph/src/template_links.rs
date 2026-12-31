//! Which template a name opens or can open, and which template contains a name.
//!
//! The check `templates` and the query for the uses of a template take their links from here.

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;

use crate::{Evidence, Locator, Template, TemplateName};

/// How far the code shows that a link opens its template. A chain has the group of its weakest
/// link, which is the last one in this order.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TemplateUseGroup {
    /// The template argument of a stock Symfony or Twig call, tag or attribute is exactly the
    /// name.
    LoadingSite,
    /// Exactly the name stands anywhere else.
    Named,
    /// The text can be the name, or the file can be opened without a written name.
    Possible,
}

pub(crate) struct Link<'a> {
    pub(crate) group: TemplateUseGroup,
    pub(crate) by: LinkBy<'a>,
    pub(crate) locator: &'a Locator,
    /// The position of the opened template in [`Links::templates`].
    pub(crate) template: usize,
}

#[derive(Clone, Copy)]
pub(crate) enum LinkBy<'a> {
    Name(&'a TemplateName),
    /// Symfony opens the file by its place, for this reason of an undecided template.
    Place(&'static str),
}

impl Link<'_> {
    pub(crate) fn is_certain(&self) -> bool {
        self.group != TemplateUseGroup::Possible
    }

    /// The amount of known text. A link that concerns a single template has the most.
    pub(crate) fn known_length(&self) -> usize {
        match self.by {
            LinkBy::Name(name) => name.text.literal_length(),
            LinkBy::Place(_) => usize::MAX,
        }
    }
}

pub(crate) struct Links<'a> {
    /// The project templates by path, then the vendor templates by path.
    pub(crate) templates: Vec<&'a Template>,
    /// The links in code outside project templates, vendor templates included.
    pub(crate) outside: Vec<Link<'a>>,
    /// The links in each project template.
    pub(crate) inside: Vec<Vec<Link<'a>>>,
    project_paths: BTreeMap<&'a str, usize>,
}

impl<'a> Links<'a> {
    pub(crate) fn of(evidence: &'a [Evidence]) -> Self {
        let index = Index::of(evidence);
        let project_paths: BTreeMap<_, _> = index.templates[..index.project]
            .iter()
            .enumerate()
            .map(|(position, template)| (template.path.as_str(), position))
            .collect();
        let mut links = Self {
            outside: Vec::new(),
            inside: (0..index.project).map(|_| Vec::new()).collect(),
            project_paths,
            templates: Vec::new(),
        };
        for name in evidence.iter().flat_map(|source| &source.template_names) {
            let used = index.used(name);
            let certain = used.map(|template| {
                let group = if name.loading_site {
                    TemplateUseGroup::LoadingSite
                } else {
                    TemplateUseGroup::Named
                };
                (group, template)
            });
            // A name that opens a vendor template can still be the start of other names.
            let possible = match used {
                Some(template) if template < index.project => BTreeSet::new(),
                _ => index.possible(name),
            };
            let possible = possible
                .into_iter()
                .filter(|&template| used != Some(template))
                .map(|template| (TemplateUseGroup::Possible, template));
            let container = match links.template_of(Some(&name.locator)) {
                Some(template) => &mut links.inside[template],
                None => &mut links.outside,
            };
            container.extend(
                certain
                    .into_iter()
                    .chain(possible)
                    .map(|(group, template)| Link {
                        group,
                        by: LinkBy::Name(name),
                        locator: &name.locator,
                        template,
                    }),
            );
        }
        for (template, file) in index.templates.iter().enumerate() {
            for (reason, locator) in [
                ("vendor_template_overridden", &file.replaces),
                ("component_template", &file.component_finder),
            ] {
                links.outside.extend(locator.iter().map(|locator| Link {
                    group: TemplateUseGroup::Possible,
                    by: LinkBy::Place(reason),
                    locator,
                    template,
                }));
            }
        }
        links.templates = index.templates;
        links
    }

    pub(crate) fn project(&self) -> &[&'a Template] {
        &self.templates[..self.inside.len()]
    }

    /// The links in `template`. Those of a vendor template are in `outside`.
    pub(crate) fn inside(&self, template: usize) -> &[Link<'a>] {
        self.inside.get(template).map_or(&[], Vec::as_slice)
    }

    /// The project template that contains the place.
    pub(crate) fn template_of(&self, locator: Option<&Locator>) -> Option<usize> {
        self.project_paths.get(twig_path(locator?)?).copied()
    }
}

pub(crate) fn twig_path(locator: &Locator) -> Option<&str> {
    match locator {
        Locator::Twig { path, .. } => Some(path),
        _ => None,
    }
}

/// The templates by loader name.
struct Index<'a> {
    templates: Vec<&'a Template>,
    /// The number of project templates, which come first.
    project: usize,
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
        let project = templates.len();
        templates.extend(evidence.iter().flat_map(|source| &source.vendor_templates));
        templates[project..].sort();
        Self {
            names: templates
                .iter()
                .enumerate()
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
            project,
            templates,
        }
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
