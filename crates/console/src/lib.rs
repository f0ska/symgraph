mod messenger;
mod routes;
mod template_names;
mod templates;
mod wiring;
mod workflows;

use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
    io,
    os::unix::process::ExitStatusExt,
    path::Path,
    process::{Command, ExitStatus},
};

use serde_json::Value;
use symgraph_graph::{
    Coverage, Declaration, Details, Evidence, Gap, Identity, Kind, Locator, Occurrence, Producer,
    Relation, Resolution, SourceFailure, Target,
};

pub use routes::{LoadedRoutes, loaded_routes};
pub use templates::template_roots;

pub const ENVIRONMENT: &str = "dev";

const CONTAINER: Export = Export {
    command: "debug:container",
    producer: Producer::Container,
    options: &[],
    label: "debug:container",
};
const HIDDEN_CONTAINER: Export = Export {
    options: &["--show-hidden"],
    label: "debug:container --show-hidden",
    ..CONTAINER
};
const EVENTS: Export = Export {
    command: "debug:event-dispatcher",
    label: "debug:event-dispatcher",
    producer: Producer::EventDispatcher,
    options: &[],
};

#[derive(Clone, Copy)]
struct Export<'a> {
    command: &'static str,
    label: &'a str,
    producer: Producer,
    options: &'a [&'a str],
}

impl Export<'_> {
    fn read(self, root: &Path, command: &[String]) -> Result<Value, SourceFailure> {
        let (program, arguments) = command
            .split_first()
            .ok_or_else(|| self.failure("could not start Console"))?;
        let executable = if program.contains('/') {
            root.join(program)
        } else {
            program.into()
        };
        let environment = format!("--env={ENVIRONMENT}");
        let export = [self.command, &environment, "--format=json"]
            .into_iter()
            .chain(self.options.iter().copied())
            .chain(["--no-interaction", "--no-ansi"])
            .collect::<Vec<_>>();
        let captured = Command::new(executable)
            .current_dir(root)
            .args(arguments)
            .args(&export)
            .output()
            .map_err(|error| self.failure(start_failure(&error)))?;
        // The output can contain secrets, so a failure only tells how to see it.
        let unusable = |problem: &str| {
            self.failure(format!(
                "{problem}. To see its output, which can contain secrets, run your Console command with these arguments: {}",
                export.join(" ")
            ))
        };
        if !captured.status.success() {
            return Err(unusable(&exit_failure(captured.status)));
        }
        if captured.stdout.trim_ascii().is_empty() {
            return Err(unusable("Console command wrote nothing to stdout"));
        }
        serde_json::from_slice(&captured.stdout)
            .map_err(|_| unusable("Console command wrote invalid JSON to stdout"))
    }

    fn failure(self, reason: impl Into<Cow<'static, str>>) -> SourceFailure {
        SourceFailure {
            producer: self.producer,
            reason: reason.into(),
        }
    }

    fn locator(self, path: &str) -> Locator {
        Locator::Console {
            command: self.label.to_owned(),
            path: path.to_owned(),
        }
    }
}

fn start_failure(error: &io::Error) -> &'static str {
    match error.kind() {
        io::ErrorKind::NotFound => {
            "could not start Console: the program or its interpreter was not found"
        }
        io::ErrorKind::PermissionDenied => {
            "could not start Console: permission to run the program was denied"
        }
        _ => "could not start Console",
    }
}

fn exit_failure(status: ExitStatus) -> String {
    let Some(code) = status.code() else {
        return match status.signal() {
            Some(signal) => format!("Console command failed: signal {signal} stopped it"),
            None => "Console command failed".to_owned(),
        };
    };
    let meaning = match code {
        126 => ", which usually means that a program cannot be executed",
        127 => ", which usually means that a program was not found",
        255 => ", which usually means a PHP fatal error or a failed ssh connection",
        _ => "",
    };
    format!("Console command failed with exit status {code}{meaning}")
}

