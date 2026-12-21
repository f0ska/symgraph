use serde_json::json;

use super::*;

#[test]
fn container_keeps_nested_references_and_records_opaque_arguments() {
    let value = json!({
        "definitions": {
            ".worker": {
                "class": "Example\\Worker",
                "arguments": [{
                    "key/~": {"type": "service", "id": "external"},
                    "scalar": "external",
                    "broken": {"type": "service", "id": false},
                    "env": {"type": "env_closure", "value": {"type": "service", "id": "private"}},
                }],
                "calls": ["setHandler"]
            },
            ".other": {"class": "Example\\Worker", "arguments": []}
        },
        "aliases": {".alias": {"service": ".worker"}},
        "services": []
    });

    let mut evidence = Evidence::default();
    read_containers(&empty_container(), &value, &mut evidence).unwrap();
    let injections: Vec<_> = evidence
        .occurrences
        .iter()
        .filter(|edge| edge.relation == Relation::Injects)
        .collect();
    assert_eq!(injections.len(), 2);
    let reference = injections
        .iter()
        .find(|edge| !edge.targets.is_empty())
        .unwrap();
    assert_eq!(
        reference.targets[0].identity,
        Identity::new(Kind::Service, "external")
    );
    assert_eq!(
        reference.locator,
        HIDDEN_CONTAINER.locator("/definitions/.worker/arguments/0/key~1~0")
    );
    assert!(injections.iter().any(|edge| edge.targets.is_empty()));
    let alias = evidence
        .occurrences
        .iter()
        .find(|edge| edge.relation == Relation::Aliases)
        .unwrap();
    assert_eq!(alias.source.name, ".alias");
    assert_eq!(alias.targets[0].identity.name, ".worker");
    assert_eq!(
        evidence
            .occurrences
            .iter()
            .filter(|edge| edge.relation == Relation::InstanceOf)
            .count(),
        2
    );
    for path in [
        "/definitions/.worker/arguments/0/env",
        "/definitions/.worker/calls",
    ] {
        assert!(
            evidence.coverage[1]
                .gaps
                .iter()
                .any(|gap| gap.locator == Some(HIDDEN_CONTAINER.locator(path)))
        );
    }
}

#[test]
fn events_keep_callable_kinds_and_unresolved_registrations_in_order() {
    let value = json!({
        "event/~": [
            {"type": "function", "name": "handle", "class": "Example\\Handler", "priority": 10},
            {"type": "object", "name": "Example\\Invokable", "priority": -5},
            {"type": "function", "name": "Example\\handle", "priority": 0},
            {"type": "closure", "priority": 3},
            {"type": "function", "name": "broken", "class": false}
        ]
    });
    let mut evidence = Evidence::default();
    read_events(&value, &mut evidence).unwrap();
    let expected = [
        Some((Kind::Method, "Example\\Handler::handle", 10)),
        Some((Kind::Method, "Example\\Invokable::__invoke", -5)),
        Some((Kind::Function, "Example\\handle", 0)),
        None,
        None,
    ];
    assert_eq!(evidence.occurrences.len(), expected.len());
    for (position, (registration, expected)) in
        evidence.occurrences.iter().zip(expected).enumerate()
    {
        assert_eq!(registration.source.name, "event/~");
        assert_eq!(
            registration.locator,
            EVENTS.locator(&format!("/event~1~0/{position}"))
        );
        assert_eq!(registration.details.position, Some(position));
        match expected {
            Some((kind, name, priority)) => {
                assert_eq!(registration.targets[0].identity, Identity::new(kind, name));
                assert_eq!(registration.details.priority, Some(priority));
            }
            None => assert!(registration.targets.is_empty()),
        }
    }
    assert_eq!(evidence.occurrences[3].details.priority, Some(3));
    assert_eq!(evidence.coverage[0].gaps.len(), 3);
}

#[test]
fn unsupported_exports_fail_with_their_source() {
    let mut evidence = Evidence::default();
    let failure = read_containers(
        &empty_container(),
        &json!({"definitions": [], "aliases": []}),
        &mut evidence,
    )
    .unwrap_err();
    assert_eq!(failure.producer, Producer::Container);
    let failure = read_events(&json!({"error": "private marker"}), &mut evidence).unwrap_err();
    assert_eq!(failure.producer, Producer::EventDispatcher);
    assert!(!failure.reason.contains("private marker"));
}

fn empty_container() -> Value {
    json!({"definitions": [], "aliases": [], "services": []})
}

