//! Listener registrations that belong to the application.

use std::collections::BTreeMap;

use crate::{
    Evidence, Identity, Kind, Locator, Relation,
    query::{Key, key},
};

pub(super) struct Registration<'a> {
    pub event: &'a Identity,
    /// The registered method or function. None when Console gives it no usable name.
    pub callable: Option<&'a Identity>,
    /// The application method or function that declares the callable. A listener can inherit it.
    pub declaration: Option<&'a Identity>,
    /// The declaration of the callable, the registered class when the method is declared outside
    /// application PHP, or the Console record without a callable.
    pub locator: &'a Locator,
    pub console: &'a Locator,
}

/// Lists registrations on every dispatcher whose callable is declared in application PHP,
/// directly or through inheritance, belongs to an application class or has no usable name.
pub(super) fn application_registrations(evidence: &[Evidence]) -> Vec<Registration<'_>> {
    let mut declarations = BTreeMap::<Key, (&Identity, &Locator)>::new();
    let mut classes = BTreeMap::<Key, &Locator>::new();
    for source in evidence {
        for declaration in &source.declarations {
            let Some(locator) = &declaration.locator else {
                continue;
            };
            if !source.is_application(declaration) {
                continue;
            }
            let identity = &declaration.identity;
            match identity.kind {
                Kind::Method | Kind::Function => {
                    declarations
                        .entry(key(identity))
                        .or_insert((identity, locator));
                }
                Kind::Class => {
                    classes.entry(key(identity)).or_insert(locator);
                }
                _ => {}
            }
        }
    }
    let inherited: BTreeMap<_, _> = evidence
        .iter()
        .flat_map(|source| &source.inherited_methods)
        .map(|method| (key(&method.receiver), key(&method.declaration)))
        .collect();
    evidence
        .iter()
        .flat_map(|source| &source.occurrences)
        .filter(|occurrence| occurrence.relation == Relation::ListenedBy)
        .filter_map(|occurrence| {
            let callable = occurrence.targets.first().map(|target| &target.identity);
            let (declaration, locator) = match callable {
                Some(callable) => {
                    let callable_key = key(callable);
                    let declared = declarations
                        .get(&callable_key)
                        .or_else(|| declarations.get(inherited.get(&callable_key)?));
                    match declared {
                        Some(&(declaration, locator)) => (Some(declaration), locator),
                        None => {
                            let (class, _) = callable.name.split_once("::")?;
                            let class = Identity::new(Kind::Class, class);
                            (None, *classes.get(&key(&class))?)
                        }
                    }
                }
                None => (None, &occurrence.locator),
            };
            Some(Registration {
                event: &occurrence.source,
                callable,
                declaration,
                locator,
                console: &occurrence.locator,
            })
        })
        .collect()
}
