use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroUsize;

use super::*;

pub(crate) type Key = (Kind, String, Option<String>);

#[derive(Eq, Ord, PartialEq, PartialOrd)]
struct MethodConstraint {
    class: Option<String>,
    method: Option<String>,
}

impl MethodConstraint {
    fn matches(&self, target: &Key) -> bool {
        if target.0 != Kind::Method {
            return false;
        }
        target.1.rsplit_once("::").is_some_and(|(class, method)| {
            self.class.as_deref().is_none_or(|known| known == class)
                && self.method.as_deref().is_none_or(|known| known == method)
        })
    }
}

#[derive(Eq, Ord, PartialEq, PartialOrd)]
struct GapScope {
    producer: Producer,
    relation: Option<Relation>,
    owner: Option<Key>,
    target_kind: Option<Kind>,
    possible_targets: Option<BTreeSet<Key>>,
    method_constraint: Option<MethodConstraint>,
    dispatcher: Option<String>,
    bus: Option<String>,
    /// Only a dispatch that joins a handler can be missing.
    joined_only: bool,
}

pub(crate) fn key(identity: &Identity) -> Key {
    let name = match identity.kind {
        Kind::Class | Kind::Method | Kind::Function => {
            identity.name.trim_start_matches('\\').to_ascii_lowercase()
        }
        _ => identity.name.clone(),
    };
    (identity.kind.clone(), name, identity.dispatcher.clone())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Query {
    /// Everything that uses a subject.
    Usages,
    /// Everything that a class, a callable or a service uses. An event or a message uses nothing.
    Dependencies,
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
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub filtered: bool,
    pub subject: &'a Identity,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub incomplete_sources: Vec<IncompleteSource>,
    /// The groups of the full selection in the order of `occurrences`.
    pub relations: Vec<RelationCount>,
    pub occurrences: Vec<Match<'a>>,
    pub unresolved_count: usize,
    pub total: usize,
    pub truncated: bool,
}

/// A source with gaps that can hide matches of the subject.
#[derive(Debug, Eq, PartialEq, Serialize)]
pub struct IncompleteSource {
    pub source: Producer,
    /// The relations that can miss matches. Empty when `any_relation` is set.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub relations: Vec<Relation>,
    /// Set when a gap has no known relation.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub any_relation: bool,
}

#[derive(Debug, Eq, PartialEq, Serialize)]
pub struct RelationCount {
    pub relation: Relation,
    pub count: usize,
}

#[derive(Serialize)]
pub struct Match<'a> {
    pub relation: Relation,
    pub source: &'a Identity,
    pub targets: Vec<MatchedTarget<'a>>,
    pub locator: &'a Locator,
    pub producer: Producer,
    #[serde(skip_serializing_if = "Details::is_empty")]
    pub details: Cow<'a, Details>,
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
    message_hierarchies: BTreeMap<String, MessageHierarchy>,
    messenger_senders: Option<BTreeMap<String, Option<String>>>,
}

