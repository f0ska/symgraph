use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;
use symgraph_graph::{ConstructorBinding, ConstructorWiring};

use super::{ContainerRecords, field, php_name};

enum Service<'a> {
    Definition(&'a Value),
    Alias(&'a Value),
    Opaque,
}

pub(super) fn collect(containers: [&ContainerRecords<'_>; 2]) -> ConstructorWiring {
    let mut ids = BTreeMap::new();
    for records in containers {
        for (id, service) in records
            .definitions
            .iter()
            .map(|(id, record)| (id, Service::Definition(record)))
            .chain(
                records
                    .aliases
                    .iter()
                    .map(|(id, record)| (id, Service::Alias(record))),
            )
            .chain(records.services.iter().map(|(id, _)| (id, Service::Opaque)))
        {
            ids.entry(id.as_str())
                .and_modify(|existing| *existing = Service::Opaque)
                .or_insert(service);
        }
    }
    let mut bindings = Vec::new();
    for records in containers {
        for (id, record) in &records.definitions {
            if let Some(class) = field(record, "class").filter(|class| php_name(class)) {
                let slots = match ids.get(id.as_str()) {
                    Some(Service::Definition(_)) if ordinary(record) => record
                        .get("arguments")
                        .and_then(Value::as_array)
                        .map(|arguments| {
                            arguments
                                .iter()
                                .map(|argument| resolve_reference(argument, &ids))
                                .collect()
                        }),
                    _ => None,
                };
                bindings.push(ConstructorBinding {
                    class: class.to_owned(),
                    slots,
                });
            }
            collect_inline_factory(record, &mut bindings);
            if let Some(arguments) = record.get("arguments") {
                visit(arguments, &mut bindings);
            }
        }
        for (_, record) in &records.services {
            opaque(record.as_str(), &mut bindings);
        }
    }
    ConstructorWiring(bindings)
}

fn ordinary(record: &Value) -> bool {
    ["synthetic", "abstract", "lazy"]
        .into_iter()
        .all(|flag| record.get(flag).and_then(Value::as_bool) == Some(false))
        && [
            "factory",
            "factory_service",
            "factory_class",
            "factory_method",
            "factory_function",
            "calls",
            "errors",
        ]
        .into_iter()
        .all(|field| record.get(field).is_none())
        && record
            .get("arguments")
            .is_some_and(|args| args.is_array() || args.is_object())
        && record
            .get("tags")
            .and_then(Value::as_array)
            .is_some_and(|tags| {
                tags.iter()
                    .all(|tag| field(tag, "name").is_some_and(|name| name != "container.error"))
            })
}

fn resolve_reference<'a>(argument: &Value, ids: &BTreeMap<&'a str, Service<'a>>) -> Option<String> {
    if field(argument, "type") != Some("service") || argument.as_object()?.len() != 2 {
        return None;
    }
    let mut id = field(argument, "id")?;
    let mut visited = BTreeSet::new();
    while visited.insert(id) {
        match ids.get(id)? {
            Service::Alias(record) => id = field(record, "service")?,
            Service::Definition(record) if ordinary(record) => {
                return field(record, "class")
                    .filter(|class| php_name(class))
                    .map(str::to_owned);
            }
            _ => return None,
        }
    }
    None
}

fn collect_inline_factory(record: &Value, bindings: &mut Vec<ConstructorBinding>) {
    opaque(
        field(record, "factory_service")
            .and_then(|service| service.strip_prefix("inline factory service ("))
            .and_then(|service| service.strip_suffix(')')),
        bindings,
    );
}

fn is_inline_definition(value: &Value) -> bool {
    field(value, "class").is_some()
        && value
            .get("arguments")
            .is_some_and(|args| args.is_array() || args.is_object())
        && [
            "public",
            "synthetic",
            "lazy",
            "shared",
            "abstract",
            "autowire",
            "autoconfigure",
            "deprecated",
        ]
        .into_iter()
        .all(|flag| value.get(flag).is_some_and(Value::is_boolean))
}

fn visit(value: &Value, bindings: &mut Vec<ConstructorBinding>) {
    if let Some(items) = value.as_array() {
        for item in items {
            visit(item, bindings);
        }
    } else if let Some(items) = value.as_object() {
        if is_inline_definition(value) {
            opaque(field(value, "class"), bindings);
            collect_inline_factory(value, bindings);
        }
        for item in items.values() {
            visit(item, bindings);
        }
    }
}

fn opaque(class: Option<&str>, bindings: &mut Vec<ConstructorBinding>) {
    if let Some(class) = class.filter(|class| php_name(class)) {
        bindings.push(ConstructorBinding {
            class: class.to_owned(),
            slots: None,
        });
    }
}
