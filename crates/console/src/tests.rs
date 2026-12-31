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
            {"type": "closure", "name": "Example\\handle", "priority": 0},
            {"type": "closure", "priority": 3},
            {"type": "function", "name": "broken", "class": false}
        ]
    });
    let mut evidence = Evidence::default();
    read_events(&value, &mut evidence, EVENTS, None).unwrap();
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
        assert_eq!(
            registration.details.callable_type.as_deref(),
            matches!(position, 2 | 3).then_some("closure")
        );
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
    let failure = read_events(
        &json!({"error": "private marker"}),
        &mut evidence,
        EVENTS,
        None,
    )
    .unwrap_err();
    assert_eq!(failure.producer, Producer::EventDispatcher);
    assert!(!failure.reason.contains("private marker"));
}

#[test]
fn loaded_route_names_follow_locale_and_alias_generation() {
    let route = |defaults: Value, aliases: Value| json!({"path": "/", "defaults": defaults, "aliases": aliases});
    let loaded = routes::read_routes(&json!({
        "home": {"path": "/", "defaults": []},
        "shop.en": route(
            json!({"_locale": "en", "_canonical_route": "shop"}),
            json!(["store.en", "store.fr", "old_shop", 42]),
        ),
        "plain.en": {"path": "/", "defaults": {"_locale": "en", "_controller": "App\\Plain::show"}},
        "other.en": {"path": "/", "defaults": {"_canonical_route": "unrelated"}},
    }))
    .unwrap();
    assert_eq!(
        loaded.names.iter().map(String::as_str).collect::<Vec<_>>(),
        [
            "42", "home", "old_shop", "other.en", "plain.en", "shop", "shop.en", "store",
            "store.en", "store.fr",
        ]
    );
    let controllers: Vec<_> = loaded
        .routes
        .iter()
        .map(|route| (route.name.as_str(), route.controller.as_deref()))
        .collect();
    assert_eq!(
        controllers,
        [
            ("home", None),
            ("other.en", None),
            ("plain.en", Some(r"App\Plain::show")),
            ("shop.en", None),
        ]
    );
    assert!(routes::read_routes(&json!([])).unwrap().names.is_empty());

    for unsupported in [
        json!("private marker"),
        json!({"error": "private marker"}),
        json!({"home": {"path": "/"}}),
        json!({"home": route(json!({}), json!("private marker"))}),
        json!({"home": route(json!({}), json!([null]))}),
    ] {
        let failure = routes::read_routes(&unsupported).unwrap_err();
        assert_eq!(failure.producer, Producer::Router);
        assert_eq!(failure.reason, "unsupported route JSON schema");
    }
}

#[test]
fn exports_contribute_template_names() {
    let names = |names: BTreeSet<symgraph_graph::TemplateName>| {
        assert!(names.iter().all(|name| name.exact && !name.loading_site));
        names
            .into_iter()
            .map(|name| match name.locator {
                Locator::Console { path, .. } => {
                    let origin = match path.starts_with("/a~1b/") {
                        true => symgraph_graph::NameOrigin::Route("a/b".into()),
                        false => symgraph_graph::NameOrigin::Place,
                    };
                    assert_eq!(name.origin, origin);
                    let text = name.text.parts().iter().map(|part| match part {
                        symgraph_graph::NamePart::Literal(text) => text.as_str(),
                        symgraph_graph::NamePart::Unknown => "?",
                    });
                    (text.collect(), path)
                }
                locator => panic!("unexpected locator {locator:?}"),
            })
            .collect::<Vec<_>>()
    };
    let named = |name: &str, path: &str| (name.to_owned(), path.to_owned());
    let loaded = routes::read_routes(&json!({
        "a/b": {"path": "/ignored.html.twig", "defaults": {
            "template": "page.html.twig",
            "options": {"nested": ["deep.html.twig", "directory/", 1, "%dir%/a%%.html.twig"]},
        }},
    }))
    .unwrap();
    assert_eq!(
        names(loaded.template_names),
        [
            named("deep.html.twig", "/a~1b/defaults/options/nested/0"),
            named("page.html.twig", "/a~1b/defaults/template"),
            named("?/a%.html.twig", "/a~1b/defaults/options/nested/3"),
        ]
    );

    let mut evidence = Evidence::default();
    template_names::read_container(
        &json!({"definitions": {
            "service": {
                "class": "ignored.html.twig",
                "arguments": [
                    {"class": "Inline", "arguments": ["inline.html.twig"], "tags": []},
                    {"key.html.twig": "Label"},
                    "%dir%/x",
                    "shop/%theme%.html.twig",
                ],
                "tags": [{"name": "controller", "parameters": {"template": "@Shop\\\\tag.html.twig"}}],
            },
        }, "aliases": [], "services": []}),
        HIDDEN_CONTAINER,
        &mut evidence,
    );
    assert_eq!(
        names(evidence.template_names),
        [
            named(
                "@Shop/tag.html.twig",
                "/definitions/service/tags/0/parameters/template"
            ),
            named(
                "inline.html.twig",
                "/definitions/service/arguments/0/arguments/0"
            ),
            named(
                "key.html.twig",
                "/definitions/service/arguments/1/key.html.twig"
            ),
            named("shop/?.html.twig", "/definitions/service/arguments/3"),
        ]
    );
    assert_eq!(evidence.component_templates, None);
}