impl Graph {
    pub fn new<'a>(sources: impl IntoIterator<Item = &'a Evidence>) -> Self {
        let mut nodes = Vec::new();
        let mut occurrences = Vec::new();
        let mut coverage = Vec::new();
        let mut inherited_methods = Vec::new();

        let mut message_hierarchies = Vec::new();
        let mut messenger_senders = None;
        for source in sources {
            if let Some(senders) = &source.messenger_senders {
                let known = messenger_senders.get_or_insert_with(BTreeMap::new);
                for (alias, service) in senders {
                    known
                        .entry(alias.clone())
                        .and_modify(|previous| {
                            if previous != service {
                                *previous = None;
                            }
                        })
                        .or_insert_with(|| service.clone());
                }
            }
            message_hierarchies.extend(&source.message_hierarchies);
            nodes.extend(&source.declarations);
            occurrences.extend_from_slice(&source.occurrences);
            inherited_methods.extend(&source.inherited_methods);
            coverage.extend_from_slice(&source.coverage);
        }

        // Prefer a declaration's spelling and use stable tie breaking for duplicates.
        nodes.sort_by(|left, right| {
            (left.locator.is_none(), left).cmp(&(right.locator.is_none(), right))
        });
        let mut identities = BTreeMap::new();
        for node in nodes {
            identities
                .entry(key(&node.identity))
                .or_insert_with(|| node.clone());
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
                    occurrence
                        .targets
                        .iter()
                        .map(|target| (&target.identity, key(&target.identity))),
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
            if occurrence.relation == Relation::DispatchesMessage {
                occurrence.details.sending =
                    dispatch_sending(&occurrence.details.stamps, messenger_senders.as_ref());
                for path in &mut occurrence.details.dispatch_path {
                    path.sending = dispatch_sending(&path.stamps, messenger_senders.as_ref());
                }
            }
            occurrence.source = identities[&key(&occurrence.source)].identity.clone();
            for target in &mut occurrence.targets {
                target.identity = identities[&key(&target.identity)].identity.clone();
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
        let separate_dispatch_sites: BTreeMap<_, _> = occurrences
            .iter()
            .filter(|occurrence| {
                occurrence.producer == Producer::Php
                    && occurrence.relation == Relation::Dispatches
                    && occurrence.targets.is_empty()
                    && occurrence.details.dispatch_path.is_empty()
                    && occurrence.details.separate_dispatcher
            })
            .filter_map(|occurrence| {
                Some((&occurrence.locator, occurrence.details.dispatcher.as_ref()?))
            })
            .collect();
        let partial_methods: BTreeMap<_, _> = occurrences
            .iter()
            .filter(|edge| edge.producer == Producer::Container && edge.targets.is_empty())
            .filter(|edge| is_configured_callable(edge.relation))
            .map(|edge| {
                (
                    (&edge.locator, edge.relation, key(&edge.source)),
                    &edge.details,
                )
            })
            .collect();
        let mut gap_scopes: BTreeSet<_> = coverage
            .iter()
            .flat_map(|source| {
                source.gaps.iter().map(|gap| GapScope {
                    dispatcher: if source.producer == Producer::Php
                        && gap.relation == Some(Relation::Dispatches)
                    {
                        gap.locator
                            .as_ref()
                            .and_then(|locator| separate_dispatch_sites.get(locator))
                            .map(|id| (*id).clone())
                    } else {
                        None
                    },
                    producer: source.producer,
                    bus: gap.bus.clone(),
                    joined_only: false,
                    relation: gap.relation,
                    owner: gap.owner.as_ref().map(key),
                    target_kind: gap.target_kind.clone(),
                    method_constraint: if source.producer == Producer::Container
                        && gap.target_kind == Some(Kind::Method)
                    {
                        gap.locator
                            .as_ref()
                            .zip(gap.relation)
                            .zip(gap.owner.as_ref())
                            .and_then(|((locator, relation), owner)| {
                                partial_methods.get(&(locator, relation, key(owner)))
                            })
                            .map(|details| MethodConstraint {
                                class: details
                                    .factory_class
                                    .as_deref()
                                    .or(details.configured_class.as_deref())
                                    .map(|class| {
                                        class.trim_start_matches('\\').to_ascii_lowercase()
                                    }),
                                method: details
                                    .factory_method
                                    .as_deref()
                                    .or(details.method.as_deref())
                                    .map(str::to_ascii_lowercase),
                            })
                    } else {
                        None
                    },
                    possible_targets: gap.possible_targets.as_ref().map(|targets| {
                        let mut keys = BTreeSet::new();
                        for target in targets {
                            let target = key(target);
                            if gap.relation.is_some_and(is_registration)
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
        gap_scopes.extend(occurrences.iter().filter_map(|occurrence| {
            if occurrence.producer != Producer::Php
                || occurrence.relation != Relation::DispatchesMessage
                || occurrence.details.bus.is_some()
                || occurrence.targets.is_empty()
            {
                return None;
            }
            Some(GapScope {
                producer: Producer::Php,
                relation: Some(Relation::DispatchesMessage),
                owner: Some(key(&occurrence.source)),
                target_kind: Some(Kind::Message),
                possible_targets: Some(
                    occurrence
                        .targets
                        .iter()
                        .map(|target| key(&target.identity))
                        .collect(),
                ),
                dispatcher: None,
                bus: None,
                joined_only: true,
                method_constraint: None,
            })
        }));
        let message_types: BTreeSet<_> = identities
            .keys()
            .chain(
                gap_scopes
                    .iter()
                    .flat_map(|scope| scope.possible_targets.iter().flatten()),
            )
            .filter_map(|(kind, name, _)| (*kind == Kind::Message).then_some(name))
            .collect();
        message_hierarchies.retain(|hierarchy| message_types.contains(&hierarchy.name));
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
        message_hierarchies.sort();
        Self {
            message_hierarchies: message_hierarchies
                .into_iter()
                .map(|hierarchy| (hierarchy.name.clone(), hierarchy.clone()))
                .collect(),
            identities,
            occurrences,
            inherited_methods: inherited_by_receiver,
            coverage,
            gap_scopes,
            messenger_senders,
        }
    }

    fn message_matches(&self, message: &str, configured: &str) -> bool {
        if message == configured {
            return true;
        }
        if is_wildcard(message) {
            return false;
        }
        if configured == "*" {
            return true;
        }
        self.message_hierarchies
            .get(message)
            .is_some_and(|hierarchy| {
                if is_wildcard(configured) {
                    hierarchy.concrete && namespace_matches(message, configured)
                } else {
                    hierarchy
                        .ancestors
                        .iter()
                        .any(|ancestor| ancestor == configured)
                }
            })
    }

    fn message_match_uncertain(&self, message: &str, configured: &str) -> bool {
        if self.message_matches(message, configured) || is_wildcard(message) {
            return false;
        }
        let hierarchy = self.message_hierarchies.get(message);
        if is_wildcard(configured) {
            hierarchy.is_none() && namespace_matches(message, configured)
        } else {
            !message.eq_ignore_ascii_case(configured)
                && hierarchy.is_none_or(|hierarchy| !hierarchy.complete)
        }
    }

    fn dispatch_match_uncertain(&self, message: &str, configured: &str) -> bool {
        self.message_match_uncertain(message, configured)
            || (configured != "*"
                && is_wildcard(configured)
                && self
                    .message_hierarchies
                    .get(message)
                    .is_some_and(|hierarchy| !hierarchy.concrete))
    }

    fn sender_keys<'a>(&'a self, message: &'a str) -> BTreeSet<&'a str> {
        let mut keys = BTreeSet::from([message]);
        if is_wildcard(message) {
            return keys;
        }
        let hierarchy = self.message_hierarchies.get(message);
        if let Some(hierarchy) = hierarchy {
            keys.extend(hierarchy.ancestors.iter().map(String::as_str));
        }
        let aliases: BTreeSet<_> = self
            .occurrences
            .iter()
            .filter(|item| {
                item.relation == Relation::RoutedTo
                    && !item.details.attribute_fallback
                    && item.details.transport.is_some()
            })
            .map(|item| item.source.name.as_str())
            .collect();
        if keys.is_disjoint(&aliases) {
            if hierarchy.is_some_and(|hierarchy| hierarchy.concrete) {
                for (index, _) in message.rmatch_indices('\\') {
                    let namespace = &message[..index];
                    if let Some(key) =
                        self.identities
                            .get(&(Kind::Message, format!("{namespace}\\*"), None))
                    {
                        let key = key.identity.name.as_str();
                        keys.insert(key);
                        if aliases.contains(key) {
                            return keys;
                        }
                    }
                }
            }
            keys.insert("*");
        }
        keys
    }

    fn target_declaration(&self, occurrence: &Occurrence, target: &Target) -> &Declaration {
        let identity = key(&target.identity);
        if (is_registration(occurrence.relation) || is_configured_callable(occurrence.relation))
            && let Some(declaration) = self.inherited_methods.get(&identity)
        {
            return &self.identities[declaration];
        }
        if target.identity.kind == Kind::Message
            && let Some(declaration) =
                self.identities
                    .get(&(Kind::Class, target.identity.name.to_ascii_lowercase(), None))
            && declaration.identity.name == target.identity.name
        {
            return declaration;
        }
        &self.identities[&identity]
    }

    /// Answers `query`. `argument_filters` restrict usages to the direct PHP calls that have each
    /// known string at its zero-based position. Dependencies ignore them.
    pub fn answer(
        &self,
        query: Query,
        subject: &str,
        limit: NonZeroUsize,
        offset: usize,
        argument_filters: &[(usize, String)],
    ) -> Result<Answer<'_>, LookupError> {
        let filtered = query == Query::Usages && !argument_filters.is_empty();
        let subject = self.resolve_subject(subject, filtered)?;
        let (selected, mut gaps) = match query {
            Query::Dependencies => self.dependencies(subject),
            Query::Usages if filtered => self.filtered_calls(subject, argument_filters),
            Query::Usages => self.usages(subject),
        };
        gaps.extend(
            selected
                .iter()
                .filter(|item| self.has_unknown_sender(&item.details))
                .map(|item| (Producer::Container, Some(item.occurrence.relation))),
        );
        Ok(Answer {
            query,
            filtered,
            subject,
            incomplete_sources: incomplete_sources(gaps),
            relations: relation_counts(&selected),
            unresolved_count: selected
                .iter()
                .filter(|item| item.occurrence.targets.is_empty())
                .count(),
            total: selected.len(),
            truncated: selected.len().saturating_sub(offset) > limit.get(),
            occurrences: selected
                .into_iter()
                .skip(offset)
                .take(limit.get())
                .map(|item| self.render_match(item))
                .collect(),
        })
    }

    fn resolve_subject(&self, subject: &str, filtered: bool) -> Result<&Identity, LookupError> {
        let subject = match self.lookup_subject(subject) {
            Err(LookupError::Unknown) if subject.contains(r"\\") => {
                self.lookup_subject(&subject.replace(r"\\", "\\"))?
            }
            result => result?,
        };
        if !filtered {
            return Ok(subject);
        }
        if !matches!(subject.kind, Kind::Method | Kind::Function) {
            return Err(LookupError::NotCallable);
        }
        Ok(self.php_declaration(subject))
    }

    /// The callable that PHP code names. A registration, a configured call or a factory can name
    /// the inheriting class instead.
    fn php_declaration<'a>(&'a self, subject: &'a Identity) -> &'a Identity {
        self.inherited_methods
            .get(&key(subject))
            .map_or(subject, |declaration| {
                &self.identities[declaration].identity
            })
    }

    fn lookup_subject(&self, subject: &str) -> Result<&Identity, LookupError> {
        let keys = if let Some(name) = subject.strip_prefix("service:") {
            vec![(Kind::Service, name.to_owned(), None)]
        } else if let Some(name) = subject.strip_prefix("event:") {
            vec![(Kind::Event, name.to_owned(), None)]
        } else if let Some(name) = subject.strip_prefix("message:") {
            let exact = (Kind::Message, name.to_owned(), None);
            if self.identities.contains_key(&exact) {
                vec![exact]
            } else {
                vec![(
                    Kind::Message,
                    name.trim_start_matches('\\').to_owned(),
                    None,
                )]
            }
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
        match candidates.as_slice() {
            // A class can inherit the method from a parent or a trait.
            [] => keys
                .iter()
                .find_map(|key| self.inherited_methods.get(key))
                .map(|declaration| &self.identities[declaration].identity)
                .ok_or(LookupError::Unknown),
            [identity] => Ok(*identity),
            _ => Err(LookupError::Ambiguous(
                candidates.into_iter().cloned().collect(),
            )),
        }
    }

    fn render_match<'a>(&'a self, item: Selected<'a>) -> Match<'a> {
        let occurrence = item.occurrence;
        let targets: Vec<_> = item
            .targets
            .into_iter()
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
            details: item.details,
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

    /// Resolves the raw operand that a PHP suggestion would give to the CLI.
    pub(crate) fn php_usage_subject(&self, intended: &Identity) -> Option<&Identity> {
        let subject = &self.identities.get(&key(intended))?.identity;
        let operand = &subject.name;
        if operand.is_empty()
            || operand.starts_with("--")
            || operand == "-h"
            || operand.starts_with(TEMPLATE_PREFIX)
        {
            return None;
        }
        (self.resolve_subject(operand, false).ok()? == subject).then_some(subject)
    }

    /// Finds subjects with an additional PHP use in one pass over graph occurrences.
    pub(crate) fn php_usage_leads<'a>(
        &'a self,
        subjects: BTreeSet<&'a Identity>,
        event_listeners: &BTreeMap<Key, BTreeSet<Key>>,
    ) -> BTreeSet<&'a Identity> {
        let mut by_target = BTreeMap::<_, Vec<_>>::new();
        for subject in subjects {
            by_target.entry(subject).or_default().push(subject);
            let declaration = self.php_declaration(subject);
            if declaration != subject {
                by_target.entry(declaration).or_default().push(subject);
            }
        }
        let mut eligible = BTreeSet::new();
        if by_target.is_empty() {
            return eligible;
        }
        for occurrence in &self.occurrences {
            if occurrence.producer != Producer::Php
                || !matches!(occurrence.relation, Relation::Calls | Relation::References)
            {
                continue;
            }
            for target in &occurrence.targets {
                if let Some(subjects) = by_target.get(&target.identity) {
                    eligible.extend(
                        subjects.iter().copied().filter(|subject| {
                            is_php_usage_lead(subject, occurrence, event_listeners)
                        }),
                    );
                }
            }
        }
        eligible
    }

    /// Uses the regular answer ordering for pagination of the selected command.
    pub(crate) fn first_php_usage_lead(
        &self,
        subject: &Identity,
        event_listeners: &BTreeMap<Key, BTreeSet<Key>>,
    ) -> Option<usize> {
        let usages = Usages::new(self, subject);
        usages
            .selected()
            .iter()
            .position(|item| is_php_usage_lead(subject, item.occurrence, event_listeners))
    }

    fn usages<'a>(&'a self, subject: &'a Identity) -> (Vec<Selected<'a>>, Gaps) {
        let usages = Usages::new(self, subject);
        (usages.selected(), usages.gaps())
    }

    fn filtered_calls<'a>(
        &'a self,
        subject: &'a Identity,
        argument_filters: &[(usize, String)],
    ) -> (Vec<Selected<'a>>, Gaps) {
        let selected = self
            .occurrences
            .iter()
            .filter(|occurrence| {
                occurrence.producer == Producer::Php
                    && occurrence.relation == Relation::Calls
                    && argument_filters.iter().all(|(index, value)| {
                        occurrence
                            .call_arguments
                            .get(*index)
                            .and_then(Option::as_deref)
                            == Some(value.as_str())
                    })
            })
            .filter_map(|occurrence| {
                Selected::with_targets(occurrence, |target| &target.identity == subject)
            })
            .collect();
        let subject_key = key(subject);
        let is_incomplete = self.gap_scopes.iter().any(|scope| {
            scope.producer == Producer::Php
                && scope
                    .relation
                    .is_none_or(|relation| relation == Relation::Calls)
                && scope
                    .target_kind
                    .as_ref()
                    .is_none_or(|kind| kind == &subject.kind)
                && scope
                    .possible_targets
                    .as_ref()
                    .is_none_or(|targets| targets.contains(&subject_key))
        });
        let gaps = is_incomplete.then_some((Producer::Php, Some(Relation::Calls)));
        (sorted(selected), gaps.into_iter().collect())
    }

    fn dependencies<'a>(&'a self, subject: &'a Identity) -> (Vec<Selected<'a>>, Gaps) {
        let selected: Vec<_> = self
            .occurrences
            .iter()
            .filter(|occurrence| {
                &occurrence.source == subject && occurrence.details.dispatch_path.is_empty()
            })
            .map(Selected::whole)
            .collect();
        // A pure alias has no constructor arguments for Console to obscure.
        let alias_only = !selected.is_empty()
            && selected
                .iter()
                .all(|item| item.occurrence.relation == Relation::Aliases);
        let subject_key = key(subject);
        let gaps = self
            .gap_scopes
            .iter()
            .filter(|scope| {
                !scope.joined_only
                    && scope
                        .owner
                        .as_ref()
                        .is_none_or(|owner| owner == &subject_key)
                    && match scope.producer {
                        Producer::Php => {
                            matches!(subject.kind, Kind::Class | Kind::Method | Kind::Function)
                        }
                        Producer::Container => {
                            subject.kind == Kind::Service
                                && !matches!(
                                    scope.relation,
                                    Some(Relation::HandledBy | Relation::RoutedTo)
                                )
                                && !(alias_only
                                    && scope.owner.is_none()
                                    && scope.relation == Some(Relation::Injects))
                        }
                        Producer::EventDispatcher | Producer::Router | Producer::Twig => false,
                    }
            })
            .map(GapScope::gap)
            .collect();
        (selected, gaps)
    }

    /// Whether a dispatch overrides its senders with a transport of an unknown service.
    fn has_unknown_sender(&self, details: &Details) -> bool {
        let paths = details.dispatch_path.iter().map(|path| &path.sending);
        std::iter::once(&details.sending)
            .chain(paths)
            .any(|sending| {
                let Some(DispatchSending::OverrideCandidates(candidates)) = sending else {
                    return false;
                };
                candidates.iter().any(|candidate| {
                    candidate.configured_service.is_none()
                        && self
                            .messenger_senders
                            .as_ref()
                            .is_none_or(|table| table.contains_key(&candidate.transport))
                })
            })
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
            environment: ENVIRONMENT,
            covered_roots,
            coverage: &self.coverage,
        }
    }
}

fn dispatch_sending(
    stamps: &DispatchStamps,
    senders: Option<&BTreeMap<String, Option<String>>>,
) -> Option<DispatchSending> {
    if matches!(stamps.received, StampEvidence::Present(_)) {
        return Some(DispatchSending::SkipReceived);
    }
    match &stamps.transport_names {
        StampEvidence::Absent if stamps.is_empty() => None,
        StampEvidence::Absent | StampEvidence::Possible => {
            Some(DispatchSending::ConfiguredRoutesPossible)
        }
        StampEvidence::Present(None) => Some(DispatchSending::OverrideUnknown),
        StampEvidence::Present(Some(names)) => Some(DispatchSending::OverrideCandidates(
            names
                .iter()
                .map(|name| SenderCandidate {
                    transport: name.clone(),
                    configured_service: senders
                        .and_then(|table| table.get(name))
                        .cloned()
                        .flatten(),
                })
                .collect(),
        )),
    }
}

fn transport_eligible(stamps: &DispatchStamps, registration: &Occurrence) -> bool {
    match (&stamps.received, &registration.details.from_transport) {
        (StampEvidence::Present(Some(received)), Some(expected)) => received == expected,
        _ => true,
    }
}

fn dispatch_transport_eligible(dispatch: &Occurrence, registration: &Occurrence) -> bool {
    let paths = &dispatch.details.dispatch_path;
    if paths.is_empty() {
        transport_eligible(&dispatch.details.stamps, registration)
    } else {
        paths
            .iter()
            .any(|path| transport_eligible(&path.stamps, registration))
    }
}

/// Producers with the relation that each of their gaps can hide. None is an unknown relation.
type Gaps = BTreeSet<(Producer, Option<Relation>)>;

impl GapScope {
    fn gap(&self) -> (Producer, Option<Relation>) {
        (self.producer, self.relation)
    }
}

fn incomplete_sources(gaps: Gaps) -> Vec<IncompleteSource> {
    let mut sources: Vec<IncompleteSource> = Vec::new();
    for (source, relation) in gaps {
        if sources.last().is_none_or(|last| last.source != source) {
            sources.push(IncompleteSource {
                source,
                relations: Vec::new(),
                any_relation: relation.is_none(),
            });
        }
        // The unknown relation comes first and stands for all others.
        if let Some(last) = sources.last_mut()
            && !last.any_relation
        {
            last.relations.extend(relation);
        }
    }
    sources
}

fn relation_counts(selected: &[Selected<'_>]) -> Vec<RelationCount> {
    selected
        .chunk_by(|left, right| left.occurrence.relation == right.occurrence.relation)
        .map(|group| RelationCount {
            relation: group[0].occurrence.relation,
            count: group.len(),
        })
        .collect()
}

/// An occurrence of an answer with those of its targets and dispatch paths that belong to it.
struct Selected<'a> {
    occurrence: &'a Occurrence,
    targets: Vec<&'a Target>,
    details: Cow<'a, Details>,
}

impl<'a> Selected<'a> {
    fn whole(occurrence: &'a Occurrence) -> Self {
        Self {
            occurrence,
            targets: occurrence.targets.iter().collect(),
            details: Cow::Borrowed(&occurrence.details),
        }
    }

    /// None when no target belongs to the answer.
    fn with_targets(occurrence: &'a Occurrence, belongs: impl Fn(&Target) -> bool) -> Option<Self> {
        let mut selected = Self::whole(occurrence);
        selected.targets.retain(|target| belongs(target));
        (!selected.targets.is_empty()).then_some(selected)
    }
}

fn is_php_usage_lead(
    subject: &Identity,
    occurrence: &Occurrence,
    event_listeners: &BTreeMap<Key, BTreeSet<Key>>,
) -> bool {
    if occurrence.producer != Producer::Php {
        return false;
    }
    let source = &occurrence.source;
    match (&subject.kind, occurrence.relation) {
        (Kind::Method, Relation::Calls) => source != subject,
        (Kind::Class, Relation::References) => {
            matches!(source.kind, Kind::Method | Kind::Function)
                && event_listeners
                    .get(&key(subject))
                    .is_some_and(|listeners| !listeners.contains(&key(source)))
        }
        _ => false,
    }
}

fn sorted(mut selected: Vec<Selected<'_>>) -> Vec<Selected<'_>> {
    selected.sort_by_key(|item| {
        let occurrence = item.occurrence;
        (
            occurrence.relation,
            item.targets.first().map(|target| &target.identity),
            &occurrence.source,
            &occurrence.locator,
        )
    });
    selected
}

/// Selects the usages of one subject.
struct Usages<'a> {
    graph: &'a Graph,
    subject: &'a Identity,
    /// The declaration of the subject when the subject keeps the inheriting name.
    declaration: &'a Identity,
    /// The registrations of the subject as a listener or handler, whose dispatches it uses too.
    registrations: Vec<&'a Occurrence>,
    /// The names under which a route can configure the subject as a message.
    sender_keys: BTreeSet<&'a str>,
}

impl<'a> Usages<'a> {
    fn new(graph: &'a Graph, subject: &'a Identity) -> Self {
        let mut usages = Self {
            graph,
            subject,
            declaration: graph.php_declaration(subject),
            registrations: Vec::new(),
            sender_keys: if subject.kind == Kind::Message {
                graph.sender_keys(&subject.name)
            } else {
                BTreeSet::new()
            },
        };
        usages.registrations = graph
            .occurrences
            .iter()
            .filter(|occurrence| {
                is_registration(occurrence.relation)
                    && occurrence
                        .targets
                        .iter()
                        .any(|target| usages.is_subject(occurrence, target))
            })
            .collect();
        usages
    }

    fn selected(&self) -> Vec<Selected<'a>> {
        sorted(
            self.graph
                .occurrences
                .iter()
                .filter_map(|item| self.select(item))
                .collect(),
        )
    }

    fn select(&self, occurrence: &'a Occurrence) -> Option<Selected<'a>> {
        if self.is_configuration_of_subject(occurrence) {
            return Some(Selected::whole(occurrence));
        }
        let mut selected = Selected::with_targets(occurrence, |target| {
            self.is_subject(occurrence, target)
                || (occurrence.producer == Producer::Php
                    && self.registrations.iter().any(|registration| {
                        self.registration_matches(occurrence, target, registration)
                    }))
        })?;
        if !self.registrations.is_empty() {
            let eligible = |path: &DispatchPath| self.path_matches(&selected, path);
            let paths = &occurrence.details.dispatch_path;
            if !paths.iter().all(eligible) {
                let paths = paths
                    .iter()
                    .filter(|path| eligible(path))
                    .cloned()
                    .collect();
                selected.details.to_mut().dispatch_path = paths;
            }
        }
        Some(selected)
    }

    /// Whether an entry of the configuration registers or routes the subject, which is an event or
    /// a message.
    fn is_configuration_of_subject(&self, occurrence: &Occurrence) -> bool {
        let source = &occurrence.source;
        match (&self.subject.kind, occurrence.relation) {
            (Kind::Event, Relation::ListenedBy) => source == self.subject,
            (Kind::Message, Relation::RoutedTo) if !occurrence.details.attribute_fallback => {
                self.sender_keys.contains(source.name.as_str())
            }
            (Kind::Message, Relation::HandledBy | Relation::RoutedTo) => {
                self.graph.message_matches(&self.subject.name, &source.name)
            }
            _ => false,
        }
    }

    fn is_subject(&self, occurrence: &Occurrence, target: &Target) -> bool {
        let Self { graph, subject, .. } = *self;
        let relation = occurrence.relation;
        &target.identity == subject
            || (occurrence.producer == Producer::Php && &target.identity == self.declaration)
            || (subject.kind == Kind::Message
                && relation == Relation::DispatchesMessage
                && graph.message_matches(&target.identity.name, &subject.name))
            || ((is_registration(relation) || is_configured_callable(relation))
                && &graph.target_declaration(occurrence, target).identity == subject)
    }

    fn registration_matches(
        &self,
        dispatch: &Occurrence,
        target: &Target,
        registration: &Occurrence,
    ) -> bool {
        match (dispatch.relation, registration.relation) {
            (Relation::Dispatches, Relation::ListenedBy) => target.identity == registration.source,
            (Relation::DispatchesMessage, Relation::HandledBy) => {
                target.identity.kind == Kind::Message
                    && registration.details.bus.is_some()
                    && dispatch.details.bus == registration.details.bus
                    && self
                        .graph
                        .message_matches(&target.identity.name, &registration.source.name)
                    && dispatch_transport_eligible(dispatch, registration)
            }
            _ => false,
        }
    }

    fn path_matches(&self, dispatch: &Selected<'_>, path: &DispatchPath) -> bool {
        self.registrations.iter().any(|registration| {
            transport_eligible(&path.stamps, registration)
                && dispatch.targets.iter().any(|target| {
                    self.registration_matches(dispatch.occurrence, target, registration)
                })
        })
    }

    fn gaps(&self) -> Gaps {
        let subject_key = key(self.subject);
        let declaration_key = key(self.declaration);
        let receivers: Vec<_> = self
            .graph
            .inherited_methods
            .iter()
            .filter_map(|(receiver, declaration)| (declaration == &subject_key).then_some(receiver))
            .collect();
        let mut gaps: Gaps = self
            .graph
            .gap_scopes
            .iter()
            .filter(|scope| {
                self.hides_reference(scope, &subject_key, &declaration_key, &receivers)
                    || self.hides_configuration(scope, &subject_key)
                    || self.hides_joined_dispatch(scope)
            })
            .map(GapScope::gap)
            .collect();
        gaps.extend(self.hierarchy_gaps());
        if matches!(self.subject.kind, Kind::Method | Kind::Function) {
            // A hidden registration also hides the dispatches that it would join.
            let joined: Vec<_> = gaps
                .iter()
                .filter_map(|(producer, relation)| {
                    let dispatch = match relation {
                        Some(Relation::ListenedBy) => Relation::Dispatches,
                        Some(Relation::HandledBy) => Relation::DispatchesMessage,
                        _ => return None,
                    };
                    Some((*producer, Some(dispatch)))
                })
                .collect();
            gaps.extend(joined);
        }
        gaps
    }

    /// Whether the gap can hide an occurrence with the subject as its target.
    fn hides_reference(
        &self,
        scope: &GapScope,
        subject_key: &Key,
        declaration_key: &Key,
        receivers: &[&Key],
    ) -> bool {
        let subject = self.subject;
        !scope.joined_only
            && scope.possible_targets.as_ref().is_none_or(|targets| {
                if subject.kind == Kind::Message
                    && scope.relation == Some(Relation::DispatchesMessage)
                {
                    self.can_dispatch(targets, &subject.name)
                } else {
                    targets.contains(subject_key)
                        || (scope.producer == Producer::Php && targets.contains(declaration_key))
                }
            })
            && scope.method_constraint.as_ref().is_none_or(|constraint| {
                constraint.matches(subject_key)
                    || receivers
                        .iter()
                        .any(|receiver| constraint.matches(receiver))
            })
            && (scope.relation != Some(Relation::Dispatches)
                || subject.dispatcher == scope.dispatcher)
            && scope
                .target_kind
                .as_ref()
                .is_none_or(|kind| kind == &subject.kind)
            && scope.relation.map_or(
                scope.producer == Producer::Php
                    && matches!(
                        subject.kind,
                        Kind::Class | Kind::Method | Kind::Function | Kind::Event | Kind::Message
                    ),
                |relation| relation_can_target(relation, &subject.kind),
            )
    }

    /// Whether one of the possible messages of a dispatch reaches `configured` or can reach it.
    fn can_dispatch(&self, possible: &BTreeSet<Key>, configured: &str) -> bool {
        possible.iter().any(|(_, message, _)| {
            self.graph.message_matches(message, configured)
                || self.graph.dispatch_match_uncertain(message, configured)
        })
    }

    /// Whether the gap can hide a listener of the event or a handler or route of the message.
    fn hides_configuration(&self, scope: &GapScope, subject_key: &Key) -> bool {
        let is_owned = |matches: &dyn Fn(&str) -> bool| {
            scope
                .owner
                .as_ref()
                .is_none_or(|owner| owner.0 == Kind::Message && matches(&owner.1))
        };
        match (&self.subject.kind, scope.producer, scope.relation) {
            (Kind::Event, Producer::EventDispatcher, _) => scope
                .owner
                .as_ref()
                .is_none_or(|owner| owner == subject_key),
            (Kind::Message, Producer::Container, Some(Relation::HandledBy)) => {
                is_owned(&|name| self.graph.message_matches(&self.subject.name, name))
            }
            (Kind::Message, Producer::Container, Some(Relation::RoutedTo)) => {
                is_owned(&|name| self.sender_keys.contains(name))
            }
            _ => false,
        }
    }

    /// Whether the gap can hide a dispatch that a registration of the subject receives.
    fn hides_joined_dispatch(&self, scope: &GapScope) -> bool {
        if scope.producer != Producer::Php {
            return false;
        }
        let can_target = |expected: Kind| {
            scope
                .target_kind
                .as_ref()
                .is_none_or(|kind| *kind == expected)
        };
        self.registrations.iter().any(|registration| {
            match (registration.relation, scope.relation) {
                (Relation::ListenedBy, None | Some(Relation::Dispatches)) => {
                    let event = key(&registration.source);
                    can_target(Kind::Event)
                        && (scope.relation.is_none() || event.2 == scope.dispatcher)
                        && scope
                            .possible_targets
                            .as_ref()
                            .is_none_or(|targets| targets.contains(&event))
                }
                (Relation::HandledBy, Some(Relation::DispatchesMessage)) => {
                    can_target(Kind::Message)
                        && registration
                            .details
                            .bus
                            .as_ref()
                            .is_some_and(|bus| scope.bus.as_ref().is_none_or(|known| known == bus))
                        && scope.possible_targets.as_ref().is_none_or(|targets| {
                            self.can_dispatch(targets, &registration.source.name)
                        })
                }
                _ => false,
            }
        })
    }

    /// The matches that an incomplete or nonconcrete message hierarchy leaves uncertain.
    fn hierarchy_gaps(&self) -> Gaps {
        let Self { graph, subject, .. } = *self;
        let mut relations = BTreeSet::new();
        let can_dispatch_to = |dispatch: &Occurrence, configured: &str| {
            dispatch
                .targets
                .iter()
                .any(|target| graph.dispatch_match_uncertain(&target.identity.name, configured))
        };
        let mut dispatches = graph
            .occurrences
            .iter()
            .filter(|occurrence| occurrence.relation == Relation::DispatchesMessage);
        let has_uncertain_dispatch = if subject.kind == Kind::Message {
            dispatches.any(|dispatch| can_dispatch_to(dispatch, &subject.name))
        } else {
            dispatches.any(|dispatch| {
                self.registrations.iter().any(|registration| {
                    registration.relation == Relation::HandledBy
                        && registration.details.bus.as_ref().is_some_and(|bus| {
                            let known = dispatch.details.bus.as_ref();
                            known.is_none_or(|known| known == bus)
                        })
                        && dispatch_transport_eligible(dispatch, registration)
                        && can_dispatch_to(dispatch, &registration.source.name)
                })
            })
        };
        if has_uncertain_dispatch {
            relations.insert(Relation::DispatchesMessage);
        }
        if subject.kind == Kind::Message {
            let configured = graph.occurrences.iter().map(|occurrence| {
                (
                    &occurrence.source.kind,
                    &occurrence.source.name,
                    occurrence.relation,
                )
            });
            let hidden = graph.gap_scopes.iter().filter_map(|scope| {
                let (kind, name, _) = scope.owner.as_ref()?;
                (scope.producer == Producer::Container).then_some((kind, name, scope.relation?))
            });
            for (kind, name, relation) in configured.chain(hidden) {
                let can_configure = relation == Relation::HandledBy
                    || (relation == Relation::RoutedTo
                        && (!is_wildcard(name) || self.sender_keys.contains("*")));
                if *kind == Kind::Message
                    && can_configure
                    && graph.message_match_uncertain(&subject.name, name)
                {
                    relations.insert(relation);
                }
            }
        }
        relations
            .into_iter()
            .map(|relation| (Producer::Php, Some(relation)))
            .collect()
    }
}

fn is_configured_callable(relation: Relation) -> bool {
    matches!(relation, Relation::CreatedBy | Relation::ConfiguredCall)
}

fn is_registration(relation: Relation) -> bool {
    matches!(relation, Relation::ListenedBy | Relation::HandledBy)
}

fn relation_can_target(relation: Relation, kind: &Kind) -> bool {
    match relation {
        Relation::Aliases | Relation::Injects | Relation::RoutedTo => *kind == Kind::Service,
        Relation::CreatedBy => matches!(kind, Kind::Service | Kind::Method | Kind::Function),
        Relation::ConfiguredCall => *kind == Kind::Method,
        Relation::Dispatches => *kind == Kind::Event,
        Relation::DispatchesMessage => *kind == Kind::Message,
        Relation::HandledBy => *kind == Kind::Method,
        Relation::Extends | Relation::Implements | Relation::InstanceOf => *kind == Kind::Class,
        Relation::Calls | Relation::ListenedBy => matches!(kind, Kind::Method | Kind::Function),
        Relation::References => matches!(kind, Kind::Class | Kind::Method | Kind::Function),
    }
}

fn is_wildcard(name: &str) -> bool {
    name == "*" || name.ends_with(r"\*")
}

fn namespace_matches(message: &str, configured: &str) -> bool {
    configured
        .strip_suffix(r"\*")
        .and_then(|namespace| message.strip_prefix(namespace))
        .is_some_and(|suffix| suffix.starts_with('\\'))
}
