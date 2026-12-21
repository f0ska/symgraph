use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroUsize;

use super::*;

type Key = (Kind, String, Option<String>);

#[derive(Eq, Ord, PartialEq, PartialOrd)]
struct GapScope {
    producer: Producer,
    relation: Option<Relation>,
    owner: Option<Key>,
    target_kind: Option<Kind>,
    possible_targets: Option<BTreeSet<Key>>,
    separate_dispatcher: bool,
}

fn key(identity: &Identity) -> Key {
    let name = match identity.kind {
        Kind::Class | Kind::Method | Kind::Function => {
            identity.name.trim_start_matches('\\').to_ascii_lowercase()
        }
        _ => identity.name.clone(),
    };
    (identity.kind.clone(), name, None)
}

fn target_key(details: &Details, identity: &Identity) -> Key {
    let mut key = key(identity);
    if details.separate_dispatcher {
        key.2.clone_from(&details.dispatcher);
    }
    key
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Query {
    References,
    Dependencies,
    Callers,
    Origins,
}

#[derive(Debug, PartialEq, Eq)]
pub enum LookupError {
    Unknown,
    Ambiguous(Vec<Identity>),
    NotCallable,
}

#[derive(Serialize)]
pub struct Answer<'a> {
    pub query: Query,
    pub subject: &'a Identity,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub incomplete_sources: Vec<Producer>,
    pub occurrences: Vec<Match<'a>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub registrations: Vec<Match<'a>>,
    pub unresolved_count: usize,
    pub total: usize,
    pub truncated: bool,
}

#[derive(Serialize)]
pub struct Match<'a> {
    pub relation: Relation,
    pub source: &'a Identity,
    pub targets: Vec<MatchedTarget<'a>>,
    pub locator: &'a Locator,
    pub producer: Producer,
    #[serde(skip_serializing_if = "Details::is_empty")]
    pub details: &'a Details,
    pub resolution: &'static str,
}

#[derive(Serialize)]
pub struct MatchedTarget<'a> {
    #[serde(flatten)]
    pub target: &'a Target,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub declaration: Option<&'a Locator>,
}

#[derive(Serialize)]
pub struct CoverageSummary {
    #[serde(flatten)]
    pub source: Coverage,
    pub gap_count: usize,
    pub gaps_truncated: bool,
}

#[derive(Serialize)]
pub struct Diagnostics<'a> {
    pub environment: &'static str,
    pub covered_roots: Vec<&'a str>,
    pub coverage: &'a [CoverageSummary],
}

pub struct Graph {
    identities: BTreeMap<Key, Declaration>,
    occurrences: Vec<Occurrence>,
    inherited_methods: BTreeMap<Key, Key>,
    coverage: Vec<CoverageSummary>,
    gap_scopes: BTreeSet<GapScope>,
}

