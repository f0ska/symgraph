use std::collections::BTreeSet;

use serde_json::Value;

use super::{
    CONTAINER, Collector, ContainerRecords, Details, Evidence, Gap, HIDDEN_CONTAINER, Identity,
    Kind, Relation, entries, field, php_identifier, php_name, pointer,
    wiring::{Service, Services, ordinary, reference_id, resolve},
};

const DEBUG: &str = "console.command.messenger_debug";
const DEBUG_CLASS: &str = r"Symfony\Component\Messenger\Command\DebugCommand";
const SENDERS: &str = "messenger.senders_locator";
const SENDERS_CLASS: &str = r"Symfony\Component\Messenger\Transport\Sender\SendersLocator";
const RECEIVERS: &str = "messenger.receiver_locator";
const LOCATOR_CLASS: &str = r"Symfony\Component\DependencyInjection\ServiceLocator";

pub(super) fn is_receiver_locator(id: &str, record: &Value) -> bool {
    id == RECEIVERS && field(record, "class") == Some(LOCATOR_CLASS)
}

pub(super) fn collect(
    containers: [&ContainerRecords<'_>; 2],
    ids: &Services<'_>,
    evidence: &mut Evidence,
) -> BTreeSet<String> {
    let buses = containers[0]
        .definitions
        .iter()
        .filter(|(id, record)| {
            matches!(ids.get(id.as_str()), Some(Service::Definition(_)))
                && field(record, "class") == Some(r"Symfony\Component\Messenger\MessageBus")
                && ordinary(record)
                && record.get("shared").and_then(Value::as_bool) == Some(true)
                && record.get("decoration_stack").is_none()
                && record["tags"].as_array().is_some_and(|tags| {
                    tags.iter()
                        .any(|tag| field(tag, "name") == Some("messenger.bus"))
                })
        })
        .map(|(id, _)| id.clone())
        .collect();

    let senders = ids.get(SENDERS).and_then(|service| match service {
        Service::Definition(record) if field(record, "class") == Some(SENDERS_CLASS) => {
            let (_, locator) = resolve(reference_id(argument(record, 1)?)?, ids)?;
            (field(locator, "class") == Some(LOCATOR_CLASS)).then_some(argument(locator, 0)?)
        }
        _ => None,
    });

    evidence.messenger_senders = senders.and_then(entries).map(|aliases| {
        aliases
            .into_iter()
            .map(|(alias, reference)| (alias, sender_service(reference, ids).map(str::to_owned)))
            .collect()
    });

    for (records, export) in containers.into_iter().zip([CONTAINER, HIDDEN_CONTAINER]) {
        let mut facts = Collector::new(export, "compiled Messenger configuration", evidence);
        let mut recognized = false;
        for (id, record) in &records.definitions {
            let path = pointer(&pointer("/definitions", id), "arguments");
            match (id.as_str(), field(record, "class")) {
                (DEBUG, Some(DEBUG_CLASS)) => {
                    recognized = true;
                    handlers(&mut facts, ids, argument(record, 0), &pointer(&path, "0"));
                    if let Some(table) = argument(record, 3) {
                        routes(
                            &mut facts,
                            ids,
                            senders,
                            Some(table),
                            &pointer(&path, "3"),
                            true,
                        );
                    }
                }
                (SENDERS, Some(SENDERS_CLASS)) => {
                    recognized = true;
                    routes(
                        &mut facts,
                        ids,
                        senders,
                        argument(record, 0),
                        &pointer(&path, "0"),
                        false,
                    );
                }
                (RECEIVERS, Some(LOCATOR_CLASS)) => {
                    recognized = true;
                    receivers(&mut facts, argument(record, 0), &pointer(&path, "0"));
                }
                _ => (),
            }
        }
        if recognized {
            facts.finish();
        }
    }
    buses
}

fn argument(record: &Value, position: usize) -> Option<&Value> {
    let arguments = record.get("arguments")?;
    match arguments {
        Value::Array(values) => values.get(position),
        Value::Object(values) => values.get(&position.to_string()),
        _ => None,
    }
}

fn mapping(value: &Value) -> Option<Vec<(String, &Value)>> {
    (value.is_object() || value.as_array().is_some_and(Vec::is_empty))
        .then(|| entries(value))
        .flatten()
}

fn identifier(value: &str) -> bool {
    !value.is_empty() && !value.chars().any(char::is_control)
}

fn message_key(key: &str) -> bool {
    key == "*" || php_name(key) || key.strip_suffix(r"\*").is_some_and(php_name)
}

fn gap(
    facts: &mut Collector<'_>,
    owner: Option<&Identity>,
    relation: Relation,
    path: &str,
    reason: &'static str,
    bus: Option<&str>,
    target: Option<&Identity>,
) {
    facts.coverage.gaps.push(Gap {
        bus: bus.map(str::to_owned),
        reason,
        locator: Some(facts.export.locator(path)),
        owner: owner.cloned(),
        relation: Some(relation),
        target_kind: Some(if relation == Relation::HandledBy {
            Kind::Method
        } else {
            Kind::Service
        }),
        possible_targets: target.map(|target| vec![target.clone()]),
    });
}

fn handlers(facts: &mut Collector<'_>, ids: &Services<'_>, table: Option<&Value>, path: &str) {
    let relation = Relation::HandledBy;
    let Some(bus_tables) = table.and_then(entries) else {
        gap(
            facts,
            None,
            relation,
            path,
            "Messenger handler table is unavailable",
            None,
            None,
        );
        return;
    };
    for (bus_key, messages) in bus_tables {
        if !identifier(&bus_key) {
            gap(
                facts,
                None,
                relation,
                path,
                "Messenger handler bus ID is invalid",
                None,
                None,
            );
            continue;
        }
        let path = pointer(path, &bus_key);
        let bus = resolve(&bus_key, ids).map_or(bus_key.as_str(), |(id, _)| id);
        let Some(messages) = mapping(messages) else {
            gap(
                facts,
                None,
                relation,
                &path,
                "Messenger bus handler table is unavailable",
                Some(bus),
                None,
            );
            continue;
        };
        for (key, rows) in messages {
            if !message_key(&key) {
                gap(
                    facts,
                    None,
                    relation,
                    &path,
                    "Messenger handler message key is invalid",
                    Some(bus),
                    None,
                );
                continue;
            }
            let path = pointer(&path, &key);
            let message = facts.node(Kind::Message, &key);
            let Some(rows) = rows.as_array() else {
                gap(
                    facts,
                    Some(&message),
                    relation,
                    &path,
                    "Messenger handler list is unavailable",
                    Some(bus),
                    None,
                );
                continue;
            };
            for (position, row) in rows.iter().enumerate() {
                registration(
                    facts,
                    ids,
                    &message,
                    bus,
                    position,
                    row,
                    &pointer(&path, &position.to_string()),
                );
            }
        }
    }
}

fn registration(
    facts: &mut Collector<'_>,
    ids: &Services<'_>,
    message: &Identity,
    bus: &str,
    position: usize,
    row: &Value,
    path: &str,
) {
    facts.count("messenger_registrations");
    let service = row
        .get(0)
        .and_then(Value::as_str)
        .filter(|id| identifier(id));
    let options = row
        .get(1)
        .filter(|value| value.is_object() || value.as_array().is_some_and(Vec::is_empty));
    let method = options.and_then(|options| match options.get("method") {
        None => Some("__invoke"),
        Some(method) => method.as_str().filter(|method| php_identifier(method)),
    });
    let priority = options.and_then(|options| match options.get("priority") {
        None => Some(0),
        Some(priority) => priority.as_i64(),
    });
    let from_transport = options
        .and_then(|options| field(options, "from_transport").filter(|name| identifier(name)));
    let target = service
        .and_then(|id| resolve(id, ids))
        .and_then(|(_, record)| field(record, "class"))
        .filter(|class| php_name(class))
        .zip(method)
        .map(|(class, method)| Identity::new(Kind::Method, format!("{class}::{method}")));

    if target.is_none()
        || priority.is_none()
        || options.is_some_and(|options| {
            options.get("from_transport").is_some() && from_transport.is_none()
        })
    {
        gap(
            facts,
            Some(message),
            Relation::HandledBy,
            path,
            "Messenger handler registration is incomplete",
            Some(bus),
            target.as_ref(),
        );
    }
    facts.occurrence(
        message,
        Relation::HandledBy,
        path,
        target,
        Details {
            bus: Some(bus.to_owned()),
            handler_service: service.map(str::to_owned),
            from_transport: from_transport.map(str::to_owned),
            priority,
            position: Some(position),
            ..Details::default()
        },
    );
}

fn routes(
    facts: &mut Collector<'_>,
    ids: &Services<'_>,
    senders: Option<&Value>,
    table: Option<&Value>,
    path: &str,
    attribute_fallback: bool,
) {
    let relation = Relation::RoutedTo;
    let Some(messages) = table.and_then(mapping) else {
        gap(
            facts,
            None,
            relation,
            path,
            "Messenger route table is unavailable",
            None,
            None,
        );
        return;
    };
    for (key, names) in messages {
        if !(if attribute_fallback {
            php_name(&key)
        } else {
            message_key(&key)
        }) {
            gap(
                facts,
                None,
                relation,
                path,
                "Messenger route message key is invalid",
                None,
                None,
            );
            continue;
        }
        let path = pointer(path, &key);
        let message = facts.node(Kind::Message, &key);
        let Some(names) = names.as_array() else {
            gap(
                facts,
                Some(&message),
                relation,
                &path,
                "Messenger sender list is unavailable",
                None,
                None,
            );
            continue;
        };
        for (position, name) in names.iter().enumerate() {
            facts.count("messenger_routes");
            let path = pointer(&path, &position.to_string());
            let name = name.as_str().filter(|name| identifier(name));
            let target = name
                .and_then(|name| sender_reference(senders?, name))
                .and_then(|reference| sender_service(reference, ids))
                .map(|id| Identity::new(Kind::Service, id));
            if target.is_none() {
                gap(
                    facts,
                    Some(&message),
                    relation,
                    &path,
                    "Messenger sender target is unavailable",
                    None,
                    None,
                );
            }
            facts.occurrence(
                &message,
                relation,
                &path,
                target,
                Details {
                    transport: name.map(str::to_owned),
                    attribute_fallback,
                    ..Details::default()
                },
            );
        }
    }
}

fn sender_service<'a>(reference: &Value, ids: &Services<'a>) -> Option<&'a str> {
    resolve(reference_id(reference)?, ids).map(|(id, _)| id)
}

