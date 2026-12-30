//! Template directories of the dev Twig loader.

use std::path::Path;

use serde_json::Value;
use symgraph_graph::{Evidence, Identity, Kind, Producer, SourceFailure, TemplateRoot};

use crate::{Export, entries, pointer};

pub(crate) const TEMPLATES: Export = Export {
    command: "debug:twig",
    label: "debug:twig",
    producer: Producer::Twig,
    options: &[],
};

/// Reads the loader paths when `container` declares the stock command, and none without it.
pub fn template_roots(
    root: &Path,
    command: &[String],
    container: &Evidence,
) -> Result<Vec<TemplateRoot>, SourceFailure> {
    let service = Identity::new(Kind::Service, "twig.command.debug");
    if !container
        .declarations
        .iter()
        .any(|declaration| declaration.identity == service)
    {
        return Ok(Vec::new());
    }
    read_template_roots(&TEMPLATES.read(root, command)?)
}

/// Reads every path of every namespace in the order of the loader. The export also holds private
/// global values.
pub(crate) fn read_template_roots(value: &Value) -> Result<Vec<TemplateRoot>, SourceFailure> {
    let unsupported = || TEMPLATES.failure("unsupported Twig JSON schema");
    // Symfony omits `loader_paths` when no filesystem loader has a path.
    value
        .get("functions")
        .filter(|functions| functions.is_object())
        .ok_or_else(unsupported)?;
    let Some(namespaces) = value.get("loader_paths") else {
        return Ok(Vec::new());
    };
    let mut roots = Vec::new();
    for (namespace, paths) in entries(namespaces).ok_or_else(unsupported)? {
        let parent = pointer("/loader_paths", &namespace);
        for (index, path) in entries(paths).ok_or_else(unsupported)? {
            let path = path.as_str().ok_or_else(unsupported)?;
            roots.push(TemplateRoot {
                // Symfony shows the main namespace as `(None)`.
                namespace: namespace.strip_prefix('@').map(str::to_owned),
                path: path.to_owned(),
                locator: TEMPLATES.locator(&pointer(&parent, &index)),
            });
        }
    }
    Ok(roots)
}
