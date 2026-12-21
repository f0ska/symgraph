use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroUsize;

use super::*;

type Key = (Kind, String);

fn key(identity: &Identity) -> Key {
    let name = match identity.kind {
        Kind::Class | Kind::Method | Kind::Function => {
            identity.name.trim_start_matches('\\').to_ascii_lowercase()
        }
        _ => identity.name.clone(),
    };
    (identity.kind.clone(), name)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Query {
    References,
    Dependencies,
    Callers,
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
    pub environment: &'static str,
    pub covered_roots: Vec<&'a str>,
    pub coverage: &'a [CoverageSummary],
    pub occurrences: Vec<Match<'a>>,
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
    pub details: &'a Details,
    pub resolution: &'static str,
}

#[derive(Serialize)]
pub struct MatchedTarget<'a> {
    #[serde(flatten)]
    pub target: &'a Target,
    pub declaration: Option<&'a Locator>,
}

#[derive(Serialize)]
pub struct CoverageSummary {
    #[serde(flatten)]
    pub source: Coverage,
    pub gap_count: usize,
    pub gaps_truncated: bool,
}

pub struct Graph {
    identities: BTreeMap<Key, Declaration>,
    occurrences: Vec<Occurrence>,
    coverage: Vec<CoverageSummary>,
}

impl Graph {
    pub fn new(sources: impl IntoIterator<Item = Evidence>) -> Self {
        let mut nodes = Vec::new();
        let mut occurrences = Vec::new();
        let mut coverage = Vec::new();

        for source in sources {
            nodes.extend(source.declarations);
            occurrences.extend(source.occurrences);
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
        let declared: BTreeSet<_> = identities.keys().cloned().collect();
        for occurrence in &occurrences {
            for identity in std::iter::once(&occurrence.source)
                .chain(occurrence.targets.iter().map(|target| &target.identity))
            {
                let entry = identities
                    .entry(key(identity))
                    .or_insert_with(|| Declaration {
                        identity: identity.clone(),
                        locator: None,
                    });
                if !declared.contains(&key(identity)) && identity < &entry.identity {
                    entry.identity = identity.clone();
                }
            }
        }
        for occurrence in &mut occurrences {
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
            coverage,
        }
    }

    pub fn answer(
        &self,
        query: Query,
        subject: &str,
        limit: NonZeroUsize,
    ) -> Result<Answer<'_>, LookupError> {
        let keys = if let Some(name) = subject.strip_prefix("service:") {
            vec![(Kind::Service, name.to_owned())]
        } else if let Some(name) = subject.strip_prefix("event:") {
            vec![(Kind::Event, name.to_owned())]
        } else {
            let name = subject.trim_start_matches('\\').to_ascii_lowercase();
            [Kind::Class, Kind::Method, Kind::Function]
                .into_iter()
                .map(|kind| (kind, name.clone()))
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
        if query == Query::Callers && !matches!(subject.kind, Kind::Method | Kind::Function) {
            return Err(LookupError::NotCallable);
        }

        let mut total = 0;
        let mut unresolved_count = 0;
        let mut matches = Vec::new();
        for occurrence in &self.occurrences {
            let includes_subject = occurrence
                .targets
                .iter()
                .any(|target| &target.identity == subject);
            let selected = match query {
                Query::References => includes_subject,
                Query::Dependencies => &occurrence.source == subject,
                Query::Callers => {
                    occurrence.producer == Producer::Php
                        && occurrence.relation == Relation::Calls
                        && includes_subject
                }
            };
            if !selected {
                continue;
            }
            total += 1;
            let resolution = if occurrence.targets.is_empty() {
                unresolved_count += 1;
                "unresolved"
            } else if occurrence
                .targets
                .iter()
                .any(|target| target.resolution == Resolution::Possible)
            {
                "possible"
            } else {
                "resolved"
            };
            if matches.len() < limit.get() {
                matches.push(Match {
                    relation: occurrence.relation,
                    source: &occurrence.source,
                    targets: occurrence
                        .targets
                        .iter()
                        .map(|target| MatchedTarget {
                            target,
                            declaration: self.identities[&key(&target.identity)].locator.as_ref(),
                        })
                        .collect(),
                    locator: &occurrence.locator,
                    producer: occurrence.producer,
                    details: &occurrence.details,
                    resolution,
                });
            }
        }
        let covered_roots = self
            .coverage
            .iter()
            .flat_map(|coverage| coverage.source.roots.iter().map(String::as_str))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        Ok(Answer {
            query,
            subject,
            environment: "dev",
            covered_roots,
            coverage: &self.coverage,
            occurrences: matches,
            unresolved_count,
            total,
            truncated: total > limit.get(),
        })
    }
}