impl Graph {
    pub fn new(sources: impl IntoIterator<Item = Evidence>) -> Self {
        let mut nodes = Vec::new();
        let mut occurrences = Vec::new();
        let mut coverage = Vec::new();
        let mut inherited_methods = Vec::new();

        for source in sources {
            nodes.extend(source.declarations);
            occurrences.extend(source.occurrences);
            inherited_methods.extend(source.inherited_methods);
            coverage.extend(source.coverage);
        }

        // Prefer a declaration's spelling and use stable tie breaking for duplicates.
        nodes.sort_by(|left, right| {
            (left.locator.is_none(), left).cmp(&(right.locator.is_none(), right))
        });
        let mut identities = BTreeMap::new();
        for node in nodes {
            identities.entry(key(&node.identity)).or_insert(node);
        }
        inherited_methods.sort();
        let mut inherited_by_receiver = BTreeMap::new();
        for method in inherited_methods {
            let receiver = key(&method.receiver);
            let declaration = key(&method.declaration);
            if !identities.contains_key(&receiver) && identities.contains_key(&declaration) {
                inherited_by_receiver.entry(receiver).or_insert(declaration);
            }
        }
        let declared: BTreeSet<_> = identities.keys().cloned().collect();
        for occurrence in &occurrences {
            for (identity, identity_key) in
                std::iter::once((&occurrence.source, key(&occurrence.source))).chain(
                    occurrence.targets.iter().map(|target| {
                        (
                            &target.identity,
                            target_key(&occurrence.details, &target.identity),
                        )
                    }),
                )
            {
                let already_declared = declared.contains(&identity_key);
                let entry = identities
                    .entry(identity_key)
                    .or_insert_with(|| Declaration {
                        identity: identity.clone(),
                        locator: None,
                    });
                if !already_declared && identity < &entry.identity {
                    entry.identity = identity.clone();
                }
            }
        }
        for occurrence in &mut occurrences {
            occurrence.source = identities[&key(&occurrence.source)].identity.clone();
            for target in &mut occurrence.targets {
                target.identity = identities[&target_key(&occurrence.details, &target.identity)]
                    .identity
                    .clone();
            }
            occurrence.targets.sort();
            occurrence.targets.dedup();
        }
        occurrences.sort_by(|left, right| {
            left.relation
                .cmp(&right.relation)
                .then_with(|| {
                    left.targets
                        .iter()
                        .map(|target| &target.identity)
                        .cmp(right.targets.iter().map(|target| &target.identity))
                })
                .then_with(|| left.source.cmp(&right.source))
                .then_with(|| left.locator.cmp(&right.locator))
                .then_with(|| left.cmp(right))
        });
        for source in &mut coverage {
            source.roots.sort();
            source.roots.dedup();
            source.gaps.sort();
        }
        coverage.sort_by_key(|source| source.producer);
        // Only direct unresolved dispatches emit coverage gaps at their own call sites.
        let separate_dispatch_sites: BTreeSet<_> = occurrences
            .iter()
            .filter(|occurrence| {
                occurrence.producer == Producer::Php
                    && occurrence.relation == Relation::Dispatches
                    && occurrence.targets.is_empty()
                    && occurrence.details.dispatch_path.is_empty()
                    && occurrence.details.separate_dispatcher
            })
            .map(|occurrence| &occurrence.locator)
            .collect();
        let gap_scopes = coverage
            .iter()
            .flat_map(|source| {
                source.gaps.iter().map(|gap| GapScope {
                    separate_dispatcher: source.producer == Producer::Php
                        && gap.relation == Some(Relation::Dispatches)
                        && gap
                            .locator
                            .as_ref()
                            .is_some_and(|locator| separate_dispatch_sites.contains(locator)),
                    producer: source.producer,
                    relation: gap.relation,
                    owner: gap.owner.as_ref().map(key),
                    target_kind: gap.target_kind.clone(),
                    possible_targets: gap.possible_targets.as_ref().map(|targets| {
                        let mut keys = BTreeSet::new();
                        for target in targets {
                            let target = key(target);
                            if gap.relation == Some(Relation::ListenedBy)
                                && let Some(declaration) = inherited_by_receiver.get(&target)
                            {
                                keys.insert(declaration.clone());
                            }
                            keys.insert(target);
                        }
                        keys
                    }),
                })
            })
            .collect();
        let coverage = coverage
            .into_iter()
            .map(|mut source| {
                const GAP_SAMPLE_LIMIT: usize = 50;
                let gap_count = source.gaps.len();
                source.gaps.truncate(GAP_SAMPLE_LIMIT);
                CoverageSummary {
                    source,
                    gap_count,
                    gaps_truncated: gap_count > GAP_SAMPLE_LIMIT,
                }
            })
            .collect();
        Self {
            identities,
            occurrences,
            inherited_methods: inherited_by_receiver,
            coverage,
            gap_scopes,
        }
    }

    fn target_declaration(&self, occurrence: &Occurrence, target: &Target) -> &Declaration {
        let identity = target_key(&occurrence.details, &target.identity);
        if occurrence.relation == Relation::ListenedBy
            && let Some(declaration) = self.inherited_methods.get(&identity)
        {
            return &self.identities[declaration];
        }
        &self.identities[&identity]
    }

    pub fn answer(
        &self,
        query: Query,
        subject: &str,
        limit: NonZeroUsize,
        offset: usize,
        argument_filters: &[(usize, String)],
    ) -> Result<Answer<'_>, LookupError> {
        let keys = if let Some(name) = subject.strip_prefix("service:") {
            vec![(Kind::Service, name.to_owned(), None)]
        } else if let Some(name) = subject.strip_prefix("event:") {
            vec![(Kind::Event, name.to_owned(), None)]
        } else {
            let name = subject.trim_start_matches('\\').to_ascii_lowercase();
            [Kind::Class, Kind::Method, Kind::Function]
                .into_iter()
                .map(|kind| (kind, name.clone(), None))
                .collect()
        };

