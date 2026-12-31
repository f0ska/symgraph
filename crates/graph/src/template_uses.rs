//! The code that uses one Twig template, directly or through other templates.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroUsize;

use serde::{Serialize, Serializer};

use crate::{
    Evidence, Identity, Kind, Locator, LookupError, NameCallers, NameOrigin, NamePart, NameText,
    Query, ReportDiagnostics, Template, TemplateUseGroup, UndecidedCount,
    analysis::{templates::decide, unread_application},
    route_callers::{RouteCallers, RouteUse},
    template_links::{Link, LinkBy, Links, twig_path},
};

/// A query that continues where a report or an answer ends.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct Suggestion {
    /// The check of the report. An answer has none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub check: Option<&'static str>,
    pub reason: &'static str,
    /// The number of templates, methods and functions that such a query helps with.
    pub count: usize,
    #[serde(skip)]
    pub query: Query,
    /// The first one of them.
    #[serde(skip)]
    pub subject: Identity,
}

#[derive(Debug, Serialize)]
pub struct TemplateAnswer<'a> {
    pub query: Query,
    pub subject: Identity,
    pub places: Vec<TemplatePlace<'a>>,
    pub total: usize,
    pub groups: GroupCounts,
    pub templates: Vec<TemplateUser<'a>>,
    pub template_total: usize,
    pub undecided: Vec<UndecidedCount>,
    pub truncated: bool,
    /// The caller adds the command of each.
    #[serde(skip)]
    pub suggestions: Vec<Suggestion>,
    #[serde(skip)]
    pub diagnostics: ReportDiagnostics,
}

/// The number of places in each group.
#[derive(Debug, Default, Eq, PartialEq, Serialize)]
pub struct GroupCounts {
    pub loading_site: usize,
    pub named: usize,
    pub possible: usize,
}

/// Code outside project templates from which a chain of names leads to the subject.
#[derive(Debug, Serialize)]
pub struct TemplatePlace<'a> {
    pub group: TemplateUseGroup,
    pub locator: &'a Locator,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<&'a Identity>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub routes: Vec<TemplateRoute<'a>>,
    /// Why the place leads to a template without a written name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none", serialize_with = "written")]
    pub name: Option<&'a NameText>,
    /// The project templates from the place to the subject, each with its name of the next one.
    pub via: Vec<TemplateStep<'a>>,
}

#[derive(Debug, Serialize)]
pub struct TemplateRoute<'a> {
    pub name: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub controller: Option<&'a Identity>,
}

#[derive(Debug, Serialize)]
pub struct TemplateStep<'a> {
    pub locator: &'a Locator,
    #[serde(skip_serializing_if = "Option::is_none", serialize_with = "written")]
    pub name: Option<&'a NameText>,
}

/// A place in another project template that names or can name the subject.
#[derive(Debug, Serialize)]
pub struct TemplateUser<'a> {
    pub group: TemplateUseGroup,
    pub locator: &'a Locator,
    #[serde(skip_serializing_if = "Option::is_none", serialize_with = "written")]
    pub name: Option<&'a NameText>,
    /// The check `templates` reports the template with this place.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub template_possibly_unused: bool,
}

fn written<S: Serializer>(name: &Option<&NameText>, serializer: S) -> Result<S::Ok, S::Error> {
    name.map(NameText::to_string).serialize(serializer)
}