/// Extracts the evidence of [`extract_with_wiring`] and adds the names of Twig templates in the
/// container.
pub fn extract_for_analysis(root: &Path, command: &[String]) -> Result<Evidence, SourceFailure> {
    let (mut evidence, _, [ordinary, hidden]) = read_exports(root, command)?;
    template_names::read_container(&ordinary, CONTAINER, &mut evidence);
    template_names::read_container(&hidden, HIDDEN_CONTAINER, &mut evidence);
    Ok(evidence)
}

pub fn extract_with_wiring(
    root: &Path,
    command: &[String],
) -> Result<(Evidence, symgraph_graph::ConstructorWiring), SourceFailure> {
    read_exports(root, command).map(|(evidence, wiring, _)| (evidence, wiring))
}

/// Returns the evidence with the ordinary and the hidden container export.
fn read_exports(
    root: &Path,
    command: &[String],
) -> Result<(Evidence, symgraph_graph::ConstructorWiring, [Value; 2]), SourceFailure> {
    let mut evidence = Evidence::default();
    let ordinary = CONTAINER.read(root, command)?;
    let hidden = HIDDEN_CONTAINER.read(root, command)?;
    let (wiring, selectors) = read_containers(&ordinary, &hidden, &mut evidence)?;
    let events = if wiring.default_dispatcher.is_some() {
        Export {
            options: &["--dispatcher=event_dispatcher"],
            ..EVENTS
        }
    } else {
        EVENTS
    };
    read_events(&events.read(root, command)?, &mut evidence, events, None)?;
    for (dispatcher, selector) in selectors {
        let option = format!("--dispatcher={selector}");
        let label = format!("{} {option}", EVENTS.label);
        let export = Export {
            label: &label,
            options: &[&option],
            ..EVENTS
        };
        read_events(
            &export.read(root, command)?,
            &mut evidence,
            export,
            Some(&dispatcher),
        )?;
    }
    Ok((evidence, wiring, [ordinary, hidden]))
}

struct Collector<'a> {
    export: Export<'a>,
    evidence: &'a mut Evidence,
    coverage: Coverage,
}

impl<'a> Collector<'a> {
    fn new(export: Export<'a>, scope: &str, evidence: &'a mut Evidence) -> Self {
        Self {
            export,
            evidence,
            coverage: Coverage {
                producer: export.producer,
                roots: vec![scope.to_owned()],
                counts: Default::default(),
                gaps: Vec::new(),
            },
        }
    }

    fn count(&mut self, name: &str) {
        *self.coverage.counts.entry(name.to_owned()).or_default() += 1;
    }

    fn node(&mut self, kind: Kind, name: &str) -> Identity {
        let identity = Identity::new(kind, name);
        self.declare(&identity);
        identity
    }

    fn declare(&mut self, identity: &Identity) {
        self.evidence.declarations.push(Declaration {
            identity: identity.clone(),
            locator: None,
        });
    }

    fn gap(
        &mut self,
        owner: Option<&Identity>,
        relation: Relation,
        path: &str,
        reason: &'static str,
    ) {
        self.gap_with_targets(owner, relation, path, reason, None);
    }

    fn gap_with_targets(
        &mut self,
        owner: Option<&Identity>,
        relation: Relation,
        path: &str,
        reason: &'static str,
        possible_targets: Option<Vec<Identity>>,
    ) {
        self.coverage.gaps.push(Gap {
            bus: None,
            reason,
            locator: Some(self.export.locator(path)),
            owner: owner.cloned(),
            relation: Some(relation),
            target_kind: None,
            possible_targets,
        });
    }

    fn configured_callable(
        &mut self,
        source: &Identity,
        relation: Relation,
        path: &str,
        target_kind: Kind,
        target: Option<Identity>,
        details: Details,
    ) {
        if target.is_none() {
            self.coverage.gaps.push(Gap {
                reason: "configuration has no identifiable PHP callable",
                locator: Some(self.export.locator(path)),
                owner: Some(source.clone()),
                relation: Some(relation),
                target_kind: Some(target_kind),
                possible_targets: None,
                bus: None,
            });
        }
        self.occurrence(source, relation, path, target, details);
    }