        let candidates: Vec<_> = keys
            .iter()
            .filter_map(|key| self.identities.get(key).map(|node| &node.identity))
            .collect();
        let subject = match candidates.as_slice() {
            [] => return Err(LookupError::Unknown),
            [identity] => *identity,
            _ => {
                return Err(LookupError::Ambiguous(
                    candidates.into_iter().cloned().collect(),
                ));
            }
        };
        if matches!(query, Query::Callers | Query::Origins)
            && !matches!(subject.kind, Kind::Method | Kind::Function)
        {
            return Err(LookupError::NotCallable);
        }

        let matches_subject = |occurrence: &Occurrence, target: &Target| {
            &target.identity == subject
                || (matches!(query, Query::References | Query::Origins)
                    && occurrence.relation == Relation::ListenedBy
                    && &self.target_declaration(occurrence, target).identity == subject)
        };
        let mut registrations = Vec::new();
        let mut events = BTreeSet::new();
        if query == Query::Origins {
            for occurrence in &self.occurrences {
                if occurrence.relation == Relation::ListenedBy
                    && occurrence
                        .targets
                        .iter()
                        .any(|target| matches_subject(occurrence, target))
                {
                    events.insert(&occurrence.source);
                    registrations.push(occurrence);
                }
            }
        }
        let matches_target = |occurrence: &Occurrence, target: &Target| {
            if query == Query::Origins {
                events.contains(&target.identity)
            } else {
                matches_subject(occurrence, target)
            }
        };
        let mut selected: Vec<_> = self
            .occurrences
            .iter()
            .filter(|occurrence| {
                if occurrence.details.separate_dispatcher && query != Query::Dependencies {
                    return false;
                }
                if !occurrence.details.dispatch_path.is_empty()
                    && !(query == Query::Origins
                        || (query == Query::References && subject.kind == Kind::Event))
                {
                    return false;
                }
                let includes_subject = || {
                    occurrence
                        .targets
                        .iter()
                        .any(|target| matches_target(occurrence, target))
                };
                match query {
                    Query::Origins => {
                        occurrence.producer == Producer::Php
                            && occurrence.relation == Relation::Dispatches
                            && includes_subject()
                    }
                    Query::References => includes_subject(),
                    Query::Dependencies => &occurrence.source == subject,
                    Query::Callers => {
                        occurrence.producer == Producer::Php
                            && occurrence.relation == Relation::Calls
                            && includes_subject()
                            && argument_filters.iter().all(|(index, value)| {
                                occurrence
                                    .call_arguments
                                    .get(*index)
                                    .and_then(Option::as_deref)
                                    == Some(value.as_str())
                            })
                    }
                }
            })
            .collect();
        if query != Query::Dependencies {
            selected.sort_by_key(|item| {
                let target = item
                    .targets
                    .iter()
                    .find(|target| matches_target(item, target));
                (
                    item.relation,
                    target.map(|target| &target.identity),
                    &item.source,
                    &item.locator,
                )
            });
        }
        let total = selected.len();
        // A pure alias has no constructor arguments for Console to obscure.
        let alias_only = query == Query::Dependencies
            && !selected.is_empty()
            && selected
                .iter()
                .all(|item| item.relation == Relation::Aliases);
        let unresolved_count = selected
            .iter()
            .filter(|item| item.targets.is_empty())
            .count();
        let matches: Vec<_> = selected
            .into_iter()
            .skip(offset)
            .take(limit.get())
            .map(|occurrence| {
                self.render_match(occurrence, |target| {
                    query == Query::Dependencies || matches_target(occurrence, target)
                })
            })
            .collect();
        if !registrations.is_empty() {
            let page_events: BTreeSet<_> = matches
                .iter()
                .flat_map(|item| item.targets.iter().map(|target| &target.target.identity))
                .collect();
            registrations.retain(|item| page_events.contains(&item.source));
            registrations.sort_by_key(|item| {
                (
                    item.targets
                        .iter()
                        .find(|target| matches_subject(item, target))
                        .map(|target| &target.identity),
                    &item.source,
                    &item.locator,
                )
            });
        }
        let registrations = registrations
            .into_iter()
            .map(|item| self.render_match(item, |target| matches_subject(item, target)))
            .collect();
        let subject_key = key(subject);
        let event_keys: BTreeSet<_> = events.into_iter().map(key).collect();
        let incomplete_sources = self
            .gap_scopes
            .iter()
            .filter(|scope| {
                matches!(query, Query::Dependencies | Query::Origins)
                    || scope
                        .possible_targets
                        .as_ref()
                        .is_none_or(|targets| targets.contains(&subject_key))
            })
            .filter(|scope| query == Query::Dependencies || !scope.separate_dispatcher)
            .filter(|scope| match query {
                Query::Dependencies => {
                    scope
                        .owner
                        .as_ref()
                        .is_none_or(|owner| owner == &subject_key)
                        && match scope.producer {
                            Producer::Php => {
                                matches!(subject.kind, Kind::Class | Kind::Method | Kind::Function)
                            }
                            Producer::Container => {
                                subject.kind == Kind::Service
                                    && !(alias_only
                                        && scope.owner.is_none()
                                        && scope.relation == Some(Relation::Injects))
                            }
                            Producer::EventDispatcher => subject.kind == Kind::Event,
                        }
                }
                Query::Callers => {
                    scope.producer == Producer::Php
                        && scope
                            .relation
                            .is_none_or(|relation| relation == Relation::Calls)
                        && scope
                            .target_kind
                            .as_ref()
                            .is_none_or(|kind| kind == &subject.kind)
                }
                Query::Origins => match scope.producer {
                    Producer::EventDispatcher => {
                        scope.relation == Some(Relation::ListenedBy)
                            && scope
                                .target_kind
                                .as_ref()
                                .is_none_or(|kind| kind == &subject.kind)
                            && scope
                                .possible_targets
                                .as_ref()
                                .is_none_or(|targets| targets.contains(&subject_key))
                    }
                    Producer::Php => match scope.relation {
                        None if scope.target_kind.is_none() && scope.possible_targets.is_none() => {
                            subject.kind == Kind::Method || !event_keys.is_empty()
                        }
                        None | Some(Relation::Dispatches) => {
                            !event_keys.is_empty()
                                && scope
                                    .target_kind
                                    .as_ref()
                                    .is_none_or(|kind| *kind == Kind::Event)
                                && scope
                                    .possible_targets
                                    .as_ref()
                                    .is_none_or(|targets| !targets.is_disjoint(&event_keys))
                        }
                        _ => false,
                    },
                    Producer::Container => false,
                },
                Query::References => {
                    scope
                        .target_kind
                        .as_ref()
                        .is_none_or(|kind| kind == &subject.kind)
                        && scope.relation.map_or(
                            scope.producer == Producer::Php
                                && matches!(
                                    subject.kind,
                                    Kind::Class | Kind::Method | Kind::Function | Kind::Event
                                ),
                            |relation| relation_can_target(relation, &subject.kind),
                        )
                }
            })
            .map(|scope| scope.producer)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        Ok(Answer {
            query,
            subject,
            incomplete_sources,
            occurrences: matches,
            registrations,
            unresolved_count,
            total,
            truncated: total.saturating_sub(offset) > limit.get(),
        })
    }

    fn render_match<'a>(
        &'a self,
        occurrence: &'a Occurrence,
        include_target: impl Fn(&Target) -> bool,
    ) -> Match<'a> {
        let targets: Vec<_> = occurrence
            .targets
            .iter()
            .filter(|target| include_target(target))
            .map(|target| MatchedTarget {
                target,
                declaration: self.target_declaration(occurrence, target).locator.as_ref(),
            })
            .collect();
        Match {
            relation: occurrence.relation,
            source: &occurrence.source,
            targets,
            locator: &occurrence.locator,
            producer: occurrence.producer,
            details: &occurrence.details,
            resolution: if occurrence.targets.is_empty() {
                "unresolved"
            } else if occurrence
                .targets
                .iter()
                .any(|target| target.resolution == Resolution::Possible)
            {
                "possible"
            } else {
                "resolved"
            },
        }
    }

    pub fn diagnostics(&self) -> Diagnostics<'_> {
        let covered_roots = self
            .coverage
            .iter()
            .flat_map(|coverage| coverage.source.roots.iter().map(String::as_str))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        Diagnostics {
            environment: "dev",
            covered_roots,
            coverage: &self.coverage,
        }
    }
}

fn relation_can_target(relation: Relation, kind: &Kind) -> bool {
    match relation {
        Relation::Aliases | Relation::CreatedBy | Relation::Injects => *kind == Kind::Service,
        Relation::Dispatches => *kind == Kind::Event,
        Relation::Extends | Relation::Implements | Relation::InstanceOf => *kind == Kind::Class,
        Relation::Calls | Relation::ListenedBy => matches!(kind, Kind::Method | Kind::Function),
        Relation::References => matches!(kind, Kind::Class | Kind::Method | Kind::Function),
    }
}