/// Answers which code uses the template that `subject` selects. A subject that starts with `./`
/// is a path, one that starts with `@` is a loader name, and any other can be both. The evidence
/// must be the one of `analyze`, with readable loader roots.
pub fn template_uses<'a>(
    evidence: &'a [Evidence],
    routes_unavailable: bool,
    subject: &str,
    limit: NonZeroUsize,
    offset: usize,
) -> Result<TemplateAnswer<'a>, LookupError> {
    let links = Links::of(evidence);
    let position = select(&links.templates, subject)?;
    let decisions = decide(
        evidence,
        &links,
        unread_application(evidence),
        routes_unavailable,
    );
    let unused = decisions.unused();
    let uses = TemplateUses::new(evidence, &links);
    let found = uses.of(position);

    let mut groups = GroupCounts::default();
    for place in &found.places {
        match place.group {
            TemplateUseGroup::LoadingSite => groups.loading_site += 1,
            TemplateUseGroup::Named => groups.named += 1,
            TemplateUseGroup::Possible => groups.possible += 1,
        }
    }
    let templates: Vec<_> = found
        .templates
        .iter()
        .map(|link| TemplateUser {
            group: link.group,
            locator: link.locator,
            name: possible_name(link),
            template_possibly_unused: twig_path(link.locator)
                .is_some_and(|path| unused.contains(path)),
        })
        .collect();
    let (total, template_total) = (found.places.len(), templates.len());
    let suggestions = uses.suggestions(position, &found);
    let places = found.places.into_iter().skip(offset).take(limit.get());
    let places = places.map(Place::answer).collect();
    let templates = templates.into_iter().skip(offset).take(limit.get());
    let templates = templates.collect();
    let (undecided, diagnostics) = decisions.general_doubts();
    Ok(TemplateAnswer {
        query: Query::References,
        subject: Identity::new(Kind::Template, &links.templates[position].path),
        places,
        total,
        groups,
        templates,
        template_total,
        undecided,
        truncated: total.max(template_total).saturating_sub(offset) > limit.get(),
        suggestions,
        diagnostics,
    })
}

/// The position of the only template that `subject` selects.
fn select(templates: &[&Template], subject: &str) -> Result<usize, LookupError> {
    let path = match subject.strip_prefix("./") {
        Some(path) => Some(path),
        None => (!subject.starts_with('@')).then_some(subject),
    };
    let name = NameText::new([NamePart::Literal(subject.to_owned())]);
    let name = name.complete().filter(|_| !subject.starts_with("./"));
    let found: Vec<_> = templates
        .iter()
        .enumerate()
        .filter(|(_, template)| {
            path == Some(template.path.as_str())
                || name.is_some_and(|name| template.names.contains(name))
        })
        .collect();
    match found.as_slice() {
        [] => Err(LookupError::Unknown),
        [(position, _)] => Ok(*position),
        _ => Err(LookupError::Ambiguous(
            found
                .iter()
                .map(|(_, template)| Identity::new(Kind::Template, &template.path))
                .collect(),
        )),
    }
}

/// The links in the other direction, from a template to the code that names it.
pub(crate) struct TemplateUses<'l, 'a> {
    links: &'l Links<'a>,
    /// The links to each template, with the project template that contains them.
    incoming: Vec<Vec<(Option<usize>, &'l Link<'a>)>>,
    vendor_paths: BTreeMap<&'a str, usize>,
    routes: RouteCallers<'a>,
}

struct Uses<'l, 'a> {
    places: Vec<Place<'l, 'a>>,
    /// One link for each place in another project template.
    templates: Vec<&'l Link<'a>>,
}

struct Place<'l, 'a> {
    /// The group of the whole chain.
    group: TemplateUseGroup,
    link: &'l Link<'a>,
    via: Vec<&'l Link<'a>>,
    routes: BTreeSet<RouteUse<'a>>,
}

impl<'a> Place<'_, 'a> {
    fn source(&self) -> Option<&'a Identity> {
        match self.link.by {
            LinkBy::Name(name) => match &name.origin {
                NameOrigin::Symbol { source, .. } => Some(source),
                _ => None,
            },
            LinkBy::Place(_) => None,
        }
    }

    fn answer(self) -> TemplatePlace<'a> {
        TemplatePlace {
            group: self.group,
            locator: self.link.locator,
            source: self.source(),
            reason: match self.link.by {
                LinkBy::Name(_) => None,
                LinkBy::Place(reason) => Some(reason),
            },
            name: possible_name(self.link),
            routes: self
                .routes
                .into_iter()
                .map(|(name, controller)| TemplateRoute { name, controller })
                .collect(),
            via: self
                .via
                .into_iter()
                .map(|link| TemplateStep {
                    locator: link.locator,
                    name: possible_name(link),
                })
                .collect(),
        }
    }
}

/// The name of a link that only can open its template.
fn possible_name<'a>(link: &Link<'a>) -> Option<&'a NameText> {
    match link.by {
        LinkBy::Name(name) if !link.is_certain() => Some(&name.text),
        _ => None,
    }
}

