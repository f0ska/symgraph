//! Routes whose controller runs a method or reaches it through calls.

use std::collections::{BTreeMap, BTreeSet};

use crate::{
    Evidence, Identity, Kind, LoadedRoute, NameCallers, Relation, Resolution,
    query::{Key, key},
};

pub(crate) struct RouteCallers<'a> {
    /// Each route by name with the declared method that it runs.
    controllers: BTreeMap<&'a str, Option<&'a Identity>>,
    /// The names of the routes by the method that they run.
    routes: BTreeMap<Key, BTreeSet<&'a str>>,
    /// The names of the routes by the class of their controller, which can inherit the method.
    classes: BTreeMap<Key, BTreeSet<&'a str>>,
    /// The symbols around the resolved calls of each method and function.
    callers: BTreeMap<Key, BTreeSet<Key>>,
    /// The targets of every call, also of those that Mago marks as possible.
    called: BTreeSet<Key>,
}

/// A route with the declared method that it runs, when it is known.
pub(crate) type RouteUse<'a> = (&'a str, Option<&'a Identity>);

impl<'a> RouteCallers<'a> {
    pub(crate) fn of(evidence: &'a [Evidence]) -> Self {
        let resolver = Controllers::of(evidence);
        let mut controllers = BTreeMap::new();
        let mut routes = BTreeMap::<_, BTreeSet<_>>::new();
        let mut classes = BTreeMap::<_, BTreeSet<_>>::new();
        for route in evidence.iter().flat_map(|source| &source.routes) {
            let controller = resolver.controller(route);
            let name = route.name.as_str();
            controllers.insert(name, controller.as_ref().map(|(_, method)| *method));
            if let Some((class, method)) = controller {
                routes.entry(key(method)).or_default().insert(name);
                classes.entry(class).or_default().insert(name);
            }
        }
        let mut callers = BTreeMap::<_, BTreeSet<_>>::new();
        let mut called = BTreeSet::new();
        for call in evidence
            .iter()
            .flat_map(|source| &source.occurrences)
            .filter(|occurrence| occurrence.relation == Relation::Calls)
        {
            for target in &call.targets {
                let callee = key(&target.identity);
                if target.resolution == Resolution::Resolved {
                    let callers = callers.entry(callee.clone()).or_default();
                    callers.insert(key(&call.source));
                }
                called.insert(callee);
            }
        }
        Self {
            controllers,
            routes,
            classes,
            callers,
            called,
        }
    }

    pub(crate) fn route(&self, name: &'a str) -> RouteUse<'a> {
        (name, self.controllers.get(name).copied().flatten())
    }

    /// The routes that run one of `callers.run`, and those that run or reach through calls one
    /// of `callers.called`.
    pub(crate) fn reaching(&self, callers: &NameCallers) -> BTreeSet<RouteUse<'a>> {
        let mut reached = BTreeSet::new();
        let mut open: Vec<_> = callers.called.iter().map(key).collect();
        while let Some(method) = open.pop() {
            if let Some(callers) = self.callers.get(&method) {
                open.extend(callers.difference(&reached).cloned());
            }
            reached.insert(method);
        }
        reached.extend(callers.run.iter().map(key));
        reached
            .iter()
            .filter_map(|method| self.routes.get(method))
            .flatten()
            .map(|name| self.route(name))
            .collect()
    }

    /// The routes that run a method of `class`, also an inherited one.
    pub(crate) fn of_class(&self, class: &Identity) -> BTreeSet<RouteUse<'a>> {
        let names = self.classes.get(&key(class)).into_iter().flatten();
        names.map(|name| self.route(name)).collect()
    }

    pub(crate) fn is_called(&self, callable: &Identity) -> bool {
        self.called.contains(&key(callable))
    }
}

/// Finds the method that `_controller` names, as Symfony does.
struct Controllers<'a> {
    methods: BTreeMap<Key, &'a Identity>,
    /// The declaration of each inherited method.
    inherited: BTreeMap<Key, Key>,
    /// The target of each alias.
    aliases: BTreeMap<&'a str, &'a str>,
    /// The class of each other service, when the container shows it.
    services: BTreeMap<&'a str, Option<&'a str>>,
}

impl<'a> Controllers<'a> {
    fn of(evidence: &'a [Evidence]) -> Self {
        let mut found = Self {
            methods: BTreeMap::new(),
            inherited: BTreeMap::new(),
            aliases: BTreeMap::new(),
            services: BTreeMap::new(),
        };
        for source in evidence {
            for declaration in &source.declarations {
                let identity = &declaration.identity;
                if identity.kind == Kind::Method {
                    found.methods.insert(key(identity), identity);
                }
            }
            for method in &source.inherited_methods {
                let receiver = key(&method.receiver);
                found.inherited.insert(receiver, key(&method.declaration));
            }
            for occurrence in &source.occurrences {
                let service = occurrence.source.name.as_str();
                let target = occurrence.targets.first();
                let target = target.map(|target| target.identity.name.as_str());
                match (occurrence.relation, target) {
                    (Relation::Aliases, Some(target)) => {
                        found.aliases.insert(service, target);
                    }
                    (Relation::InstanceOf, class) => {
                        found.services.insert(service, class);
                    }
                    _ => {}
                }
            }
        }
        found
    }

    /// The class of the controller and the declaration of its method.
    fn controller(&self, route: &LoadedRoute) -> Option<(Key, &'a Identity)> {
        let controller = route.controller.as_deref()?;
        let (owner, method) = controller
            .split_once("::")
            .unwrap_or((controller, "__invoke"));
        let mut service = owner;
        let mut followed = BTreeSet::new();
        while let Some(target) = self.aliases.get(service)
            && followed.insert(service)
        {
            service = target;
        }
        let class = match self.services.get(service) {
            Some(class) => (*class)?,
            None => service,
        };
        let method = key(&Identity::new(Kind::Method, format!("{class}::{method}")));
        let declared = |method| self.methods.get(method).copied();
        let method = declared(&method).or_else(|| declared(self.inherited.get(&method)?))?;
        Some((key(&Identity::new(Kind::Class, class)), method))
    }
}