#[test]
fn component_templates_lie_below_the_directory_of_the_finder() {
    let id = "ux.twig_component.component_template_finder";
    for (arguments, directory) in [
        (json!([{"type": "service", "id": "twig"}, "ui//"]), "ui/"),
        (
            json!([{"type": "service", "id": "twig"}, null]),
            "components/",
        ),
        (json!({"$directory": "@Shop/parts"}), "@Shop/parts/"),
    ] {
        let mut evidence = Evidence::default();
        template_names::read_container(
            &json!({"definitions": {id: {"arguments": arguments}}}),
            CONTAINER,
            &mut evidence,
        );
        let components = evidence.component_templates.unwrap();
        assert_eq!(components.directory, directory);
        assert_eq!(
            components.locator,
            CONTAINER.locator("/definitions/ux.twig_component.component_template_finder")
        );
    }
}

#[test]
fn template_roots_come_only_from_loader_paths() {
    let roots = templates::read_template_roots(&json!({
        "functions": {"path": ["name"]},
        "globals": {"secret": "private marker"},
        "loader_paths": {
            "(None)": ["templates", "/shared"],
            "@a/b": ["templates", "vendor/a"],
        },
    }))
    .unwrap();
    assert_eq!(
        roots
            .iter()
            .map(|root| match &root.locator {
                Locator::Console { command, path } => {
                    assert_eq!(command, "debug:twig");
                    (root.namespace.as_deref(), root.path.as_str(), path.as_str())
                }
                locator => panic!("unexpected locator {locator:?}"),
            })
            .collect::<Vec<_>>(),
        [
            (None, "templates", "/loader_paths/(None)/0"),
            (None, "/shared", "/loader_paths/(None)/1"),
            (Some("a/b"), "templates", "/loader_paths/@a~1b/0"),
            (Some("a/b"), "vendor/a", "/loader_paths/@a~1b/1"),
        ]
    );
    let without_paths = json!({"functions": {}});
    assert!(
        templates::read_template_roots(&without_paths)
            .unwrap()
            .is_empty()
    );

    for unsupported in [
        json!([]),
        json!({"loader_paths": {}}),
        json!({"functions": {}, "loader_paths": "private marker"}),
        json!({"functions": {}, "loader_paths": {"(None)": "private marker"}}),
        json!({"functions": {}, "loader_paths": {"(None)": [null]}}),
    ] {
        let failure = templates::read_template_roots(&unsupported).unwrap_err();
        assert_eq!(failure.producer, Producer::Twig);
        assert_eq!(failure.reason, "unsupported Twig JSON schema");
    }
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
            "expression": {"factory_function": "@=service('foo')"},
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
                    di_supported: false,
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
                "expression",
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
fn configured_callable_records_preserve_each_selected_path_and_usable_component() {
    let ordinary = json!({
        "definitions": {
            "product/~": {"class": "Example", "factory_class": "\\Maker", "factory_method": "Create",
                "calls": ["Set", "Set", false], "arguments": []},
            "function": {"factory_function": "\\Make_Product", "arguments": []},
            "ambiguous": {"factory_function": "other", "factory_method": "create", "calls": false},
            ".hidden": {"factory_class": "Discarded", "calls": ["discarded"]}
        },
        "aliases": {},
        "services": []
    });
    let hidden = json!({
        "definitions": {
            ".hidden": {"class": false, "factory_class": false, "factory_method": "create", "calls": ["Set"]},
            ".class_only": {"factory_class": "Maker", "factory_method": "not-valid"},
            ".invalid_function": {"factory_function": 42}
        },
        "aliases": {},
        "services": []
    });
    let mut evidence = Evidence::default();
    read_containers(&ordinary, &hidden, &mut evidence).unwrap();
    let mut actual = evidence
        .occurrences
        .iter()
        .filter(|edge| {
            matches!(
                edge.relation,
                Relation::CreatedBy | Relation::ConfiguredCall
            )
        })
        .map(|edge| {
            (
                edge.locator.clone(),
                edge.relation,
                edge.details.factory_class.as_deref(),
                edge.details.factory_method.as_deref(),
                edge.details.factory_function.as_deref(),
                edge.details.method.as_deref(),
                edge.details.position,
                edge.targets
                    .first()
                    .map(|target| (target.identity.kind.clone(), target.identity.name.as_str())),
            )
        })
        .collect::<Vec<_>>();
    use Relation::{ConfiguredCall, CreatedBy};
    let mut expected = [
        (
            CONTAINER,
            "/definitions/function/factory_function",
            CreatedBy,
            None,
            None,
            Some("\\Make_Product"),
            None,
            None,
            Some((Kind::Function, "Make_Product")),
        ),
        (
            CONTAINER,
            "/definitions/product~1~0/factory_class",
            CreatedBy,
            Some("\\Maker"),
            Some("Create"),
            None,
            None,
            None,
            Some((Kind::Method, "Maker::Create")),
        ),
        (
            CONTAINER,
            "/definitions/product~1~0/calls/0",
            ConfiguredCall,
            None,
            None,
            None,
            Some("Set"),
            Some(0),
            Some((Kind::Method, "Example::Set")),
        ),
        (
            CONTAINER,
            "/definitions/product~1~0/calls/1",
            ConfiguredCall,
            None,
            None,
            None,
            Some("Set"),
            Some(1),
            Some((Kind::Method, "Example::Set")),
        ),
        (
            CONTAINER,
            "/definitions/product~1~0/calls/2",
            ConfiguredCall,
            None,
            None,
            None,
            None,
            Some(2),
            None,
        ),
        (
            HIDDEN_CONTAINER,
            "/definitions/.class_only/factory_class",
            CreatedBy,
            Some("Maker"),
            None,
            None,
            None,
            None,
            None,
        ),
        (
            HIDDEN_CONTAINER,
            "/definitions/.hidden/factory_class",
            CreatedBy,
            None,
            Some("create"),
            None,
            None,
            None,
            None,
        ),
        (
            HIDDEN_CONTAINER,
            "/definitions/.hidden/calls/0",
            ConfiguredCall,
            None,
            None,
            None,
            Some("Set"),
            Some(0),
            None,
        ),
        (
            HIDDEN_CONTAINER,
            "/definitions/.invalid_function/factory_function",
            CreatedBy,
            None,
            None,
            None,
            None,
            None,
            None,
        ),
    ]
    .map(
        |(export, path, relation, class, factory_method, function, method, position, target)| {
            (
                export.locator(path),
                relation,
                class,
                factory_method,
                function,
                method,
                position,
                target,
            )
        },
    );
    actual.sort();
    expected.sort();
    assert_eq!(actual, expected);

    let mut gaps = evidence
        .coverage
        .iter()
        .flat_map(|source| &source.gaps)
        .filter(|gap| matches!(gap.relation, Some(CreatedBy | ConfiguredCall)))
        .map(|gap| {
            (
                gap.locator.clone().unwrap(),
                gap.relation.unwrap(),
                gap.target_kind.clone().unwrap(),
            )
        })
        .collect::<Vec<_>>();
    let mut expected_gaps = expected
        .into_iter()
        .filter(|row| row.7.is_none())
        .map(|row| {
            let kind = if row.0
                == HIDDEN_CONTAINER.locator("/definitions/.invalid_function/factory_function")
            {
                Kind::Function
            } else {
                Kind::Method
            };
            (row.0, row.1, kind)
        })
        .collect::<Vec<_>>();
    gaps.sort();
    expected_gaps.sort();
    assert_eq!(gaps, expected_gaps);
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
        EVENTS,
        None,
    )
    .unwrap();
    let graph = Graph::new([&evidence]);
    for (subject, incomplete) in [
        ("Example\\Other::handle", false),
        ("Example\\Handler::handle", true),
        ("Example\\Base::handle", true),
    ] {
        let answer = graph
            .answer(Query::Usages, subject, NonZeroUsize::MIN, 0, &[])
            .unwrap();
        assert_eq!(
            answer
                .incomplete_sources
                .iter()
                .any(|incomplete| incomplete.source == Producer::EventDispatcher),
            incomplete,
            "{subject}"
        );
    }
}

