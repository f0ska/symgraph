//! The class behind a service ID or its alias.

use std::collections::{BTreeMap, BTreeSet};

use crate::{Evidence, Relation};

#[derive(Default)]
pub(crate) struct ServiceClasses<'a> {
    /// The target of each alias.
    aliases: BTreeMap<&'a str, &'a str>,
    /// The class of each other service, when the container shows it.
    classes: BTreeMap<&'a str, Option<&'a str>>,
}

impl<'a> ServiceClasses<'a> {
    pub(crate) fn of(evidence: &'a [Evidence]) -> Self {
        let mut found = Self::default();
        for occurrence in evidence.iter().flat_map(|source| &source.occurrences) {
            let service = occurrence.source.name.as_str();
            let target = occurrence.targets.first();
            let target = target.map(|target| target.identity.name.as_str());
            match (occurrence.relation, target) {
                (Relation::Aliases, Some(target)) => {
                    found.aliases.insert(service, target);
                }
                (Relation::InstanceOf, class) => {
                    found.classes.insert(service, class);
                }
                _ => {}
            }
        }
        found
    }

    /// The ID that `service` stands for, after its aliases.
    pub(crate) fn target<'b>(&self, mut service: &'b str) -> &'b str
    where
        'a: 'b,
    {
        let mut followed = BTreeSet::new();
        while let Some(target) = self.aliases.get(service)
            && followed.insert(service)
        {
            service = target;
        }
        service
    }

    /// The class of a service that is not an alias. The inner value is `None` when the container
    /// does not show the class.
    pub(crate) fn class(&self, service: &str) -> Option<Option<&'a str>> {
        self.classes.get(service).copied()
    }
}