    fn occurrence(
        &mut self,
        source: &Identity,
        relation: Relation,
        path: &str,
        target: Option<Identity>,
        details: Details,
    ) {
        let targets = target
            .into_iter()
            .map(|identity| Target {
                identity,
                resolution: Resolution::Resolved,
                role: None,
                di_supported: false,
            })
            .collect();
        self.evidence.occurrences.push(Occurrence {
            relation,
            source: source.clone(),
            locator: self.export.locator(path),
            producer: self.export.producer,
            targets,
            details,
            call_arguments: Vec::new(),
        });
    }

    fn finish(self) {
        self.evidence.coverage.push(self.coverage);
    }
}

fn pointer(parent: &str, key: &str) -> String {
    format!("{parent}/{}", key.replace('~', "~0").replace('/', "~1"))
}

fn entries(value: &Value) -> Option<Vec<(String, &Value)>> {
    match value {
        Value::Object(entries) => Some(
            entries
                .iter()
                .map(|(key, record)| (key.clone(), record))
                .collect(),
        ),
        // Symfony serializes PHP arrays with sequential integer keys as JSON arrays.
        Value::Array(entries) => Some(
            entries
                .iter()
                .enumerate()
                .map(|(key, record)| (key.to_string(), record))
                .collect(),
        ),
        _ => None,
    }
}

fn field<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key)?.as_str().filter(|text| !text.is_empty())
}

/// PHP turns a decimal array key into an integer, and the export keeps that type.
/// Integer-backed enum values are integers too.
fn exported_name(value: &Value) -> Option<String> {
    value
        .as_str()
        .map(str::to_owned)
        .or_else(|| value.as_i64().map(|number| number.to_string()))
}

fn php_identifier(value: &str) -> bool {
    let first = |c: char| c == '_' || c.is_ascii_alphabetic() || !c.is_ascii();
    let mut chars = value.chars();
    chars.next().is_some_and(first) && chars.all(|c| first(c) || c.is_ascii_digit())
}

fn php_name(value: &str) -> bool {
    value
        .strip_prefix('\\')
        .unwrap_or(value)
        .split('\\')
        .all(php_identifier)
}