#[test]
fn constructor_slots_preserve_positional_evidence() {
    use symgraph_graph::{ConstructorSlot, ScalarKind};
    let definition = |class: &str, arguments| {
        json!({
            "class": class,
            "public": true,
            "shared": true,
            "autowire": false,
            "autoconfigure": false,
            "deprecated": false,
            "synthetic": false,
            "abstract": false,
            "lazy": false,
            "tags": [],
            "arguments": arguments,
        })
    };
    let reference = |id| json!({"type": "service", "id": id});
    let mut invalid = definition("InvalidService", json!([]));
    invalid["tags"] =
        json!([{"name": "container.error", "parameters": {"message": "synthetic error"}}]);
    let mut factory = definition("Product", json!([]));
    factory["factory_service"] = json!("inline factory service (InlineFactory)");
    factory["factory_method"] = json!("create");
    let ordinary = json!({
        "definitions": {
            "impl": definition("WrongVisibility", json!([])),
            "Impl": definition("RightCase", json!([])),
            "consumer": definition("Consumer", json!([
                reference("alias"), reference("Impl"), reference("impl"), reference("cycle"),
                reference("ambiguous"), "Impl", [reference("Impl")],
                {"type": "lazy_proxy", "id": "Impl"}, {"type": "service", "id": false},
                reference("invalid"), reference("instance"), reference("product"),
                -42, 1.5, true, null, "42", "", "Color::Blue", r"Example\Color::Blue",
                "prefix-%env(int:LIMIT)%-suffix",
                "prefix-env_0123456789abcdef_INT_LIMIT_00112233445566778899aabbccddeeff-suffix"
            ])),
            "named": definition("NamedArguments", json!({"0": reference("Impl")})),
            "instance_holder": definition("InstanceHolder", json!([
                {
                    "class": "Consumer", "public": true, "arguments": [],
                    "nested": [[definition("InlineConsumer", json!([]))]]
                }
            ])),
            "ambiguous": definition("AmbiguousDefinition", json!([])),
            "invalid": invalid,
            "product": factory
        },
        "aliases": {
            "alias": {"service": ".alias"},
            "cycle": {"service": ".cycle"},
            "ambiguous": {"service": "Impl"},
        },
        "services": {"instance": "ExistingObject"}
    });
    let hidden = json!({
        "definitions": {
            ".impl": definition("Preferred", json!([])),
            "impl": definition("DiscardedVisibility", json!([])),
        },
        "aliases": {
            ".alias": {"service": ".impl"},
            ".cycle": {"service": "cycle"},
        },
        "services": []
    });

    let (wiring, _) = read_containers(&ordinary, &hidden, &mut Evidence::default()).unwrap();
    let entries: std::collections::BTreeMap<_, _> = wiring
        .bindings
        .iter()
        .map(|binding| (binding.class.as_str(), binding.slots.as_deref()))
        .collect();
    let slots = entries["Consumer"].unwrap();
    for (slot, class) in slots
        .iter()
        .zip(["Preferred", "RightCase", "WrongVisibility"])
    {
        assert!(matches!(slot, ConstructorSlot::Service(target) if target.class == class));
    }
    use ScalarKind::{Boolean, Float, Integer, Null, String};
    assert_eq!(
        slots[3..]
            .iter()
            .map(|slot| match slot {
                ConstructorSlot::Scalar(kind) => Some(*kind),
                ConstructorSlot::Unknown => None,
                ConstructorSlot::Service(target) => panic!("unexpected target: {target:?}"),
            })
            .collect::<Vec<_>>(),
        [
            None,
            None,
            Some(String),
            None,
            None,
            None,
            None,
            None,
            None,
            Some(Integer),
            Some(Float),
            Some(Boolean),
            Some(Null),
            Some(String),
            Some(String),
            None,
            None,
            None,
            None,
        ]
    );
    for class in [
        "NamedArguments",
        "InlineConsumer",
        "InlineFactory",
        "Product",
        "ExistingObject",
        "InvalidService",
        "AmbiguousDefinition",
    ] {
        assert!(entries[class].is_none(), "{class}");
    }
    assert!(!entries.contains_key("DiscardedVisibility"));
    assert_eq!(
        wiring
            .bindings
            .iter()
            .filter(|binding| binding.class == "Consumer")
            .count(),
        1
    );
}