/// Decides between links at one locator. Two names that open the same template are equal.
fn strength<'a>(link: &Link<'a>) -> Strength<'a> {
    let name = possible_name(link).map(|name| (Reverse(link.known_length()), name));
    (link.group, name)
}

type Strength<'a> = (TemplateUseGroup, Option<(Reverse<usize>, &'a NameText)>);

/// The order of chains with the same number of templates.
type ChainOrder<'a> = (Vec<&'a Locator>, Vec<Strength<'a>>);

fn chain_order<'a>(chain: &[&Link<'a>]) -> ChainOrder<'a> {
    (
        chain.iter().map(|link| link.locator).collect(),
        chain.iter().map(|link| strength(link)).collect(),
    )
}

impl<'l, 'a> TemplateUses<'l, 'a> {
    pub(crate) fn new(evidence: &'a [Evidence], links: &'l Links<'a>) -> Self {
        let mut incoming: Vec<_> = links.templates.iter().map(|_| Vec::new()).collect();
        let inside = links
            .inside
            .iter()
            .enumerate()
            .map(|(template, links)| (Some(template), links));
        for (container, links) in std::iter::once((None, &links.outside)).chain(inside) {
            for link in links {
                incoming[link.template].push((container, link));
            }
        }
        let vendor = links
            .templates
            .iter()
            .enumerate()
            .skip(links.project().len());
        Self {
            incoming,
            vendor_paths: vendor
                .map(|(position, template)| (template.path.as_str(), position))
                .collect(),
            routes: RouteCallers::of(evidence),
            links,
        }
    }

    fn of(&self, subject: usize) -> Uses<'l, 'a> {
        let mut users = BTreeMap::<_, &Link<'_>>::new();
        for &(container, link) in &self.incoming[subject] {
            if container.is_some_and(|container| container != subject) {
                let user = users.entry(link.locator).or_insert(link);
                if strength(link) < strength(user) {
                    *user = link;
                }
            }
        }
        let mut templates: Vec<_> = users.into_values().collect();
        templates.sort_by_key(|link| (link.group, link.locator));
        Uses {
            places: self.places(subject),
            templates,
        }
    }

    fn places(&self, subject: usize) -> Vec<Place<'l, 'a>> {
        let own_path = self.links.templates[subject].path.as_str();
        // For each locator, the best chain and the routes of every chain of its group.
        let mut places = BTreeMap::<_, (_, Place<'_, '_>)>::new();
        for group in [
            TemplateUseGroup::LoadingSite,
            TemplateUseGroup::Named,
            TemplateUseGroup::Possible,
        ] {
            for (&template, via) in &self.chains(subject, group) {
                for &(container, link) in &self.incoming[template] {
                    // A vendor template that names itself adds nothing.
                    let is_own = matches!(link.by, LinkBy::Name(_))
                        && twig_path(link.locator) == Some(own_path);
                    if container.is_some() || link.group > group || is_own {
                        continue;
                    }
                    let mut chain = vec![link];
                    chain.extend(via);
                    let rank = (via.len(), chain_order(&chain));
                    let (best, place) = places.entry(link.locator).or_insert_with(|| {
                        let place = Place {
                            group,
                            link,
                            via: via.clone(),
                            routes: BTreeSet::new(),
                        };
                        (rank.clone(), place)
                    });
                    if place.group < group {
                        continue;
                    }
                    place.routes.extend(self.routes(link));
                    if rank < *best {
                        *best = rank;
                        place.link = link;
                        place.via.clone_from(via);
                    }
                }
            }
        }
        let mut places: Vec<_> = places.into_values().map(|(_, place)| place).collect();
        places.sort_by_key(|place| (place.group, place.via.len(), place.link.locator));
        places
    }

