//! Checks that application code constructs the event classes its listeners expect.

use std::collections::{BTreeMap, BTreeSet};

use super::{Finding, Level, Report, Undecided, listeners::application_registrations};
use crate::{
    Evidence, Identity, Kind,
    query::{Key, key},
};

pub(super) const CHECK: &str = "event_classes";

pub(super) fn check(
    evidence: &[Evidence],
    mut undecided: Vec<Undecided>,
    report: &mut Report,
) -> BTreeMap<Key, BTreeSet<Key>> {
    let mut listeners = BTreeMap::<_, BTreeSet<_>>::new();
    let parameters: BTreeMap<_, _> = evidence
        .iter()
        .flat_map(|source| &source.first_parameter_classes)
        .map(|(callable, class)| (key(callable), class))
        .collect();
    let application = application_classes(evidence);
    let constructed = constructed_classes(evidence);
    let mut examined = 0;
    let mut findings = Vec::new();
    for registration in application_registrations(evidence) {
        let Some(declaration) = registration.declaration else {
            continue;
        };
        let Some(&class) = parameters.get(&key(declaration)) else {
            undecided.push(Undecided {
                reason: "event_class_unknown",
                locator: Some(registration.locator.clone()),
                source: registration.callable.cloned(),
            });
            continue;
        };
        let class_key = key(class);
        if !application.contains(&class_key) {
            continue;
        }
        examined += 1;
        if !constructed.contains(&class_key) {
            listeners
                .entry(class_key)
                .or_default()
                .insert(key(declaration));
            findings.push(Finding {
                check: CHECK,
                reason: "event_class_not_constructed",
                level: Level::Possible,
                doubt: Some("construction_not_visible"),
                message: None,
                subject: Some(class.clone()),
                source: registration.callable.cloned(),
                locator: registration.locator.clone(),
                registration: Some(registration.console.clone()),
                template_possibly_unused: false,
            });
        }
    }
    report.finish_check(CHECK, None, examined, findings, undecided);
    listeners
}

fn application_classes(evidence: &[Evidence]) -> BTreeSet<Key> {
    evidence
        .iter()
        .flat_map(|source| {
            source.declarations.iter().filter(|declaration| {
                declaration.identity.kind == Kind::Class && source.is_application(declaration)
            })
        })
        .map(|declaration| key(&declaration.identity))
        .collect()
}

/// Returns every constructed class with its ancestors, because a listener accepts a descendant.
fn constructed_classes(evidence: &[Evidence]) -> BTreeSet<Key> {
    let mut classes: BTreeSet<_> = evidence
        .iter()
        .flat_map(|source| &source.constructed_classes)
        .map(key)
        .collect();
    let class = |name: &String| key(&Identity::new(Kind::Class, name));
    let ancestors: Vec<_> = evidence
        .iter()
        .flat_map(|source| &source.message_hierarchies)
        .filter(|hierarchy| classes.contains(&class(&hierarchy.name)))
        .flat_map(|hierarchy| hierarchy.ancestors.iter().map(class))
        .collect();
    classes.extend(ancestors);
    classes
}