#[test]
fn dispatcher_wiring_requires_default_command_locator_agreement() {
    let definition = |class: &str, args| {
        json!({
            "class": class, "shared": true, "synthetic": false, "abstract": false,
            "lazy": false, "tags": [], "arguments": args,
        })
    };
    let reference = |id| json!({"type": "service", "id": id});
    let stock = r"Symfony\Component\EventDispatcher\EventDispatcher";
    let mut dispatcher = definition(stock, json!([]));
    dispatcher["calls"] = json!(["addListener"]);
    dispatcher["tags"] = json!([{"name": "event_dispatcher.dispatcher"}]);
    let mut command = definition(
        r"Symfony\Bundle\FrameworkBundle\Command\EventDispatcherDebugCommand",
        json!([reference(".locator")]),
    );
    command["calls"] = json!(["setName", "setDescription"]);
    let visible = json!({
        "definitions": {
            "console.command_loader": definition(
                r"Symfony\Component\Console\CommandLoader\ContainerCommandLoader",
                json!([reference(".commands"), {"debug:event-dispatcher": "console.command.event_dispatcher_debug"}]),
            ),
            "console.command.event_dispatcher_debug": command,
            "consumer": definition("Consumer", json!([reference("event_dispatcher"), reference(".competing")])),
        },
        "aliases": {"event_dispatcher": {"service": ".default"}},
        "services": [],
    });
    for (located, expected) in [
        (Some(".default"), Some(".default")),
        (None, None),
        (Some(".competing"), None),
    ] {
        let mut definitions =
            json!({".default": dispatcher, ".competing": dispatcher, ".unlisted": dispatcher});
        if let Some(located) = located {
            definitions[".locator"] = definition(
                r"Symfony\Component\DependencyInjection\ServiceLocator",
                json!([{
                    "event_dispatcher": reference(located),
                    "z-duplicate": reference(".competing"),
                    "a-alias": reference(".competing_alias"),
                    "": reference(".unlisted"),
                    "scalar": ".unlisted",
                    "malformed": {"type": "service", "id": ".unlisted", "extra": true},
                    "missing": reference(".external"),
                }]),
            );
        }
        let hidden = json!({"definitions": definitions, "aliases": {".competing_alias": {"service": ".competing"}}, "services": []});
        let (wiring, selectors) =
            read_containers(&visible, &hidden, &mut Evidence::default()).unwrap();
        assert_eq!(
            wiring.default_dispatcher.as_deref(),
            expected,
            "{located:?}"
        );
        assert_eq!(
            wiring.separate_dispatchers.contains(".competing"),
            expected.is_some()
        );
        assert_eq!(
            wiring.separate_dispatchers.contains(".unlisted"),
            expected.is_some()
        );
        assert_eq!(
            selectors,
            expected
                .map(|_| (".competing".to_owned(), "a-alias".to_owned()))
                .into_iter()
                .collect(),
        );
        let consumer = wiring
            .bindings
            .iter()
            .find(|binding| binding.class == "Consumer")
            .unwrap();
        let slots = consumer.slots.as_ref().unwrap();
        assert_eq!(slots.len(), 2);
        for (slot, id) in slots.iter().zip([".default", ".competing"]) {
            assert!(
                matches!(slot, symgraph_graph::ConstructorSlot::Service(target) if target.id == id)
            );
        }
    }
}