    /// The best chain from every template to `subject` over links of `weakest` or a stronger
    /// group: with the fewest templates, then the first in locator order.
    fn chains(
        &self,
        subject: usize,
        weakest: TemplateUseGroup,
    ) -> BTreeMap<usize, Vec<&'l Link<'a>>> {
        let mut chains = BTreeMap::from([(subject, Vec::new())]);
        let mut open = vec![subject];
        while !open.is_empty() {
            let mut next = BTreeMap::<usize, Vec<&Link<'_>>>::new();
            for template in open {
                for &(container, link) in &self.incoming[template] {
                    let Some(container) = container.filter(|container| {
                        link.group <= weakest && !chains.contains_key(container)
                    }) else {
                        continue;
                    };
                    let mut chain = vec![link];
                    chain.extend(&chains[&template]);
                    let is_better = next
                        .get(&container)
                        .is_none_or(|known| chain_order(&chain) < chain_order(known));
                    if is_better {
                        next.insert(container, chain);
                    }
                }
            }
            open = next.keys().copied().collect();
            chains.extend(next);
        }
        chains
    }

    fn routes(&self, link: &Link<'a>) -> BTreeSet<RouteUse<'a>> {
        let LinkBy::Name(name) = link.by else {
            return BTreeSet::new();
        };
        match &name.origin {
            NameOrigin::Place => BTreeSet::new(),
            // Only an attribute of the class loads a template outside a method.
            NameOrigin::Symbol { source, .. }
                if source.kind == Kind::Class && name.loading_site =>
            {
                self.routes.of_class(source)
            }
            NameOrigin::Route(route) => [self.routes.route(route)].into(),
            NameOrigin::Symbol { callers, .. } if link.is_certain() => {
                self.routes.reaching(callers)
            }
            // Nothing shows which calls give the rest of the name.
            NameOrigin::Symbol { source, .. } => self.routes.reaching(&NameCallers {
                run: [source.clone()].into(),
                ..NameCallers::default()
            }),
        }
    }

    /// Whether the uses of the project template at `path` have a place, another template or a
    /// route beside the `place` and the template `user` that the report names.
    pub(crate) fn add_to(&self, path: &str, place: Option<&Locator>, user: Option<&str>) -> bool {
        let project = self.links.project();
        let Ok(subject) = project.binary_search_by(|template| template.path.as_str().cmp(path))
        else {
            return false;
        };
        let uses = self.of(subject);
        let user = user.or_else(|| twig_path(place?));
        let is_other = |link: &&Link<'_>| twig_path(link.locator) != user;
        uses.templates.iter().any(is_other)
            || uses.places.iter().any(|found| {
                Some(found.link.locator) != place
                    || !found.routes.is_empty()
                    || found.via.iter().any(is_other)
            })
    }

    /// How to go further from the places of an answer.
    fn suggestions(&self, subject: usize, uses: &Uses<'l, 'a>) -> Vec<Suggestion> {
        let known: BTreeSet<_> = uses
            .places
            .iter()
            .flat_map(|place| place.via.iter().chain([&place.link]))
            .chain(&uses.templates)
            .map(|link| link.locator)
            .collect();
        let subject = self.links.templates[subject].path.as_str();
        let mut vendor = Vec::new();
        let mut callables = Vec::new();
        for place in &uses.places {
            // A vendor template that the subject replaces does not name it.
            let template = matches!(place.link.by, LinkBy::Name(_))
                .then(|| self.vendor_paths.get(twig_path(place.link.locator)?))
                .flatten();
            if let Some(&template) = template
                && !vendor.contains(&template)
            {
                vendor.push(template);
            }
            if let Some(source) = place.source()
                && place.routes.is_empty()
                && matches!(source.kind, Kind::Method | Kind::Function)
                && self.routes.is_called(source)
                && !callables.contains(&source)
            {
                callables.push(source);
            }
        }
        vendor.retain(|&template| {
            let own = self.of(template);
            let places = own.places.iter().map(|place| place.link);
            places.chain(own.templates).any(|link| {
                !known.contains(link.locator) && twig_path(link.locator) != Some(subject)
            })
        });
        let suggestion = |reason, count, query, subject| Suggestion {
            check: None,
            reason,
            count,
            query,
            subject,
        };
        let vendor = vendor.first().map(|&template| {
            let subject = Identity::new(Kind::Template, &self.links.templates[template].path);
            suggestion("vendor_template", vendor.len(), Query::References, subject)
        });
        let callable = callables.first().map(|&callable| {
            let count = callables.len();
            suggestion(
                "method_without_route",
                count,
                Query::Callers,
                callable.clone(),
            )
        });
        vendor.into_iter().chain(callable).collect()
    }
}