#[test]
fn overlapping_container_views_keep_one_preferred_record_per_service() {
    let ordinary = json!({
        "definitions": {
            ".shared": {"class": "Example", "arguments": [], "factory_service": "discarded"},
            "visible/~": {"factory_service": "visible", "factory_method": "Create"},
            "missing-method": {"factory_service": "external"},
            "competing": {"factory_service": "external", "factory_class": null},
            "legacy": {"factory": ["Example", "create"]},
            "function": {"factory_function": "create"},
            "method-only": {"factory_method": "create"}
        },
        "aliases": {"visible": {"service": ".shared"}},
        "services": []
    });
    let hidden = json!({
        "definitions": {
            "visible/~": {"factory_service": "discarded"},
            ".shared": {"class": "Example", "arguments": [], "factory_service": "external", "factory_method": "::create"},
            ".inline": {"factory_service": "inline factory service (Example)", "factory_method": "create"},
            ".malformed": {"factory_service": false, "factory_method": 7},
            ".empty": {"factory_service": ""}
        },
        "aliases": {"visible": {"service": ".shared"}, ".unique": {"service": ".shared"}},
        "services": []
    });
    let mut evidence = Evidence::default();
    read_containers(&ordinary, &hidden, &mut evidence).unwrap();

    let aliases = evidence
        .occurrences
        .iter()
        .filter(|edge| edge.relation == Relation::Aliases)
        .map(|edge| (edge.source.name.as_str(), edge.locator.clone()))
        .collect::<Vec<_>>();
    assert_eq!(
        aliases,
        [
            ("visible", CONTAINER.locator("/aliases/visible")),
            (".unique", HIDDEN_CONTAINER.locator("/aliases/.unique")),
        ]
    );
    let [binding] = evidence
        .occurrences
        .iter()
        .filter(|edge| edge.relation == Relation::InstanceOf && edge.source.name == ".shared")
        .collect::<Vec<_>>()
        .try_into()
        .unwrap_or_else(|_| panic!("expected one shared binding"));
    assert_eq!(
        binding.locator,
        HIDDEN_CONTAINER.locator("/definitions/.shared/class")
    );

    let mut actual = evidence
        .occurrences
        .iter()
        .filter(|edge| edge.relation == Relation::CreatedBy)
        .map(|edge| {
            (
                edge.source.name.as_str(),
                edge.locator.clone(),
                edge.targets.clone(),
                edge.details.factory_method.as_deref(),
            )
        })
        .collect::<Vec<_>>();
    actual.sort();
    let expected = [
        (".empty", HIDDEN_CONTAINER, ".empty", None, None),
        (".inline", HIDDEN_CONTAINER, ".inline", None, Some("create")),
        (".malformed", HIDDEN_CONTAINER, ".malformed", None, None),
        (
            ".shared",
            HIDDEN_CONTAINER,
            ".shared",
            Some("external"),
            None,
        ),
        (
            "missing-method",
            CONTAINER,
            "missing-method",
            Some("external"),
            None,
        ),
        (
            "visible/~",
            CONTAINER,
            "visible~1~0",
            Some("visible"),
            Some("Create"),
        ),
    ]
    .map(|(id, export, escaped, target, method)| {
        (
            id,
            export.locator(&format!("/definitions/{escaped}/factory_service")),
            target
                .into_iter()
                .map(|name| Target {
                    identity: Identity::new(Kind::Service, name),
                    resolution: Resolution::Resolved,
                    role: None,
                })
                .collect::<Vec<_>>(),
            method,
        )
    });
    assert_eq!(actual, expected);

    let mut gaps = evidence
        .coverage
        .iter()
        .flat_map(|coverage| &coverage.gaps)
        .filter_map(|gap| {
            let Locator::Console { path, .. } = gap.locator.as_ref()? else {
                return None;
            };
            let field = path.rsplit('/').next()?;
            field.starts_with("factory").then(|| {
                (
                    gap.owner.as_ref().unwrap().name.as_str(),
                    field,
                    gap.relation,
                    gap.possible_targets.as_deref(),
                )
            })
        })
        .collect::<Vec<_>>();
    gaps.sort();
    let external = [Identity::new(Kind::Service, "external")];
    assert_eq!(
        gaps,
        [
            (
                ".empty",
                "factory_method",
                Some(Relation::CreatedBy),
                Some(&[][..])
            ),
            (
                ".empty",
                "factory_service",
                Some(Relation::CreatedBy),
                Some(&[][..])
            ),
            (
                ".inline",
                "factory_service",
                Some(Relation::CreatedBy),
                Some(&[][..])
            ),
            (
                ".malformed",
                "factory_method",
                Some(Relation::CreatedBy),
                Some(&[][..])
            ),
            (
                ".malformed",
                "factory_service",
                Some(Relation::CreatedBy),
                Some(&[][..])
            ),
            (
                ".shared",
                "factory_method",
                Some(Relation::CreatedBy),
                Some(&external[..])
            ),
            ("competing", "factory_class", Some(Relation::Injects), None),
            (
                "competing",
                "factory_service",
                Some(Relation::Injects),
                None
            ),
            (
                "function",
                "factory_function",
                Some(Relation::Injects),
                None
            ),
            ("legacy", "factory", Some(Relation::Injects), None),
            (
                "method-only",
                "factory_method",
                Some(Relation::Injects),
                None
            ),
            (
                "missing-method",
                "factory_method",
                Some(Relation::CreatedBy),
                Some(&external[..])
            ),
        ]
    );
}

#[test]
fn listener_priority_gaps_follow_the_registered_callable_and_declaration() {
    use std::num::NonZeroUsize;
    use symgraph_graph::{Graph, InheritedMethod, Query};

    let receiver = Identity::new(Kind::Method, "Example\\Handler::handle");
    let declaration = Identity::new(Kind::Method, "Example\\Base::handle");
    let unrelated = Identity::new(Kind::Method, "Example\\Other::handle");
    let mut evidence = Evidence {
        declarations: [declaration.clone(), unrelated]
            .into_iter()
            .map(|identity| Declaration {
                identity,
                locator: None,
            })
            .collect(),
        inherited_methods: vec![InheritedMethod {
            receiver,
            declaration,
        }],
        ..Evidence::default()
    };
    read_events(
        &json!({
            "event": [
                {"type": "function", "name": "handle", "class": "Example\\Handler"},
                {"type": "closure", "priority": 3}
            ]
        }),
        &mut evidence,
    )
    .unwrap();
    let graph = Graph::new([evidence]);
    for (subject, incomplete) in [
        ("Example\\Other::handle", false),
        ("Example\\Handler::handle", true),
        ("Example\\Base::handle", true),
    ] {
        let answer = graph
            .answer(Query::References, subject, NonZeroUsize::MIN, 0, &[])
            .unwrap();
        assert_eq!(
            answer
                .incomplete_sources
                .contains(&Producer::EventDispatcher),
            incomplete,
            "{subject}"
        );
    }
}