#[test]
fn compiled_messenger_tables_keep_independent_evidence_across_container_views() {
    let bus = json!({
        "class": r"Symfony\Component\Messenger\MessageBus",
        "synthetic": false, "abstract": false, "lazy": false, "shared": true,
        "arguments": [], "tags": [{"name": "messenger.bus"}],
    });
    let mut decorated = bus.clone();
    decorated["decoration_stack"] = json!("bus");
    let reference = |id: &str| json!({"type": "service", "id": id});
    let debug_arguments = json!([{
        "command.bus": {
            r"App\Job": [
                ["handler.alias", {"method": "run", "priority": 7, "from_transport": "async"}],
                ["handler.default", []],
                ["handler.default", {}],
                ["handler.missing", {"method": "run"}]
            ]
        },
        "query.bus": {r"App\Broken": "unusable"}
    }]);
    let mut ordinary = json!({
        "definitions": {
            "command.bus": bus,
            "decorated.bus": decorated,
            "console.command.messenger_debug": {
                "class": r"Symfony\Component\Messenger\Command\DebugCommand",
                "arguments": debug_arguments
            },
            "messenger.senders_locator": {
                "class": r"Symfony\Component\Messenger\Transport\Sender\SendersLocator",
                "arguments": [{r"App\Job": ["async", "missing"]}, reference(".senders.alias")]
            },
            "messenger.receiver_locator": {
                "class": r"Symfony\Component\DependencyInjection\ServiceLocator",
                "arguments": [{
                    "failed/~": reference("transport.failed"),
                    "broken": {"type": "service", "id": false}
                }]
            },
            "handler.default": {"class": r"App\AutoHandler", "arguments": []},
            "transport.async": {"class": r"App\Transport", "arguments": []},
            "transport.failed": {"class": r"App\Transport", "arguments": []},
            "transport.attribute": {"class": r"App\Transport", "arguments": []},
            "unrelated": {"class": "Unrelated", "arguments": [{r"App\Unrelated": ["async"]}]},
        },
        "aliases": {"handler.alias": {"service": ".handler"}},
        "services": []
    });
    let hidden = json!({
        "definitions": {
            ".handler": {"class": r"App\Handler", "arguments": []},
            ".senders": {
                "class": r"Symfony\Component\DependencyInjection\ServiceLocator",
                "arguments": [{
                    "async": reference("transport.async"),
                    "attribute": reference("transport.attribute"),
                    "override_only": reference("transport.failed")
                }]
            }
        },
        "aliases": {".senders.alias": {"service": ".senders"}},
        "services": []
    });

    for with_fallbacks in [false, true] {
        if with_fallbacks {
            ordinary["definitions"]["console.command.messenger_debug"]["arguments"] = json!([
                debug_arguments[0], [], [],
                {r"App\Job": ["attribute"], r"App\AttributeOnly": ["attribute"]}
            ]);
        }
        let mut evidence = Evidence::default();
        let (wiring, _) = read_containers(&ordinary, &hidden, &mut evidence).unwrap();
        assert_eq!(
            wiring.messenger_buses,
            BTreeSet::from(["command.bus".to_owned()])
        );
        assert_eq!(
            evidence
                .messenger_senders
                .as_ref()
                .and_then(|table| table.get("override_only"))
                .and_then(Option::as_deref),
            Some("transport.failed")
        );
        assert!(
            !evidence
                .messenger_senders
                .as_ref()
                .unwrap()
                .contains_key("missing")
        );
        let occurrences = |relation| {
            evidence
                .occurrences
                .iter()
                .filter(move |fact| fact.relation == relation)
        };
        let handlers: Vec<_> = occurrences(Relation::HandledBy).collect();
        assert_eq!(handlers.len(), 4);
        assert_eq!(handlers[0].source, Identity::new(Kind::Message, r"App\Job"));
        assert_eq!(
            handlers[0].targets[0].identity,
            Identity::new(Kind::Method, r"App\Handler::run")
        );
        assert_eq!(
            handlers[0].details,
            Details {
                bus: Some("command.bus".to_owned()),
                handler_service: Some("handler.alias".to_owned()),
                priority: Some(7),
                position: Some(0),
                from_transport: Some("async".to_owned()),
                ..Details::default()
            }
        );
        for (position, handler) in handlers.iter().enumerate().take(3).skip(1) {
            assert_eq!(
                handler.targets[0].identity,
                Identity::new(Kind::Method, r"App\AutoHandler::__invoke")
            );
            assert_eq!(handler.details.position, Some(position));
            assert_eq!(handler.details.priority, Some(0));
        }
        assert!(handlers[3].targets.is_empty());
        assert_eq!(
            handlers[3].details.handler_service.as_deref(),
            Some("handler.missing")
        );

        let routes: Vec<_> = occurrences(Relation::RoutedTo).collect();
        assert_eq!(routes.len(), if with_fallbacks { 4 } else { 2 });
        let direct = routes
            .iter()
            .find(|fact| fact.details.transport.as_deref() == Some("async"))
            .unwrap();
        assert_eq!(
            direct.targets[0].identity,
            Identity::new(Kind::Service, "transport.async")
        );
        let missing = routes
            .iter()
            .find(|fact| fact.details.transport.as_deref() == Some("missing"))
            .unwrap();
        assert!(missing.targets.is_empty());
        assert_eq!(missing.source, Identity::new(Kind::Message, r"App\Job"));
        let fallbacks: Vec<_> = routes
            .iter()
            .filter(|fact| fact.details.attribute_fallback)
            .collect();
        if with_fallbacks {
            assert_eq!(
                fallbacks
                    .iter()
                    .map(|fact| fact.source.clone())
                    .collect::<BTreeSet<_>>(),
                BTreeSet::from([
                    Identity::new(Kind::Message, r"App\Job"),
                    Identity::new(Kind::Message, r"App\AttributeOnly"),
                ])
            );
            assert!(fallbacks.iter().all(|fact| fact.targets[0].identity
                == Identity::new(Kind::Service, "transport.attribute")));
        } else {
            assert!(fallbacks.is_empty());
        }

        let receivers: Vec<_> = occurrences(Relation::Injects)
            .filter(|fact| {
                fact.source == Identity::new(Kind::Service, "messenger.receiver_locator")
            })
            .collect();
        assert_eq!(receivers.len(), 2);
        let failed = receivers
            .iter()
            .find(|fact| fact.details.transport.as_deref() == Some("failed/~"))
            .unwrap();
        assert_eq!(
            failed.targets[0].identity,
            Identity::new(Kind::Service, "transport.failed")
        );
        assert_eq!(
            failed.locator,
            CONTAINER.locator("/definitions/messenger.receiver_locator/arguments/0/failed~1~0")
        );
        assert!(
            receivers
                .iter()
                .any(|fact| fact.details.transport.as_deref() == Some("broken")
                    && fact.targets.is_empty())
        );

        let messenger = evidence
            .coverage
            .iter()
            .find(|coverage| coverage.roots == ["compiled Messenger configuration"])
            .unwrap();
        assert_eq!(messenger.gaps.len(), 4);
        assert!(
            messenger
                .gaps
                .iter()
                .any(|gap| gap.relation == Some(Relation::HandledBy)
                    && gap.owner == Some(Identity::new(Kind::Message, r"App\Broken"))
                    && gap.bus.as_deref() == Some("query.bus"))
        );
    }

    let mut evidence = Evidence::default();
    read_containers(&empty_container(), &empty_container(), &mut evidence).unwrap();
    assert!(
        evidence
            .coverage
            .iter()
            .all(|coverage| coverage.roots != ["compiled Messenger configuration"])
    );
    let mut sequential = hidden.clone();
    sequential["definitions"][".senders"]["arguments"] =
        json!([[reference("handler.alias"), reference("transport.async")]]);
    let mut evidence = Evidence::default();
    read_containers(&ordinary, &sequential, &mut evidence).unwrap();
    assert_eq!(
        evidence.messenger_senders.unwrap(),
        [
            ("0".to_owned(), Some(".handler".to_owned())),
            ("1".to_owned(), Some("transport.async".to_owned()))
        ]
        .into()
    );
}