struct ContainerRecords<'a> {
    definitions: Vec<(String, &'a Value)>,
    aliases: Vec<(String, &'a Value)>,
    services: Vec<(String, &'a Value)>,
}

impl<'a> ContainerRecords<'a> {
    fn parse(value: &'a Value, export: Export) -> Result<Self, SourceFailure> {
        let section = |name| {
            value
                .get(name)
                .and_then(entries)
                .ok_or_else(|| export.failure("unsupported container JSON schema"))
        };
        Ok(Self {
            definitions: section("definitions")?,
            aliases: section("aliases")?,
            services: section("services")?,
        })
    }

    fn ids(&self) -> BTreeSet<&str> {
        self.definitions
            .iter()
            .chain(&self.aliases)
            .chain(&self.services)
            .map(|(id, _)| id.as_str())
            .collect()
    }

    fn exclude_duplicates(&mut self, other_ids: &BTreeSet<&str>, hidden: bool) {
        // Prefer the export for this ID's visibility when both views contain it.
        let keep = |(id, _): &(String, &Value)| {
            id.starts_with('.') == hidden || !other_ids.contains(id.as_str())
        };
        self.definitions.retain(keep);
        self.aliases.retain(keep);
        self.services.retain(keep);
    }
}

fn read_containers(
    ordinary: &Value,
    hidden: &Value,
    evidence: &mut Evidence,
) -> Result<(symgraph_graph::ConstructorWiring, BTreeMap<String, String>), SourceFailure> {
    let mut ordinary = ContainerRecords::parse(ordinary, CONTAINER)?;
    let mut hidden = ContainerRecords::parse(hidden, HIDDEN_CONTAINER)?;
    ordinary.exclude_duplicates(&hidden.ids(), false);
    hidden.exclude_duplicates(&ordinary.ids(), true);
    let wiring = wiring::collect([&ordinary, &hidden], evidence);
    read_container(
        ordinary,
        CONTAINER,
        "ordinary dev container services",
        evidence,
    );
    read_container(
        hidden,
        HIDDEN_CONTAINER,
        "hidden dev container services",
        evidence,
    );
    Ok(wiring)
}

fn read_container(
    records: ContainerRecords<'_>,
    export: Export,
    scope: &str,
    evidence: &mut Evidence,
) {
    let mut facts = Collector::new(export, scope, evidence);

    // The descriptor can unwrap DI argument wrappers into ordinary nested arrays or references.
    facts.gap(
        None,
        Relation::Injects,
        "",
        "Console can omit argument wrapper detail for closures and service locators",
    );

    for (id, record) in records.definitions {
        facts.count("definitions");
        let path = pointer("/definitions", &id);
        let source = facts.node(Kind::Service, &id);
        binding(
            &mut facts,
            &source,
            &pointer(&path, "class"),
            field(record, "class"),
        );
        if let Some(arguments) = record
            .get("arguments")
            .filter(|value| value.is_array() || value.is_object())
        {
            let path = pointer(&path, "arguments");
            for (key, argument) in entries(arguments).into_iter().flatten() {
                if key == "0" && messenger::is_receiver_locator(&id, record) {
                    continue;
                }
                visit_argument(&mut facts, &source, &pointer(&path, &key), argument, true);
            }
        } else if !messenger::is_receiver_locator(&id, record) {
            facts.gap(
                Some(&source),
                Relation::Injects,
                &pointer(&path, "arguments"),
                "definition has no usable argument collection",
            );
        }
        factory(&mut facts, &source, &path, record);
        if let Some(calls) = record.get("calls").and_then(Value::as_array) {
            configured_calls(&mut facts, &source, &pointer(&path, "calls"), record, calls);
        }
        if record.get("calls").is_some() {
            facts.gap(
                Some(&source),
                Relation::Injects,
                &pointer(&path, "calls"),
                "method call argument detail is opaque",
            );
        }
    }

    for (id, record) in records.aliases {
        facts.count("aliases");
        let path = pointer("/aliases", &id);
        let source = facts.node(Kind::Service, &id);
        let target = field(record, "service").map(|name| Identity::new(Kind::Service, name));
        if target.is_none() {
            facts.gap(
                Some(&source),
                Relation::Aliases,
                &path,
                "alias has no usable target",
            );
        }
        facts.occurrence(
            &source,
            Relation::Aliases,
            &path,
            target,
            Details::default(),
        );
    }

    for (id, record) in records.services {
        facts.count("services");
        let path = pointer("/services", &id);
        let source = facts.node(Kind::Service, &id);
        binding(&mut facts, &source, &path, record.as_str());
    }
    facts.finish();
}

fn factory(facts: &mut Collector<'_>, source: &Identity, path: &str, record: &Value) {
    let forms = [
        "factory",
        "factory_service",
        "factory_class",
        "factory_function",
    ];
    let mut present = forms.into_iter().filter(|key| record.get(key).is_some());
    match (present.next(), present.next()) {
        (Some("factory_class"), None) => {
            let path = pointer(path, "factory_class");
            let class = field(record, "factory_class").filter(|name| php_name(name));
            let method = field(record, "factory_method").filter(|name| php_identifier(name));
            let target = configured_method(class, method);
            facts.configured_callable(
                source,
                Relation::CreatedBy,
                &path,
                Kind::Method,
                target,
                Details {
                    factory_class: class.map(str::to_owned),
                    factory_method: method.map(str::to_owned),
                    ..Details::default()
                },
            );
            return;
        }
        (Some("factory_function"), None) if record.get("factory_method").is_none() => {
            let name = field(record, "factory_function");
            if !name.is_some_and(|name| name.starts_with("@=")) {
                let name = name.filter(|name| php_name(name));
                facts.configured_callable(
                    source,
                    Relation::CreatedBy,
                    &pointer(path, "factory_function"),
                    Kind::Function,
                    name.map(|name| Identity::new(Kind::Function, name)),
                    Details {
                        factory_function: name.map(str::to_owned),
                        ..Details::default()
                    },
                );
                return;
            }
        }
        _ => {}
    }

    let competing = ["factory", "factory_class", "factory_function"];
    if record.get("factory_service").is_none()
        || competing.iter().any(|key| record.get(key).is_some())
    {
        for key in competing
            .into_iter()
            .chain(["factory_service", "factory_method"])
        {
            if record.get(key).is_some() {
                facts.gap(
                    Some(source),
                    Relation::Injects,
                    &pointer(path, key),
                    "factory dependency detail is opaque",
                );
            }
        }
        return;
    }

    let service_path = pointer(path, "factory_service");
    let target = field(record, "factory_service")
        .filter(|name| !(name.starts_with("inline factory service (") && name.ends_with(')')))
        .map(|name| Identity::new(Kind::Service, name));
    if target.is_none() {
        facts.gap_with_targets(
            Some(source),
            Relation::CreatedBy,
            &service_path,
            "factory has no usable service ID",
            Some(Vec::new()),
        );
    }

    let method = field(record, "factory_method").filter(|name| php_identifier(name));
    if method.is_none() {
        facts.gap_with_targets(
            Some(source),
            Relation::CreatedBy,
            &pointer(path, "factory_method"),
            "factory has no usable method",
            Some(target.iter().cloned().collect()),
        );
    }
    facts.occurrence(
        source,
        Relation::CreatedBy,
        &service_path,
        target,
        Details {
            factory_method: method.map(str::to_owned),
            ..Details::default()
        },
    );
}

fn configured_method(class: Option<&str>, method: Option<&str>) -> Option<Identity> {
    Some(Identity::new(
        Kind::Method,
        format!("{}::{}", class?, method?),
    ))
}

fn configured_calls(
    facts: &mut Collector<'_>,
    source: &Identity,
    path: &str,
    record: &Value,
    calls: &[Value],
) {
    let class = field(record, "class").filter(|name| php_name(name));
    for (position, call) in calls.iter().enumerate() {
        let method = call.as_str().filter(|name| php_identifier(name));
        facts.configured_callable(
            source,
            Relation::ConfiguredCall,
            &pointer(path, &position.to_string()),
            Kind::Method,
            configured_method(class, method),
            Details {
                position: Some(position),
                method: method.map(str::to_owned),
                configured_class: class.map(str::to_owned),
                ..Details::default()
            },
        );
    }
}

fn binding(facts: &mut Collector<'_>, source: &Identity, path: &str, class: Option<&str>) {
    let target = class
        .filter(|name| php_name(name))
        .map(|name| Identity::new(Kind::Class, name));
    if target.is_none() {
        facts.gap(
            Some(source),
            Relation::InstanceOf,
            path,
            "service has no usable class binding",
        );
    }
    facts.occurrence(
        source,
        Relation::InstanceOf,
        path,
        target,
        Details::default(),
    );
}

fn visit_argument(
    facts: &mut Collector<'_>,
    source: &Identity,
    path: &str,
    value: &Value,
    argument: bool,
) {
    let kind = field(value, "type");
    if argument && matches!(kind, Some("service" | "lazy_proxy")) {
        let target = value
            .as_object()
            .filter(|record| {
                record.len() == 2
                    || (kind == Some("lazy_proxy")
                        && record.len() == 3
                        && record.get("interfaces").is_some_and(Value::is_array))
            })
            .and_then(|_| field(value, "id"))
            .map(|id| Identity::new(Kind::Service, id));
        if target.is_none() {
            facts.gap(
                Some(source),
                Relation::Injects,
                path,
                "service reference has no usable typed target",
            );
        }
        facts.count("service_references");
        facts.occurrence(source, Relation::Injects, path, target, Details::default());
    } else if argument
        && (matches!(kind, Some("abstract" | "env_closure" | "tagged_class_map"))
            || (value.get("class").is_some()
                && value.get("arguments").is_some()
                && value.get("public").is_some()))
    {
        facts.gap(
            Some(source),
            Relation::Injects,
            path,
            "argument dependency detail is opaque",
        );
    } else if let Some(children) = entries(value) {
        for (key, item) in children {
            visit_argument(facts, source, &pointer(path, &key), item, true);
        }
    }
}

fn read_events(
    value: &Value,
    evidence: &mut Evidence,
    export: Export<'_>,
    dispatcher: Option<&str>,
) -> Result<(), SourceFailure> {
    let events =
        entries(value).ok_or_else(|| export.failure("unsupported event dispatcher JSON schema"))?;
    // A non-empty JSON array is valid only for Symfony's sequential integer event names.
    if !events.is_empty() && events.iter().all(|(_, value)| !value.is_array()) {
        return Err(export.failure("unsupported event dispatcher JSON schema"));
    }
    if value.is_array() && events.iter().any(|(_, value)| !value.is_array()) {
        return Err(export.failure("unsupported event dispatcher JSON schema"));
    }
    let mut facts = Collector::new(
        export,
        dispatcher.unwrap_or("default dev dispatcher"),
        evidence,
    );
    for (key, registrations) in events {
        facts.count("events");
        let source = Identity::event(key.clone(), dispatcher);
        facts.declare(&source);
        let path = pointer("", &key);
        let Some(registrations) = registrations.as_array() else {
            facts.gap(
                Some(&source),
                Relation::ListenedBy,
                &path,
                "event has no usable listener list",
            );
            continue;
        };
        for (position, registration) in registrations.iter().enumerate() {
            facts.count("listeners");
            let path = pointer(&path, &position.to_string());
            let target = listener_target(registration);
            let closure = field(registration, "type") == Some("closure");
            let anonymous = closure
                && registration.get("name").is_none()
                && registration.get("class").is_none();
            let possible_targets = if anonymous {
                Some(Vec::new())
            } else {
                target.clone().map(|identity| vec![identity])
            };
            if target.is_none() {
                facts.gap_with_targets(
                    Some(&source),
                    Relation::ListenedBy,
                    &path,
                    "listener has no identifiable PHP callable",
                    possible_targets.clone(),
                );
            }
            let priority = registration.get("priority").and_then(Value::as_i64);
            if priority.is_none() {
                facts.gap_with_targets(
                    Some(&source),
                    Relation::ListenedBy,
                    &pointer(&path, "priority"),
                    "listener has no usable priority",
                    possible_targets,
                );
            }
            facts.occurrence(
                &source,
                Relation::ListenedBy,
                &path,
                target,
                Details {
                    priority,
                    position: Some(position),
                    callable_type: closure.then(|| "closure".to_owned()),
                    ..Details::default()
                },
            );
        }
    }
    facts.finish();
    Ok(())
}

fn listener_target(record: &Value) -> Option<Identity> {
    let name = field(record, "name")?;
    match field(record, "type")? {
        "function" | "closure" => match record.get("class") {
            None if php_name(name) => Some(Identity::new(Kind::Function, name)),
            Some(class)
                if php_identifier(name)
                    && record.get("parent").and_then(Value::as_bool) != Some(true) =>
            {
                let class = class.as_str().filter(|class| php_name(class))?;
                Some(Identity::new(Kind::Method, format!("{class}::{name}")))
            }
            _ => None,
        },
        "object" if php_name(name) => {
            Some(Identity::new(Kind::Method, format!("{name}::__invoke")))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests;
