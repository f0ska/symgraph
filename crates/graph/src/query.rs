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
    origins_only: bool,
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
                    origins_only: false,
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
                origins_only: true,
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

    pub fn answer(
        &self,
        query: Query,
        subject: &str,
        limit: NonZeroUsize,
        offset: usize,
        argument_filters: &[(usize, String)],
    ) -> Result<Answer<'_>, LookupError> {
        let subject = self.resolve_subject(query, subject)?;
        let matching = QueryMatching::new(self, query, subject);
        let selection = matching.select(argument_filters);
        let incomplete_sources = matching.incomplete_sources(&selection);
        let page = matching.page(&selection, limit, offset);
        Ok(Answer {
            query,
            subject,
            incomplete_sources,
            occurrences: page.occurrences,
            registrations: page.registrations,
            unresolved_count: selection.unresolved_count,
            total: selection.occurrences.len(),
            truncated: page.truncated,
        })
    }

    fn resolve_subject(&self, query: Query, subject: &str) -> Result<&Identity, LookupError> {
        let subject = match self.lookup_subject(subject) {
            Err(LookupError::Unknown) if subject.contains(r"\\") => {
                self.lookup_subject(&subject.replace(r"\\", "\\"))?
            }
            result => result?,
        };
        if matches!(query, Query::Callers | Query::Origins)
            && !matches!(subject.kind, Kind::Method | Kind::Function)
        {
            return Err(LookupError::NotCallable);
        }
        // Calls target the declaration, also when a registration names the inheriting class.
        if query == Query::Callers
            && let Some(declaration) = self.inherited_methods.get(&key(subject))
        {
            return Ok(&self.identities[declaration].identity);
        }

        Ok(subject)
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
            details: Cow::Borrowed(&occurrence.details),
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

struct QueryMatching<'a> {
    graph: &'a Graph,
    query: Query,
    subject: &'a Identity,
    registrations: Vec<&'a Occurrence>,
    events: BTreeSet<&'a Identity>,
    messages: BTreeSet<(&'a Identity, &'a str)>,
    sender_keys: Option<BTreeSet<&'a str>>,
}

struct Selection<'a> {
    occurrences: Vec<&'a Occurrence>,
    unresolved_count: usize,
    alias_only: bool,
}

struct Page<'a> {
    occurrences: Vec<Match<'a>>,
    registrations: Vec<Match<'a>>,
    truncated: bool,
}

impl<'a> QueryMatching<'a> {
    fn new(graph: &'a Graph, query: Query, subject: &'a Identity) -> Self {
        let mut matching = Self {
            graph,
            query,
            subject,
            registrations: Vec::new(),
            events: BTreeSet::new(),
            messages: BTreeSet::new(),
            sender_keys: (query == Query::Dependencies && subject.kind == Kind::Message)
                .then(|| graph.sender_keys(&subject.name)),
        };
        if query == Query::Origins {
            for occurrence in &graph.occurrences {
                if is_registration(occurrence.relation)
                    && occurrence
                        .targets
                        .iter()
                        .any(|target| matching.matches_subject(occurrence, target))
                {
                    if occurrence.relation == Relation::ListenedBy {
                        matching.events.insert(&occurrence.source);
                    } else if let Some(bus) = occurrence.details.bus.as_deref() {
                        matching.messages.insert((&occurrence.source, bus));
                    }
                    matching.registrations.push(occurrence);
                }
            }
        }
        matching
    }

    fn matches_subject(&self, occurrence: &Occurrence, target: &Target) -> bool {
        let Self {
            graph,
            query,
            subject,
            ..
        } = *self;
        let follows_inherited_declaration = match query {
            Query::References => {
                is_registration(occurrence.relation) || is_configured_callable(occurrence.relation)
            }
            Query::Origins => is_registration(occurrence.relation),
            _ => false,
        };
        (query == Query::References
            && subject.kind == Kind::Message
            && occurrence.relation == Relation::DispatchesMessage
            && graph.message_matches(&target.identity.name, &subject.name))
            || &target.identity == subject
            || (follows_inherited_declaration
                && &graph.target_declaration(occurrence, target).identity == subject)
    }