#[test]
fn partial_configured_methods_constrain_reference_gaps() {
    use std::num::NonZeroUsize;
    use symgraph_graph::{Graph, InheritedMethod, Query};

    for relation in [Relation::CreatedBy, Relation::ConfiguredCall] {
        for (class, method) in [(Some(r"\CHILD"), None), (None, Some("ALIAS")), (None, None)] {
            let definition = if relation == Relation::CreatedBy {
                json!({"factory_class": class, "factory_method": method})
            } else {
                json!({"class": class, "calls": [method]})
            };
            let base = Identity::new(Kind::Method, "Base::original");
            let child = Identity::new(Kind::Method, "Child::alias");
            let mut evidence = Evidence {
                declarations: [
                    base.clone(),
                    Identity::new(Kind::Method, "Other::different"),
                ]
                .into_iter()
                .map(|identity| Declaration {
                    identity,
                    locator: None,
                })
                .collect(),
                inherited_methods: vec![InheritedMethod {
                    receiver: child,
                    declaration: base,
                }],
                ..Evidence::default()
            };
            read_containers(
                &json!({"definitions": {"example": definition}, "aliases": {}, "services": []}),
                &json!({"definitions": {}, "aliases": {}, "services": []}),
                &mut evidence,
            )
            .unwrap();
            let graph = Graph::new([&evidence]);
            for (subject, incomplete) in [
                ("Base::original", true),
                ("Other::different", class.is_none() && method.is_none()),
            ] {
                let result = graph
                    .answer(Query::Usages, subject, NonZeroUsize::MIN, 0, &[])
                    .unwrap();
                assert_eq!(
                    !result.incomplete_sources.is_empty(),
                    incomplete,
                    "{relation:?} {class:?} {method:?} {subject}"
                );
            }
        }
    }
}

