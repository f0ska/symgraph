use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;
use symgraph_graph::{
    ConstructorBinding, ConstructorSlot, ConstructorTarget, ConstructorWiring, ScalarKind,
};

use super::{ContainerRecords, Evidence, field, messenger, php_identifier, php_name, workflows};

pub(super) enum Service<'a> {
    Definition(&'a Value),
    Alias(&'a Value),
    Opaque,
}

pub(super) fn collect(
    containers: [&ContainerRecords<'_>; 2],
    evidence: &mut Evidence,
) -> (ConstructorWiring, BTreeMap<String, String>) {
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
    let messenger_buses = messenger::collect(containers, &ids, evidence);
    workflows::collect(&ids, evidence);
    let locator = dispatcher_locator(&ids);
    let default = locator.and_then(|entries| default_dispatcher(&ids, entries));
    let separate_dispatchers: BTreeSet<_> = default
        .filter(|(_, record)| stock_dispatcher(record))
        .into_iter()
        .flat_map(|(default_id, _)| {
            ids.iter().filter_map(move |(&id, service)| match service {
                Service::Definition(record) if id != default_id && stock_dispatcher(record) => {
                    Some(id.to_owned())
                }
                _ => None,
            })
        })
        .collect();
    let mut selectors = BTreeMap::<_, String>::new();
    for (selector, reference) in locator.into_iter().flatten() {
        if !selector.is_empty()
            && let Some((id, _)) = reference_id(reference).and_then(|id| resolve(id, &ids))
            && separate_dispatchers.contains(id)
        {
            selectors
                .entry(id.to_owned())
                .and_modify(|current| {
                    if selector < current {
                        current.clone_from(selector);
                    }
                })
                .or_insert_with(|| selector.clone());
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
                                .map(|argument| {
                                    constructor_slot(argument, &ids, default.map(|(id, _)| id))
                                })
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
    (
        ConstructorWiring {
            bindings,
            default_dispatcher: default.map(|(id, _)| id.to_owned()),
            messenger_buses,
            separate_dispatchers,
        },
        selectors,
    )
}

pub(super) fn ordinary(record: &Value) -> bool {
    ordinary_with_calls(record, &[])
}

fn ordinary_with_calls(record: &Value, allowed: &[&str]) -> bool {
    ["synthetic", "abstract", "lazy"]
        .into_iter()
        .all(|flag| record.get(flag).and_then(Value::as_bool) == Some(false))
        && [
            "factory",
            "factory_service",
            "factory_class",
            "factory_method",
            "factory_function",
            "errors",
        ]
        .into_iter()
        .all(|field| record.get(field).is_none())
        && record.get("calls").is_none_or(|calls| {
            !allowed.is_empty()
                && calls.as_array().is_some_and(|calls| {
                    calls
                        .iter()
                        .all(|call| call.as_str().is_some_and(|name| allowed.contains(&name)))
                })
        })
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

pub(super) type Services<'a> = BTreeMap<&'a str, Service<'a>>;

const DISPATCHER: &str = r"Symfony\Component\EventDispatcher\EventDispatcher";

fn dispatcher_definition(record: &Value) -> bool {
    ordinary_with_calls(record, &["addListener"])
        && record.get("shared").and_then(Value::as_bool) == Some(true)
        && record.get("decoration_stack").is_none()
}

fn stock_dispatcher(record: &Value) -> bool {
    field(record, "class") == Some(DISPATCHER) && dispatcher_definition(record)
}

pub(super) fn reference_id(argument: &Value) -> Option<&str> {
    if field(argument, "type") != Some("service") || argument.as_object()?.len() != 2 {
        return None;
    }
    field(argument, "id")
}

pub(super) fn resolve<'a>(id: &str, ids: &Services<'a>) -> Option<(&'a str, &'a Value)> {
    let mut visited = BTreeSet::new();
    let mut entry = ids.get_key_value(id)?;
    loop {
        let (&terminal, service) = entry;
        if !visited.insert(terminal) {
            return None;
        }
        match service {
            Service::Alias(record) => entry = ids.get_key_value(field(record, "service")?)?,
            Service::Definition(record) => return Some((terminal, record)),
            Service::Opaque => return None,
        }
    }
}

fn constructor_slot(
    argument: &Value,
    ids: &Services<'_>,
    default: Option<&str>,
) -> ConstructorSlot {
    let kind = match argument {
        Value::String(value) if !ambiguous_string(value) => ScalarKind::String,
        Value::Number(value) if value.is_i64() => ScalarKind::Integer,
        Value::Number(value) if value.is_f64() => ScalarKind::Float,
        Value::Bool(_) => ScalarKind::Boolean,
        Value::Null => ScalarKind::Null,
        _ => {
            return constructor_target(argument, ids, default)
                .map_or(ConstructorSlot::Unknown, ConstructorSlot::Service);
        }
    };
    ConstructorSlot::Scalar(kind)
}

fn ambiguous_string(value: &str) -> bool {
    value
        .split_once("::")
        .is_some_and(|(class, case)| php_name(class) && php_identifier(case))
        || value.split("%env(").skip(1).any(|tail| tail.contains(")%"))
        || value
            .match_indices("env_")
            .any(|(index, marker)| internal_env_placeholder(&value[index + marker.len()..]))
}

fn internal_env_placeholder(tail: &str) -> bool {
    let Some((prefix, rest)) = tail.split_once('_') else {
        return false;
    };
    if prefix.len() != 16 || !prefix.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return false;
    }
    // The transformed environment name contains only word characters and can
    // contain underscores, so check each underscore as a possible separator.
    let name_and_hash = rest
        .as_bytes()
        .split(|byte| !(byte.is_ascii_alphanumeric() || *byte == b'_'))
        .next()
        .unwrap_or_default();
    name_and_hash.iter().enumerate().any(|(index, byte)| {
        *byte == b'_'
            && name_and_hash
                .get(index + 1..index + 33)
                .is_some_and(|hash| hash.iter().all(u8::is_ascii_hexdigit))
    })
}

fn constructor_target(
    argument: &Value,
    ids: &Services<'_>,
    default: Option<&str>,
) -> Option<ConstructorTarget> {
    let (id, record) = resolve(reference_id(argument)?, ids)?;
    let ordinary = ordinary(record);
    if !ordinary && !(stock_dispatcher(record) || default == Some(id)) {
        return None;
    }
    Some(ConstructorTarget {
        id: id.to_owned(),
        class: field(record, "class")
            .filter(|class| php_name(class))?
            .to_owned(),
        ordinary,
    })
}

pub(super) fn positional_argument(definition: &Value, slot: usize) -> Option<&Value> {
    definition.get("arguments")?.as_array()?.get(slot)
}

fn dispatcher_locator<'a>(ids: &Services<'a>) -> Option<&'a serde_json::Map<String, Value>> {
    let (_, loader) = resolve("console.command_loader", ids)?;
    let (_, command) = resolve("console.command.event_dispatcher_debug", ids)?;
    if field(loader, "class")
        != Some(r"Symfony\Component\Console\CommandLoader\ContainerCommandLoader")
        || !ordinary(loader)
        || positional_argument(loader, 1)?
            .get("debug:event-dispatcher")?
            .as_str()
            != Some("console.command.event_dispatcher_debug")
        || field(command, "class")
            != Some(r"Symfony\Bundle\FrameworkBundle\Command\EventDispatcherDebugCommand")
        || !ordinary_with_calls(command, &["setName", "setDescription"])
        || loader.get("decoration_stack").is_some()
        || command.get("decoration_stack").is_some()
    {
        return None;
    }
    let (_, locator) = resolve(reference_id(positional_argument(command, 0)?)?, ids)?;
    if field(locator, "class") != Some(r"Symfony\Component\DependencyInjection\ServiceLocator")
        || !ordinary(locator)
        || locator.get("decoration_stack").is_some()
    {
        return None;
    }
    positional_argument(locator, 0)?.as_object()
}

fn default_dispatcher<'a>(
    ids: &Services<'a>,
    entries: &serde_json::Map<String, Value>,
) -> Option<(&'a str, &'a Value)> {
    let (located, record) = resolve(reference_id(entries.get("event_dispatcher")?)?, ids)?;
    let (default, _) = resolve("event_dispatcher", ids)?;
    (default == located && dispatcher_definition(record)).then_some((default, record))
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
