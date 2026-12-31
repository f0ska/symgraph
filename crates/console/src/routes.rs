//! Route names that the dev router can generate, and the template names in its routes.

use std::{collections::BTreeSet, path::Path};

use serde_json::Value;
use symgraph_graph::{LoadedRoute, NameOrigin, Producer, SourceFailure, TemplateName};

use crate::{Export, entries, exported_name, field, pointer, template_names};

pub(crate) const ROUTES: Export = Export {
    command: "debug:router",
    label: "debug:router --show-aliases",
    producer: Producer::Router,
    options: &["--show-aliases"],
};

#[derive(Debug, Default)]
pub struct LoadedRoutes {
    /// Every name that `UrlGenerator::generate` accepts for some locale.
    pub names: BTreeSet<String>,
    pub routes: BTreeSet<LoadedRoute>,
    /// The names of Twig templates in the defaults of the routes.
    pub template_names: BTreeSet<TemplateName>,
}

pub fn loaded_routes(root: &Path, command: &[String]) -> Result<LoadedRoutes, SourceFailure> {
    read_routes(&ROUTES.read(root, command)?)
}

pub(crate) fn read_routes(value: &Value) -> Result<LoadedRoutes, SourceFailure> {
    let unsupported = || ROUTES.failure("unsupported route JSON schema");
    let mut names = BTreeSet::new();
    let mut routes = BTreeSet::new();
    let mut template_names = BTreeSet::new();
    for (name, route) in entries(value).ok_or_else(unsupported)? {
        let defaults = route
            .get("defaults")
            .filter(|defaults| defaults.is_object() || defaults.is_array())
            .ok_or_else(unsupported)?;
        let path = pointer(&pointer("", &name), "defaults");
        let origin = NameOrigin::Route(name.clone());
        template_names::collect(defaults, &path, ROUTES, &origin, &mut template_names);
        routes.insert(LoadedRoute {
            name: name.clone(),
            controller: field(defaults, "_controller").map(str::to_owned),
        });
        let aliases = match route.get("aliases") {
            None => Vec::new(),
            Some(aliases) => aliases
                .as_array()
                .ok_or_else(unsupported)?
                .iter()
                .map(exported_name)
                .collect::<Option<_>>()
                .ok_or_else(unsupported)?,
        };
        // The generator tries `<name>.<locale>` before `<name>`.
        if let Some(canonical) = field(defaults, "_canonical_route")
            && std::iter::once(&name)
                .chain(&aliases)
                .any(|name| has_locale_suffix(name, canonical))
        {
            names.insert(canonical.to_owned());
        }
        if let Some(locale) = field(defaults, "_locale") {
            names.extend(aliases.iter().filter_map(|alias| {
                let base = alias.strip_suffix(locale)?.strip_suffix('.')?;
                Some(base.to_owned())
            }));
        }
        names.insert(name);
        names.extend(aliases);
    }
    Ok(LoadedRoutes {
        names,
        routes,
        template_names,
    })
}

fn has_locale_suffix(name: &str, canonical: &str) -> bool {
    name.strip_prefix(canonical)
        .and_then(|suffix| suffix.strip_prefix('.'))
        .is_some_and(|locale| !locale.is_empty())
}