#[test]
fn workflows_are_read_by_class_and_arguments_across_container_views() {
    let reference = |id: &str| json!({"type": "service", "id": id});
    let definition = |class: &str, arguments: Value| json!({"class": class, "abstract": false, "arguments": arguments});
    let workflow = |class: &str, id: &str, name: Value| {
        definition(
            &format!(r"Symfony\Component\Workflow\{class}"),
            json!([
                reference(id),
                null,
                reference("event_dispatcher"),
                name,
                null
            ]),
        )
    };
    let mut ordinary = json!({
        "definitions": {
            "workflow.abstract": {
                "class": r"Symfony\Component\Workflow\Workflow",
                "abstract": true,
                "arguments": [{"type": "abstract", "text": "workflow definition"}]
            },
            "workflow.article": workflow("Workflow", "workflow.article.definition", json!("article")),
            "workflow.article.definition": definition(
                r"Symfony\Component\Workflow\Definition",
                // An integer-backed enum gives integer places.
                json!([["draft", 2], [reference(".publish"), reference(".retract")], [], null]),
            ),
            "debug.state_machine.order.return": definition(
                r"Symfony\Component\Workflow\Debug\TraceableWorkflow",
                json!([reference("debug.state_machine.order.return.inner"), reference("debug.stopwatch"), null]),
            ),
            "debug.state_machine.order.return.inner":
                workflow("StateMachine", "state_machine.order.return.definition", json!("order.return")),
            "state_machine.order.return.definition": definition(
                r"Symfony\Component\Workflow\Definition",
                json!([["open", "closed"], [reference(".close")], [], null]),
            )
        },
        "aliases": {
            "state_machine.order.return": {"service": "debug.state_machine.order.return", "public": false}
        },
        "services": []
    });
    let transition = |name: &str| {
        definition(
            r"Symfony\Component\Workflow\Transition",
            json!([name, [], []]),
        )
    };
    let hidden = json!({
        "definitions": {
            ".publish": transition("publish"),
            ".retract": transition("retract"),
            ".close": transition("close.now")
        },
        "aliases": {},
        "services": []
    });
    let names = |names: &[&str]| names.iter().map(|&name| name.to_owned()).collect();

    let mut evidence = Evidence::default();
    read_containers(&ordinary, &hidden, &mut evidence).unwrap();
    assert!(evidence.workflow_failure.is_none());
    assert_eq!(
        evidence.workflows,
        [
            symgraph_graph::Workflow {
                name: "order.return".into(),
                places: names(&["open", "closed"]),
                transitions: names(&["close.now"]),
            },
            symgraph_graph::Workflow {
                name: "article".into(),
                places: names(&["draft", "2"]),
                transitions: names(&["publish", "retract"]),
            },
        ]
    );

    for (path, value) in [
        ("/definitions/workflow.article/arguments", json!([])),
        (
            "/definitions/workflow.article/arguments/3",
            json!({"type": "abstract"}),
        ),
        (
            "/definitions/workflow.article.definition/arguments/0",
            json!("draft"),
        ),
        (
            "/definitions/workflow.article.definition/arguments/1/0",
            json!("publish"),
        ),
        (
            "/definitions/workflow.article.definition/arguments/1/0",
            reference(".missing"),
        ),
    ] {
        let original = std::mem::replace(ordinary.pointer_mut(path).unwrap(), value);
        let mut evidence = Evidence::default();
        read_containers(&ordinary, &hidden, &mut evidence).unwrap();
        assert!(evidence.workflows.is_empty(), "{path}");
        let failure = evidence.workflow_failure.unwrap();
        assert_eq!(
            (failure.producer, failure.reason),
            (
                Producer::Container,
                "unsupported workflow definition".into()
            )
        );
        *ordinary.pointer_mut(path).unwrap() = original;
    }
}