fn sender_reference<'a>(table: &'a Value, name: &str) -> Option<&'a Value> {
    if let Some(values) = table.as_array() {
        let index = name.parse::<usize>().ok()?;
        return (index.to_string() == name)
            .then(|| values.get(index))
            .flatten();
    }
    table.get(name)
}

fn receivers(facts: &mut Collector<'_>, table: Option<&Value>, path: &str) {
    let source = Identity::new(Kind::Service, RECEIVERS);
    let Some(receivers) = table.and_then(entries) else {
        gap(
            facts,
            Some(&source),
            Relation::Injects,
            path,
            "Messenger receiver table is unavailable",
            None,
            None,
        );
        return;
    };
    for (key, reference) in receivers {
        facts.count("messenger_receivers");
        if !identifier(&key) {
            gap(
                facts,
                Some(&source),
                Relation::Injects,
                path,
                "Messenger receiver key is invalid",
                None,
                None,
            );
            continue;
        }
        let path = pointer(path, &key);
        let target = reference_id(reference)
            .filter(|id| identifier(id))
            .map(|id| Identity::new(Kind::Service, id));
        if target.is_none() {
            gap(
                facts,
                Some(&source),
                Relation::Injects,
                &path,
                "Messenger receiver target is unavailable",
                None,
                None,
            );
        }
        facts.count("service_references");
        facts.occurrence(
            &source,
            Relation::Injects,
            &path,
            target,
            Details {
                transport: Some(key),
                ..Details::default()
            },
        );
    }
}