    fn matches_target(&self, occurrence: &Occurrence, target: &Target) -> bool {
        let query = self.query;
        if query == Query::Origins {
            match occurrence.relation {
                Relation::Dispatches => self.events.contains(&target.identity),
                Relation::DispatchesMessage => self.registrations.iter().any(|registration| {
                    self.registration_matches(occurrence, target, registration)
                }),
                _ => false,
            }
        } else {
            self.matches_subject(occurrence, target)
        }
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

    fn origin_path_matches(&self, occurrence: &Occurrence, path: &DispatchPath) -> bool {
        occurrence.targets.iter().any(|target| {
            self.registrations.iter().any(|registration| {
                self.registration_matches(occurrence, target, registration)
                    && transport_eligible(&path.stamps, registration)
            })
        })
    }

    fn select(&self, argument_filters: &[(usize, String)]) -> Selection<'a> {
        let Self {
            graph,
            query,
            subject,
            sender_keys,
            ..
        } = self;
        let query = *query;
        let subject = *subject;
        let mut selected: Vec<_> = graph
            .occurrences
            .iter()
            .filter(|occurrence| {
                if !occurrence.details.dispatch_path.is_empty()
                    && !(query == Query::Origins
                        || (query == Query::References
                            && matches!(subject.kind, Kind::Event | Kind::Message)))
                {
                    return false;
                }
                let includes_subject = || {
                    occurrence
                        .targets
                        .iter()
                        .any(|target| self.matches_target(occurrence, target))
                };
                match query {
                    Query::Origins => occurrence.producer == Producer::Php && includes_subject(),
                    Query::References => includes_subject(),
                    Query::Dependencies => {
                        if let Some(keys) = sender_keys {
                            match occurrence.relation {
                                Relation::HandledBy => {
                                    graph.message_matches(&subject.name, &occurrence.source.name)
                                }
                                Relation::RoutedTo if !occurrence.details.attribute_fallback => {
                                    keys.contains(occurrence.source.name.as_str())
                                }
                                Relation::RoutedTo => {
                                    graph.message_matches(&subject.name, &occurrence.source.name)
                                }
                                _ => false,
                            }
                        } else {
                            &occurrence.source == subject
                        }
                    }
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
                    .find(|target| self.matches_target(item, target));
                (
                    item.relation,
                    target.map(|target| &target.identity),
                    &item.source,
                    &item.locator,
                )
            });
        }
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
        Selection {
            occurrences: selected,
            unresolved_count,
            alias_only,
        }
    }