#[test]
fn failed_export_names_its_cause_and_how_to_see_the_output() {
    let hint = ". To see its output, which can contain secrets, \
                run your Console command with these arguments: \
                debug:container --env=dev --format=json --show-hidden --no-interaction --no-ansi";
    for (command, problem, hint) in [
        (
            &["/nonexistent/console"][..],
            "could not start Console: the program or its interpreter was not found",
            "",
        ),
        (
            &["/"],
            "could not start Console: permission to run the program was denied",
            "",
        ),
        (
            &["sh", "-c", "echo private; echo private >&2; exit 3"],
            "Console command failed with exit status 3",
            hint,
        ),
        (
            &["sh", "-c", "exit 255"],
            "Console command failed with exit status 255, \
             which usually means a PHP fatal error or a failed ssh connection",
            hint,
        ),
        (
            &["sh", "-c", "kill -9 $$"],
            "Console command failed: signal 9 stopped it",
            hint,
        ),
        (&["true"], "Console command wrote nothing to stdout", hint),
        (
            &["sh", "-c", "echo private"],
            "Console command wrote invalid JSON to stdout",
            hint,
        ),
    ] {
        let command: Vec<_> = command.iter().map(|&word| word.to_owned()).collect();
        let failure = HIDDEN_CONTAINER.read(Path::new("/"), &command).unwrap_err();
        assert_eq!(failure.reason, format!("{problem}{hint}"));
    }
}
