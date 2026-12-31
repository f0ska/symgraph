//! Names of Twig templates in Console exports.

use std::collections::BTreeSet;

use serde_json::Value;
use symgraph_graph::{ComponentTemplates, Evidence, NameOrigin, NamePart, NameText, TemplateName};

use crate::{Export, entries, pointer};

const COMPONENT_FINDER: &str = "ux.twig_component.component_template_finder";

/// Reads the arguments and tags of every definition, with the inline definitions in them.
pub(crate) fn read_container(value: &Value, export: Export<'_>, evidence: &mut Evidence) {
    let definitions = value.get("definitions").and_then(entries);
    for (id, record) in definitions.into_iter().flatten() {
        let path = pointer("/definitions", &id);
        for key in ["arguments", "tags"] {
            if let Some(value) = record.get(key) {
                collect(
                    value,
                    &pointer(&path, key),
                    export,
                    &NameOrigin::Place,
                    &mut evidence.template_names,
                );
            }
        }
        if id == COMPONENT_FINDER {
            evidence.component_templates = Some(ComponentTemplates {
                directory: component_directory(record),
                locator: export.locator(&path),
            });
        }
    }
}

/// The finder falls back to `components` when its second argument is null.
fn component_directory(record: &Value) -> String {
    let arguments = record.get("arguments").and_then(entries);
    let directory = arguments
        .into_iter()
        .flatten()
        .find(|(key, _)| key == "1" || key == "$directory")
        .and_then(|(_, value)| value.as_str())
        .unwrap_or("components");
    let directory = NameText::new([NamePart::Literal(format!("{directory}/"))]);
    directory.complete().unwrap_or_default().to_owned()
}

/// Collects the strings and keys below `value` that are template names.
pub(crate) fn collect(
    value: &Value,
    path: &str,
    export: Export<'_>,
    origin: &NameOrigin,
    names: &mut BTreeSet<TemplateName>,
) {
    if let Some(text) = value.as_str() {
        names.extend(name(text, path, export, origin));
        return;
    }
    for (key, value) in entries(value).into_iter().flatten() {
        let path = pointer(path, &key);
        names.extend(name(&key, &path, export, origin));
        collect(value, &path, export, origin, names);
    }
}

fn name(text: &str, path: &str, export: Export<'_>, origin: &NameOrigin) -> Option<TemplateName> {
    let text = NameText::of_configuration([NamePart::Literal(text.to_owned())]);
    text.ends_in_twig().then(|| TemplateName {
        text,
        locator: export.locator(path),
        loading_site: false,
        exact: true,
        origin: origin.clone(),
    })
}