    fn page(mut self, selection: &Selection<'a>, limit: NonZeroUsize, offset: usize) -> Page<'a> {
        let graph = self.graph;
        let query = self.query;
        let page: Vec<_> = selection
            .occurrences
            .iter()
            .copied()
            .skip(offset)
            .take(limit.get())
            .collect();
        let matches = page
            .iter()
            .map(|occurrence| {
                let mut item = graph.render_match(occurrence, |target| {
                    query == Query::Dependencies || self.matches_target(occurrence, target)
                });
                if query == Query::Origins && occurrence.relation == Relation::DispatchesMessage {
                    let paths = &occurrence.details.dispatch_path;
                    let eligible = |path: &DispatchPath| self.origin_path_matches(occurrence, path);
                    if !paths.iter().all(eligible) {
                        let paths = paths
                            .iter()
                            .filter(|path| eligible(path))
                            .cloned()
                            .collect();
                        item.details.to_mut().dispatch_path = paths;
                    }
                }
                item
            })
            .collect();
        let mut registrations = std::mem::take(&mut self.registrations);
        if !registrations.is_empty() {
            registrations.retain(|registration| {
                page.iter().any(|occurrence| {
                    occurrence
                        .targets
                        .iter()
                        .any(|target| self.registration_matches(occurrence, target, registration))
                })
            });
            registrations.sort_by_key(|item| {
                (
                    item.relation,
                    item.targets
                        .iter()
                        .find(|target| self.matches_subject(item, target))
                        .map(|target| &target.identity),
                    &item.source,
                    &item.locator,
                )
            });
        }
        let registrations = registrations
            .into_iter()
            .map(|item| graph.render_match(item, |target| self.matches_subject(item, target)))
            .collect();
        Page {
            occurrences: matches,
            registrations,
            truncated: selection.occurrences.len().saturating_sub(offset) > limit.get(),
        }
    }

    fn incomplete_sources(&self, selection: &Selection<'a>) -> Vec<Producer> {
        let Self {
            graph,
            query,
            subject,
            sender_keys,
            ..
        } = self;
        let query = *query;
        let subject = *subject;
        let subject_key = key(subject);
        let event_keys: BTreeSet<_> = self.events.iter().copied().map(key).collect();
        let message_keys: Vec<_> = self
            .messages
            .iter()
            .copied()
            .map(|(message, bus)| (key(message), bus))
            .collect();
        let mapped_receivers: Vec<_> = if query == Query::References && subject.kind == Kind::Method
        {
            graph
                .inherited_methods
                .iter()
                .filter_map(|(receiver, declaration)| {
                    (declaration == &subject_key).then_some(receiver)
                })
                .collect()
        } else {
            Vec::new()
        };
        let mut incomplete_sources = graph
            .gap_scopes
            .iter()
            .filter(|scope| query == Query::Origins || !scope.origins_only)
            .filter(|scope| {
                matches!(query, Query::Dependencies | Query::Origins)
                    || scope.possible_targets.as_ref().is_none_or(|targets| {
                        if subject.kind == Kind::Message
                            && scope.relation == Some(Relation::DispatchesMessage)
                        {
                            targets.iter().any(|target| {
                                graph.message_matches(&target.1, &subject.name)
                                    || graph.dispatch_match_uncertain(&target.1, &subject.name)
                            })
                        } else {
                            targets.contains(&subject_key)
                        }
                    })
            })
            .filter(|scope| match query {
                Query::Dependencies => {
                    scope.owner.as_ref().is_none_or(|owner| {
                        owner == &subject_key
                            || sender_keys.as_ref().is_some_and(|keys| {
                                owner.0 == Kind::Message
                                    && match scope.relation {
                                        Some(Relation::HandledBy) => {
                                            graph.message_matches(&subject.name, &owner.1)
                                        }
                                        Some(Relation::RoutedTo) => keys.contains(owner.1.as_str()),
                                        _ => false,
                                    }
                            })
                    }) && match scope.producer {
                        Producer::Php => {
                            matches!(subject.kind, Kind::Class | Kind::Method | Kind::Function)
                        }
                        Producer::Container => {
                            if matches!(
                                scope.relation,
                                Some(Relation::HandledBy | Relation::RoutedTo)
                            ) {
                                subject.kind == Kind::Message
                            } else {
                                subject.kind == Kind::Service
                                    && !(selection.alias_only
                                        && scope.owner.is_none()
                                        && scope.relation == Some(Relation::Injects))
                            }
                        }
                        Producer::EventDispatcher => subject.kind == Kind::Event,
                        Producer::Router | Producer::Twig => false,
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
                    Producer::Router | Producer::Twig => false,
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
                                && (scope.relation != Some(Relation::Dispatches)
                                    || event_keys.iter().any(|event| event.2 == scope.dispatcher))
                                && scope
                                    .target_kind
                                    .as_ref()
                                    .is_none_or(|kind| *kind == Kind::Event)
                                && scope
                                    .possible_targets
                                    .as_ref()
                                    .is_none_or(|targets| !targets.is_disjoint(&event_keys))
                        }
                        Some(Relation::DispatchesMessage) => {
                            scope
                                .target_kind
                                .as_ref()
                                .is_none_or(|kind| *kind == Kind::Message)
                                && message_keys.iter().any(|(message, bus)| {
                                    scope.bus.as_deref().is_none_or(|known| known == *bus)
                                        && scope.possible_targets.as_ref().is_none_or(|targets| {
                                            targets.iter().any(|target| {
                                                graph.message_matches(&target.1, &message.1)
                                                    || graph.dispatch_match_uncertain(
                                                        &target.1, &message.1,
                                                    )
                                            })
                                        })
                                })
                        }
                        _ => false,
                    },
                    Producer::Container => {
                        scope.relation == Some(Relation::HandledBy)
                            && subject.kind == Kind::Method
                            && scope
                                .target_kind
                                .as_ref()
                                .is_none_or(|kind| kind == &subject.kind)
                            && scope
                                .possible_targets
                                .as_ref()
                                .is_none_or(|targets| targets.contains(&subject_key))
                    }
                },
                Query::References => {
                    scope.method_constraint.as_ref().is_none_or(|constraint| {
                        constraint.matches(&subject_key)
                            || mapped_receivers
                                .iter()
                                .any(|receiver| constraint.matches(receiver))
                    }) && (scope.relation != Some(Relation::Dispatches)
                        || subject.dispatcher == scope.dispatcher)
                        && scope
                            .target_kind
                            .as_ref()
                            .is_none_or(|kind| kind == &subject.kind)
                        && scope.relation.map_or(
                            scope.producer == Producer::Php
                                && matches!(
                                    subject.kind,
                                    Kind::Class
                                        | Kind::Method
                                        | Kind::Function
                                        | Kind::Event
                                        | Kind::Message
                                ),
                            |relation| relation_can_target(relation, &subject.kind),
                        )
                }
            })
            .map(|scope| scope.producer)
            .collect::<BTreeSet<_>>();
        let sender_gap = |sending: &Option<DispatchSending>| {
            let Some(DispatchSending::OverrideCandidates(candidates)) = sending else {
                return false;
            };
            candidates.iter().any(|candidate| {
                candidate.configured_service.is_none()
                    && graph
                        .messenger_senders
                        .as_ref()
                        .is_none_or(|table| table.contains_key(&candidate.transport))
            })
        };
        if selection.occurrences.iter().any(|occurrence| {
            sender_gap(&occurrence.details.sending)
                || occurrence.details.dispatch_path.iter().any(|path| {
                    sender_gap(&path.sending)
                        && (query != Query::Origins || self.origin_path_matches(occurrence, path))
                })
        }) {
            incomplete_sources.insert(Producer::Container);
        }
        let hierarchy_gap = match query {
            Query::References if subject.kind == Kind::Message => {
                graph.occurrences.iter().any(|item| {
                    item.relation == Relation::DispatchesMessage
                        && item.targets.iter().any(|target| {
                            graph.dispatch_match_uncertain(&target.identity.name, &subject.name)
                        })
                })
            }
            Query::Origins => graph.occurrences.iter().any(|item| {
                item.relation == Relation::DispatchesMessage
                    && self.registrations.iter().any(|registration| {
                        registration.relation == Relation::HandledBy
                            && registration.details.bus.as_ref().is_some_and(|bus| {
                                item.details.bus.as_ref().is_none_or(|known| known == bus)
                            })
                            && dispatch_transport_eligible(item, registration)
                            && item.targets.iter().any(|target| {
                                graph.dispatch_match_uncertain(
                                    &target.identity.name,
                                    &registration.source.name,
                                )
                            })
                    })
            }),
            Query::Dependencies if subject.kind == Kind::Message => {
                let uncertain = |configured: &str, relation| {
                    (relation == Relation::HandledBy
                        || (relation == Relation::RoutedTo
                            && (!is_wildcard(configured)
                                || sender_keys.as_ref().is_some_and(|keys| keys.contains("*")))))
                        && graph.message_match_uncertain(&subject.name, configured)
                };
                graph.occurrences.iter().any(|item| {
                    item.source.kind == Kind::Message && uncertain(&item.source.name, item.relation)
                }) || graph.gap_scopes.iter().any(|scope| {
                    scope.producer == Producer::Container
                        && scope.owner.as_ref().is_some_and(|owner| {
                            owner.0 == Kind::Message
                                && scope
                                    .relation
                                    .is_some_and(|relation| uncertain(&owner.1, relation))
                        })
                })
            }
            _ => false,
        };
        if hierarchy_gap {
            incomplete_sources.insert(Producer::Php);
        }
        incomplete_sources.into_iter().collect()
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
