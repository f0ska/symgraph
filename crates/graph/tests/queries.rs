use std::num::NonZeroUsize;

use symgraph_graph::*;

fn id(kind: Kind, name: &str) -> Identity {
    Identity::new(kind, name)
}

fn site(start: u32) -> Locator {
    Locator::Php {
        path: "src/Example.php".to_owned(),
        start,
        end: start + 1,
        line: 1,
    }
}

fn limit(n: usize) -> NonZeroUsize {
    n.try_into().unwrap()
}

fn occurrence(
    source: Identity,
    relation: Relation,
    start: u32,
    targets: Vec<Target>,
) -> Occurrence {
    Occurrence {
        source,
        relation,
        targets,
        locator: site(start),
        producer: Producer::Php,
        details: Details::default(),
        call_arguments: Vec::new(),
    }
}

#[test]
fn groups_sites_and_filters_direct_invocations_before_limiting() {
    let method = id(Kind::Method, "Example::run");
    let source = id(Kind::Function, "drive");
    let targets = vec![
        Target {
            identity: id(Kind::Method, "Child::run"),
            resolution: Resolution::Possible,
            role: Some(Role::Candidate),
            di_supported: false,
        },
        Target {
            identity: id(Kind::Method, "EXAMPLE::RUN"),
            resolution: Resolution::Resolved,
            role: Some(Role::Declared),
            di_supported: false,
        },
    ];
    let mut other = targets.clone();
    other[0].identity = id(Kind::Method, "Alpha::run");
    let mut first = occurrence(source.clone(), Relation::Calls, 20, targets.clone());
    first.call_arguments = vec![Some("record".into()), Some("before".into())];
    let mut second = occurrence(source.clone(), Relation::Calls, 30, other);
    second.call_arguments = vec![Some("Record".into()), Some("after".into()), None];
    let graph = Graph::new([&Evidence {
        declarations: vec![Declaration {
            identity: method.clone(),
            locator: Some(site(1)),
        }],
        occurrences: vec![
            second,
            first,
            occurrence(source.clone(), Relation::References, 40, targets),
            occurrence(source, Relation::Calls, 50, vec![]),
        ],
        ..Evidence::default()
    }]);

    let callers = graph
        .answer(Query::Callers, r"\example::Run", limit(1), 0, &[])
        .unwrap();
    assert_eq!(callers.subject, &method);
    assert_eq!((callers.total, callers.truncated), (2, true));
    let site_match = &callers.occurrences[0];
    assert_eq!(site_match.locator, &site(20));
    assert_eq!(site_match.resolution, "possible");
    assert_eq!(site_match.targets.len(), 1);
    assert_eq!(site_match.targets[0].declaration, Some(&site(1)));
    assert_eq!(site_match.targets[0].target.role, Some(Role::Declared));
    assert_eq!(callers.unresolved_count, 0);
    let filtered = |pairs: &[(usize, &str)]| {
        let filters = pairs
            .iter()
            .map(|&(index, value)| (index, value.into()))
            .collect::<Vec<_>>();
        graph
            .answer(Query::Callers, &method.name, limit(1), 0, &filters)
            .unwrap()
    };
    let matched = filtered(&[(0, "Record"), (1, "after"), (1, "after")]);
    assert_eq!((matched.total, matched.truncated), (1, false));
    assert_eq!(matched.occurrences[0].locator, &site(30));
    assert_eq!(matched.occurrences[0].resolution, "possible");
    for pairs in [
        &[(0, "RECORD")][..],
        &[(0, "record"), (1, "after")],
        &[(0, "record"), (0, "Record")],
        &[(2, "")],
        &[(3, "")],
    ] {
        assert_eq!(filtered(pairs).total, 0);
    }
    let references = graph
        .answer(Query::References, "example::run", limit(10), 0, &[])
        .unwrap();
    assert_eq!(references.total, 3);
    assert!(
        references
            .occurrences
            .iter()
            .all(|item| item.targets.len() == 1)
    );

    let outgoing = graph
        .answer(Query::Dependencies, "drive", limit(10), 0, &[])
        .unwrap();
    assert_eq!(outgoing.unresolved_count, 1);
    for offset in 0..outgoing.total {
        let page = graph
            .answer(Query::Dependencies, "drive", limit(1), offset, &[])
            .unwrap();
        assert_eq!(page.occurrences.len(), 1);
        assert_eq!(
            page.occurrences[0].locator,
            outgoing.occurrences[offset].locator
        );
        assert_eq!(page.total, outgoing.total);
        assert_eq!(page.unresolved_count, outgoing.unresolved_count);
        assert_eq!(page.truncated, offset + 1 < outgoing.total);
    }
    for offset in [outgoing.total, usize::MAX] {
        let page = graph
            .answer(Query::Dependencies, "drive", limit(usize::MAX), offset, &[])
            .unwrap();
        assert!(page.occurrences.is_empty());
        assert_eq!(page.total, outgoing.total);
        assert_eq!(page.unresolved_count, outgoing.unresolved_count);
        assert!(!page.truncated);
    }
    assert_eq!(
        outgoing
            .occurrences
            .iter()
            .find(|item| item.locator == &site(20))
            .unwrap()
            .targets
            .len(),
        2
    );
    assert!(
        outgoing
            .occurrences
            .iter()
            .any(|item| item.resolution == "unresolved" && item.targets.is_empty())
    );
}

#[test]
fn distinguishes_ambiguous_unknown_and_known_empty_subjects() {
    let declarations = [
        id(Kind::Class, "Shared"),
        id(Kind::Function, "Shared"),
        id(Kind::Service, "Example"),
        id(Kind::Method, r"Vendor\Jobs\Handler::run"),
        id(Kind::Service, r"Vendor\Store"),
        id(Kind::Event, r"Vendor\Event"),
        id(Kind::Message, r"Vendor\Job"),
        id(Kind::Message, r"Vendor\Literal"),
        id(Kind::Message, r"Vendor\\Literal"),
        id(Kind::Event, "Example"),
    ]
    .into_iter()
    .map(|identity| Declaration {
        identity,
        locator: None,
    })
    .collect();
    let graph = Graph::new([&Evidence {
        declarations,
        ..Evidence::default()
    }]);
    match graph.answer(Query::References, "shared", limit(1), 0, &[]) {
        Err(LookupError::Ambiguous(candidates)) => assert_eq!(candidates.len(), 2),
        _ => panic!("expected ambiguous name"),
    }
    assert!(matches!(
        graph.answer(Query::Dependencies, "service:example", limit(1), 0, &[]),
        Err(LookupError::Unknown)
    ));
    for (subject, expected) in [
        ("service:Example", id(Kind::Service, "Example")),
        ("event:Example", id(Kind::Event, "Example")),
        (
            r"vendor\\Jobs\\Handler::run",
            id(Kind::Method, r"Vendor\Jobs\Handler::run"),
        ),
        (r"service:Vendor\\Store", id(Kind::Service, r"Vendor\Store")),
        (r"event:Vendor\\Event", id(Kind::Event, r"Vendor\Event")),
        (r"message:Vendor\\Job", id(Kind::Message, r"Vendor\Job")),
        (
            r"message:Vendor\\Literal",
            id(Kind::Message, r"Vendor\\Literal"),
        ),
    ] {
        let answer = graph
            .answer(Query::Dependencies, subject, limit(1), 0, &[])
            .unwrap();
        assert_eq!(answer.subject, &expected);
        assert_eq!(answer.total, 0);
        assert!(answer.occurrences.is_empty());
        assert!(!answer.truncated);
    }
}

#[test]
fn callable_configuration_gaps_are_scoped_by_owner_and_php_target_kind() {
    let product = id(Kind::Service, "product");
    let declarations: Vec<_> = [
        product.clone(),
        id(Kind::Service, "another"),
        id(Kind::Method, "Maker::create"),
        id(Kind::Function, "build"),
    ]
    .into_iter()
    .map(|identity| Declaration {
        identity,
        locator: None,
    })
    .collect();

    for (relation, kind, method_incomplete, function_incomplete) in [
        (Relation::CreatedBy, Kind::Method, true, false),
        (Relation::CreatedBy, Kind::Function, false, true),
        (Relation::ConfiguredCall, Kind::Method, true, false),
    ] {
        let graph = Graph::new([&Evidence {
            declarations: declarations.clone(),
            coverage: vec![Coverage {
                producer: Producer::Container,
                roots: vec![],
                counts: Default::default(),
                gaps: vec![Gap {
                    reason: "missing callable",
                    locator: None,
                    owner: Some(product.clone()),
                    relation: Some(relation),
                    target_kind: Some(kind),
                    possible_targets: None,
                    bus: None,
                }],
            }],
            ..Evidence::default()
        }]);
        for (query, subject, incomplete) in [
            (Query::Dependencies, "service:product", true),
            (Query::Dependencies, "service:another", false),
            (Query::References, "service:product", false),
            (Query::References, "Maker::create", method_incomplete),
            (Query::References, "build", function_incomplete),
            (Query::Callers, "Maker::create", false),
            (Query::Origins, "Maker::create", false),
        ] {
            let answer = graph.answer(query, subject, limit(1), 0, &[]).unwrap();
            assert_eq!(
                answer.incomplete_sources.contains(&Producer::Container),
                incomplete,
                "{relation:?} {query:?} {subject}"
            );
        }
    }
}

#[test]
fn scopes_incomplete_sources_before_sampling() {
    let listener = id(Kind::Method, "Listener::handle");
    let event = id(Kind::Event, "event.with_gap");
    let other = id(Kind::Event, "event.empty");
    let declarations = [listener, event.clone(), other]
        .into_iter()
        .map(|identity| Declaration {
            identity,
            locator: None,
        })
        .collect();
    let mut gaps = vec![
        Gap {
            bus: None,
            reason: "a_problem",
            locator: None,
            owner: Some(id(Kind::Event, "another.event")),
            relation: Some(Relation::ListenedBy),
            target_kind: None,
            possible_targets: None,
        };
        50
    ];
    gaps.push(Gap {
        bus: None,
        reason: "z_problem",
        locator: None,
        owner: Some(event),
        relation: Some(Relation::ListenedBy),
        target_kind: None,
        possible_targets: None,
    });
    let graph = Graph::new([&Evidence {
        declarations,
        coverage: vec![Coverage {
            producer: Producer::EventDispatcher,
            roots: vec![],
            counts: Default::default(),
            gaps,
        }],
        ..Evidence::default()
    }]);

    for (query, subject, incomplete) in [
        (Query::Dependencies, "event:event.with_gap", true),
        (Query::Dependencies, "event:event.empty", false),
        (Query::References, "event:event.with_gap", false),
        (Query::References, "Listener::handle", true),
        (Query::Callers, "Listener::handle", false),
    ] {
        let answer = graph.answer(query, subject, limit(1), 0, &[]).unwrap();
        assert_eq!(answer.total, 0);
        assert_eq!(answer.unresolved_count, 0);
        assert_eq!(
            answer.incomplete_sources,
            if incomplete {
                vec![Producer::EventDispatcher]
            } else {
                vec![]
            },
        );
    }
    let origins = graph
        .answer(Query::Origins, "Listener::handle", limit(1), 0, &[])
        .unwrap();
    assert_eq!(origins.total, 0);
    assert_eq!(origins.incomplete_sources, [Producer::EventDispatcher]);

    let diagnostics = graph.diagnostics();
    assert_eq!(diagnostics.coverage[0].gap_count, 51);
    assert!(diagnostics.coverage[0].gaps_truncated);
}

#[test]
fn inherited_listener_references_keep_the_registered_method() {
    let base = id(Kind::Method, "Base::handle");
    let child = id(Kind::Method, "Child::handle");
    let sibling = id(Kind::Method, "Sibling::handle");
    let overriding = id(Kind::Method, "Override::handle");
    let missing = id(Kind::Method, "Missing::handle");
    let event = id(Kind::Event, "fixture");
    let php = || Evidence {
        declarations: vec![
            Declaration {
                identity: base.clone(),
                locator: Some(site(1)),
            },
            Declaration {
                identity: overriding.clone(),
                locator: Some(site(2)),
            },
        ],
        inherited_methods: [r"\CHILD::handle", "sibling::handle"]
            .into_iter()
            .map(|receiver| InheritedMethod {
                receiver: id(Kind::Method, receiver),
                declaration: base.clone(),
            })
            .collect(),
        occurrences: vec![occurrence(
            id(Kind::Function, "drive"),
            Relation::Calls,
            30,
            vec![Target {
                identity: base.clone(),
                resolution: Resolution::Resolved,
                role: None,
                di_supported: false,
            }],
        )],
        ..Evidence::default()
    };
    let console = || Evidence {
        occurrences: [&child, &sibling, &overriding, &missing]
            .into_iter()
            .enumerate()
            .map(|(position, method)| Occurrence {
                source: event.clone(),
                relation: Relation::ListenedBy,
                targets: vec![Target {
                    identity: method.clone(),
                    resolution: Resolution::Resolved,
                    role: None,
                    di_supported: false,
                }],
                producer: Producer::EventDispatcher,
                locator: Locator::Console {
                    command: "debug:event-dispatcher".to_owned(),
                    path: format!("/fixture/{position}"),
                },
                call_arguments: Vec::new(),
                details: Details {
                    priority: Some(11),
                    position: Some(position),
                    ..Details::default()
                },
            })
            .collect(),
        ..Evidence::default()
    };
    let mut configured = Evidence::default();
    for (position, relation) in [Relation::CreatedBy, Relation::ConfiguredCall]
        .into_iter()
        .enumerate()
    {
        let mut configured_use = console().occurrences.remove(0);
        configured_use.relation = relation;
        configured_use.source = id(Kind::Service, "configured");
        configured_use.producer = Producer::Container;
        configured_use.locator = Locator::Console {
            command: "debug:container".to_owned(),
            path: format!("/definitions/configured/{position}"),
        };
        configured.occurrences.push(configured_use);
    }
    let configured_graph = Graph::new([&php(), &configured]);
    for (subject, query) in [
        (&base.name, Query::References),
        (&child.name, Query::References),
        (&String::from("service:configured"), Query::Dependencies),
    ] {
        let result = configured_graph
            .answer(query, subject, limit(10), 0, &[])
            .unwrap();
        let rows: Vec<_> = result
            .occurrences
            .iter()
            .filter(|item| {
                matches!(
                    item.relation,
                    Relation::CreatedBy | Relation::ConfiguredCall
                )
            })
            .collect();
        assert_eq!(rows.len(), 2, "{subject}");
        for row in rows {
            assert_eq!(row.targets[0].target.identity, child);
            assert_eq!(row.targets[0].declaration, Some(&site(1)));
        }
    }
    assert_eq!(
        configured_graph
            .answer(Query::Callers, &base.name, limit(10), 0, &[])
            .unwrap()
            .total,
        1
    );

    for graph in [
        Graph::new([&console(), &php()]),
        Graph::new([&php(), &console()]),
    ] {
        let references = graph
            .answer(Query::References, &base.name, limit(10), 0, &[])
            .unwrap();
        let registrations: Vec<_> = references
            .occurrences
            .iter()
            .filter(|item| item.relation == Relation::ListenedBy)
            .collect();
        assert_eq!(registrations.len(), 2);
        for (position, method) in [&child, &sibling, &overriding, &missing]
            .into_iter()
            .enumerate()
        {
            let result = graph
                .answer(Query::References, &method.name, limit(10), 0, &[])
                .unwrap();
            let [registration] = result.occurrences.as_slice() else {
                panic!("expected one registration")
            };
            assert_eq!(registration.targets[0].target.identity, *method);
            assert_eq!(
                registration.targets[0].declaration,
                [Some(site(1)), Some(site(1)), Some(site(2)), None][position].as_ref()
            );
            assert_eq!(registration.producer, Producer::EventDispatcher);
            assert_eq!(registration.details.priority, Some(11));
            assert_eq!(registration.details.position, Some(position));
            assert_eq!(
                registration.locator,
                &Locator::Console {
                    command: "debug:event-dispatcher".to_owned(),
                    path: format!("/fixture/{position}"),
                }
            );
            if let Some(inherited) = registrations.get(position) {
                assert_eq!(inherited.targets[0].target, registration.targets[0].target);
                assert_eq!(
                    inherited.targets[0].declaration,
                    registration.targets[0].declaration
                );
            }
        }
        assert_eq!(
            graph
                .answer(Query::Callers, &base.name, limit(10), 0, &[])
                .unwrap()
                .total,
            1
        );
        // A registration makes the inheriting class known, and its calls still target the base.
        let inherited = graph
            .answer(Query::Callers, &child.name, limit(10), 0, &[])
            .unwrap();
        assert_eq!((inherited.subject, inherited.total), (&base, 1));
    }

    let unregistered = Graph::new([&php()]);
    for query in [Query::Callers, Query::References] {
        for subject in [&child.name, r"\\CHILD::Handle"] {
            let answer = unregistered
                .answer(query, subject, limit(10), 0, &[])
                .unwrap();
            assert_eq!((answer.subject, answer.total), (&base, 1), "{subject}");
        }
    }
    assert!(matches!(
        unregistered.answer(Query::Callers, "Child::missing", limit(10), 0, &[]),
        Err(LookupError::Unknown)
    ));
}

#[test]
fn origins_join_exact_events_and_page_dispatches_before_attaching_registrations() {
    let listener = id(Kind::Function, "handle");
    let another = id(Kind::Function, "other");
    let alpha = id(Kind::Event, "alpha");
    let beta = id(Kind::Event, "beta");
    let later = id(Kind::Event, "later");
    let different_case = id(Kind::Event, "Alpha");
    let dispatching = id(Kind::Function, "dispatch");
    let target = |identity: &Identity| Target {
        identity: identity.clone(),
        resolution: Resolution::Resolved,
        role: None,
        di_supported: false,
    };
    let registration = |event: &Identity, callable: &Identity, position: usize| Occurrence {
        source: event.clone(),
        relation: Relation::ListenedBy,
        targets: vec![target(callable)],
        producer: Producer::EventDispatcher,
        locator: Locator::Console {
            command: "debug:event-dispatcher".to_owned(),
            path: format!("/{}/{position}", event.name),
        },
        details: Details {
            position: Some(position),
            ..Details::default()
        },
        call_arguments: vec![],
    };
    let dispatch = |start, events: &[&Identity]| {
        occurrence(
            dispatching.clone(),
            Relation::Dispatches,
            start,
            events.iter().map(|event| target(event)).collect(),
        )
    };
    let gap = |relation, possible: &[&Identity]| Gap {
        bus: None,
        reason: "test_gap",
        locator: None,
        owner: None,
        relation: Some(relation),
        target_kind: None,
        possible_targets: Some(possible.iter().map(|event| (*event).clone()).collect()),
    };
    let evidence = |php_gap: Gap, listener_gap: Gap| Evidence {
        occurrences: vec![
            registration(&alpha, &listener, 0),
            registration(&alpha, &listener, 1),
            registration(&beta, &listener, 0),
            registration(&later, &listener, 0),
            registration(&alpha, &another, 2),
            dispatch(10, &[&later]),
            dispatch(20, &[&beta, &alpha, &different_case]),
            dispatch(30, &[&different_case]),
            dispatch(40, &[]),
        ],
        coverage: [
            (Producer::Php, php_gap),
            (Producer::EventDispatcher, listener_gap),
        ]
        .into_iter()
        .map(|(producer, gap)| Coverage {
            producer,
            roots: vec![],
            counts: Default::default(),
            gaps: vec![gap],
        })
        .collect(),
        ..Evidence::default()
    };
    let graph = Graph::new([&evidence(
        gap(Relation::Dispatches, &[&later]),
        gap(Relation::ListenedBy, &[&another]),
    )]);
    let page = graph
        .answer(Query::Origins, r"\HANDLE", limit(1), 0, &[])
        .unwrap();
    assert_eq!(page.subject, &listener);
    assert_eq!(page.total, 2);
    assert_eq!(page.unresolved_count, 0);
    assert!(page.truncated);
    assert_eq!(page.incomplete_sources, [Producer::Php]);
    let [page_dispatch] = page.occurrences.as_slice() else {
        panic!("expected one grouped dispatch")
    };
    assert_eq!(page_dispatch.locator, &site(20));
    assert_eq!(
        page_dispatch
            .targets
            .iter()
            .map(|item| &item.target.identity)
            .collect::<Vec<_>>(),
        [&alpha, &beta],
    );
    assert_eq!(
        page.registrations
            .iter()
            .map(|item| (item.source, item.details.position))
            .collect::<Vec<_>>(),
        [(&alpha, Some(0)), (&alpha, Some(1)), (&beta, Some(0))],
    );
    let last = graph
        .answer(Query::Origins, &listener.name, limit(1), 1, &[])
        .unwrap();
    assert_eq!(last.occurrences[0].locator, &site(10));
    assert_eq!(last.registrations.len(), 1);
    assert_eq!(last.registrations[0].source, &later);
    let empty = graph
        .answer(Query::Origins, &listener.name, limit(1), 2, &[])
        .unwrap();
    assert_eq!(empty.total, 2);
    assert!(!empty.truncated);
    assert!(empty.occurrences.is_empty());
    assert!(empty.registrations.is_empty());

    let scoped_alpha = Identity::event("alpha", Some("other"));
    let mut cross_scope = evidence(
        gap(Relation::Dispatches, &[]),
        gap(Relation::ListenedBy, &[&another]),
    );
    cross_scope.occurrences.extend([
        registration(&scoped_alpha, &another, 0),
        dispatch(60, &[&scoped_alpha]),
    ]);
    let unresolved = cross_scope
        .occurrences
        .iter_mut()
        .find(|row| row.locator == site(40))
        .unwrap();
    unresolved.details.dispatcher = Some("other".to_owned());
    unresolved.details.separate_dispatcher = true;
    cross_scope.coverage[0].gaps[0].locator = Some(site(40));
    cross_scope.coverage[0].gaps[0].possible_targets = None;
    let scoped = Graph::new([&cross_scope]);
    let separate = scoped
        .answer(Query::Origins, &another.name, limit(1), 1, &[])
        .unwrap();
    assert_eq!(separate.total, 2);
    assert_eq!(separate.occurrences[0].locator, &site(60));
    assert_eq!(separate.registrations.len(), 1);
    assert_eq!(separate.registrations[0].source, &scoped_alpha);
    assert_eq!(
        separate.occurrences[0].targets[0].target.identity,
        scoped_alpha
    );
    assert!(separate.incomplete_sources.contains(&Producer::Php));
    let default = scoped
        .answer(Query::Origins, &listener.name, limit(1), 0, &[])
        .unwrap();
    assert_eq!(default.total, 2);
    assert!(!default.incomplete_sources.contains(&Producer::Php));

    for additional_gap in [false, true] {
        let mut scoped_gap = gap(Relation::Dispatches, &[]);
        scoped_gap.locator = Some(site(40));
        scoped_gap.owner = Some(dispatching.clone());
        scoped_gap.target_kind = Some(Kind::Event);
        scoped_gap.possible_targets = None;
        let mut input = evidence(scoped_gap, gap(Relation::ListenedBy, &[&another]));
        let separate = input.occurrences.last_mut().unwrap();
        separate.details.dispatcher = Some("other".to_owned());
        separate.details.separate_dispatcher = true;
        if additional_gap {
            let mut unresolved = dispatch(50, &[]);
            unresolved.source = dispatching.clone();
            input.occurrences.push(unresolved);
            let mut gap = input.coverage[0].gaps[0].clone();
            gap.locator = Some(site(50));
            input.coverage[0].gaps.push(gap);
        }
        let graph = Graph::new([&input]);
        let dependencies = graph
            .answer(Query::Dependencies, &dispatching.name, limit(20), 0, &[])
            .unwrap();
        assert!(dependencies.incomplete_sources.contains(&Producer::Php));
        assert_eq!(
            dependencies.unresolved_count,
            if additional_gap { 2 } else { 1 }
        );
        for (query, subject) in [
            (Query::References, "event:alpha"),
            (Query::Origins, listener.name.as_str()),
        ] {
            let answer = graph.answer(query, subject, limit(20), 0, &[]).unwrap();
            assert_eq!(
                answer.incomplete_sources.contains(&Producer::Php),
                additional_gap
            );
        }
    }

    let graph = Graph::new([&evidence(
        gap(Relation::Dispatches, &[&different_case]),
        gap(Relation::ListenedBy, &[&listener]),
    )]);
    let page = graph
        .answer(Query::Origins, &listener.name, limit(1), 0, &[])
        .unwrap();
    assert_eq!(page.incomplete_sources, [Producer::EventDispatcher]);
    for (subject, expected) in [
        ("missing", LookupError::Unknown),
        ("event:alpha", LookupError::NotCallable),
    ] {
        assert_eq!(
            graph
                .answer(Query::Origins, subject, limit(1), 0, &[])
                .err(),
            Some(expected)
        );
    }
}

#[test]
fn messenger_joins_inherited_handlers_by_message_hierarchy_and_bus() {
    let parent = id(Kind::Method, "ParentHandler::run");
    let child = id(Kind::Method, "ChildHandler::run");
    let other = id(Kind::Method, "OtherHandler::run");
    let publisher = id(Kind::Function, "publish");
    let job = id(Kind::Message, r"App\Nested\Job");
    let deepest = id(Kind::Message, r"App\Nested\*");
    let typed_job = id(Kind::Message, r"App\Nested\TypedJob");
    let typed_base = id(Kind::Message, r"App\TypedBase");
    let base = id(Kind::Message, r"App\Base");
    let namespace = id(Kind::Message, r"App\*");
    let unrelated_namespace = id(Kind::Message, r"Ap\*");
    let global = id(Kind::Message, "*");
    let event = id(Kind::Event, "event");
    let sender = id(Kind::Service, "messenger.transport.async");
    let edge = |source: &Identity, relation, start, targets: &[&Identity], bus: Option<&str>| {
        let mut edge = occurrence(
            source.clone(),
            relation,
            start,
            targets
                .iter()
                .map(|identity| Target {
                    identity: (*identity).clone(),
                    resolution: if relation == Relation::DispatchesMessage {
                        Resolution::Possible
                    } else {
                        Resolution::Resolved
                    },
                    role: None,
                    di_supported: false,
                })
                .collect(),
        );
        edge.details.bus = bus.map(str::to_owned);
        edge.producer = match relation {
            Relation::HandledBy | Relation::RoutedTo => Producer::Container,
            Relation::ListenedBy => Producer::EventDispatcher,
            _ => Producer::Php,
        };
        edge
    };
    let gap = |relation, possible_targets, bus: Option<&str>| Gap {
        reason: "test_gap",
        locator: None,
        owner: None,
        relation: Some(relation),
        target_kind: None,
        possible_targets,
        bus: bus.map(str::to_owned),
    };
    let coverage = |producer, gaps| Coverage {
        producer,
        gaps,
        roots: vec![],
        counts: Default::default(),
    };
    let mut route = edge(&job, Relation::RoutedTo, 2, &[&sender], None);
    route.details.transport = Some("async".to_owned());
    route.details.attribute_fallback = true;
    let mut registration = edge(&base, Relation::HandledBy, 3, &[&child], Some("command"));
    registration.details.handler_service = Some("handler".to_owned());
    registration.details.from_transport = Some("async".to_owned());
    let mut another_registration = edge(&job, Relation::HandledBy, 77, &[&child], Some("command"));
    another_registration.details.from_transport = Some("other".to_owned());
    let mut stamped = edge(
        &publisher,
        Relation::DispatchesMessage,
        20,
        &[&job],
        Some("command"),
    );
    stamped.details.stamps.received = StampEvidence::Present(Some("async".to_owned()));
    stamped.details.stamps.transport_names =
        StampEvidence::Present(Some(vec!["unused".to_owned()]));

    let sender_route = |source: &Identity, start| {
        let mut edge = edge(source, Relation::RoutedTo, start, &[], None);
        edge.details.transport = Some("unresolved_sender".to_owned());
        edge
    };
    let mut wrapped = edge(
        &publisher,
        Relation::DispatchesMessage,
        25,
        &[&job],
        Some("command"),
    );
    wrapped.details.dispatch_path.push(DispatchPath {
        stamps: Default::default(),
        sending: None,
        wrapper: id(Kind::Method, "Publisher::wrapper"),
        dispatch: site(20),
        dispatcher: None,
    });
    for (dispatch, override_stamp) in [
        (
            22,
            StampEvidence::Present(Some(vec![
                "unused".to_owned(),
                "missing".to_owned(),
                "unavailable".to_owned(),
            ])),
        ),
        (23, StampEvidence::Present(Some(vec![]))),
        (24, StampEvidence::Present(None)),
        (25, StampEvidence::Possible),
    ] {
        let mut path = wrapped.details.dispatch_path[0].clone();
        path.dispatch = site(dispatch);
        path.stamps.transport_names = override_stamp;
        wrapped.details.dispatch_path.push(path);
    }
    let mut unknown = edge(&publisher, Relation::DispatchesMessage, 40, &[&job], None);
    unknown.details.dispatch_path = wrapped.details.dispatch_path.clone();
    let graph = Graph::new([&Evidence {
        messenger_senders: Some(
            [
                ("unused".to_owned(), Some("override.service".to_owned())),
                ("unavailable".to_owned(), None),
            ]
            .into(),
        ),
        message_hierarchies: [
            MessageHierarchy {
                name: typed_job.name.clone(),
                ancestors: vec![typed_base.name.clone()],
                concrete: true,
                complete: true,
            },
            MessageHierarchy {
                name: job.name.clone(),
                ancestors: vec![base.name.clone()],
                concrete: true,
                complete: true,
            },
            MessageHierarchy {
                name: base.name.clone(),
                ancestors: vec![],
                concrete: false,
                complete: true,
            },
        ]
        .into(),
        declarations: vec![
            Declaration {
                identity: parent.clone(),
                locator: Some(site(1)),
            },
            Declaration {
                identity: deepest.clone(),
                locator: None,
            },
        ],
        inherited_methods: vec![InheritedMethod {
            receiver: child.clone(),
            declaration: parent.clone(),
        }],
        occurrences: vec![
            edge(&publisher, Relation::Dispatches, 10, &[&event], None),
            stamped,
            wrapped,
            edge(
                &publisher,
                Relation::DispatchesMessage,
                30,
                &[&job],
                Some("query"),
            ),
            unknown,
            edge(
                &publisher,
                Relation::DispatchesMessage,
                50,
                &[],
                Some("unrelated"),
            ),
            edge(&event, Relation::ListenedBy, 60, &[&parent], None),
            registration,
            another_registration,
            edge(&job, Relation::HandledBy, 70, &[&other], Some("query")),
            route,
            sender_route(&namespace, 71),
            sender_route(&unrelated_namespace, 72),
            sender_route(&global, 73),
            edge(
                &typed_job,
                Relation::HandledBy,
                74,
                &[&other],
                Some("query"),
            ),
            sender_route(&typed_base, 75),
            edge(&job, Relation::HandledBy, 76, &[&child], Some("command")),
        ],
        coverage: vec![
            coverage(
                Producer::Php,
                vec![gap(
                    Relation::DispatchesMessage,
                    Some(vec![id(Kind::Message, "Missing")]),
                    Some("unrelated"),
                )],
            ),
            coverage(
                Producer::Container,
                vec![
                    gap(Relation::Injects, None, None),
                    Gap {
                        owner: Some(deepest.clone()),
                        ..gap(Relation::RoutedTo, None, None)
                    },
                    Gap {
                        owner: Some(id(Kind::Message, "OtherMessage")),
                        ..gap(
                            Relation::HandledBy,
                            Some(vec![other.clone()]),
                            Some("query"),
                        )
                    },
                ],
            ),
        ],
        ..Evidence::default()
    }]);
    for (offset, location, relation) in [
        (0, 10, Relation::ListenedBy),
        (1, 20, Relation::HandledBy),
        (2, 25, Relation::HandledBy),
    ] {
        let answer = graph
            .answer(Query::Origins, &parent.name, limit(1), offset, &[])
            .unwrap();
        assert_eq!(answer.total, 3);
        assert_eq!(answer.occurrences[0].locator, &site(location));
        assert_eq!(answer.registrations.len(), [1, 2, 3][offset]);
        assert_eq!(answer.registrations[0].relation, relation);
        assert_eq!(
            answer.incomplete_sources,
            [Producer::Php, Producer::Container]
        );
    }
    let empty = graph
        .answer(Query::Origins, &parent.name, limit(1), 3, &[])
        .unwrap();
    assert!(empty.occurrences.is_empty() && empty.registrations.is_empty() && !empty.truncated);
    assert_eq!(
        empty.incomplete_sources,
        [Producer::Php, Producer::Container]
    );
    let other_origins = graph
        .answer(Query::Origins, &other.name, limit(1), 0, &[])
        .unwrap();
    assert_eq!(other_origins.occurrences[0].locator, &site(30));
    assert_eq!(
        other_origins.incomplete_sources,
        [Producer::Php, Producer::Container]
    );
    let references = graph
        .answer(Query::References, &parent.name, limit(10), 0, &[])
        .unwrap();
    let handler = references
        .occurrences
        .iter()
        .find(|edge| edge.relation == Relation::HandledBy)
        .unwrap();
    assert_eq!(handler.targets[0].target.identity, child);
    assert_eq!(handler.targets[0].declaration, Some(&site(1)));
    assert_eq!(
        serde_json::to_value(handler).unwrap()["details"]["from_transport"],
        "async"
    );
    assert!(references.incomplete_sources.is_empty());
    let incoming = graph
        .answer(
            Query::References,
            r"message:\App\Nested\Job",
            limit(10),
            0,
            &[],
        )
        .unwrap();
    assert_eq!(incoming.total, 4);
    assert_eq!(incoming.unresolved_count, 0);
    assert_eq!(
        incoming
            .occurrences
            .iter()
            .find(|fact| fact.locator == &site(20))
            .unwrap()
            .details
            .sending,
        Some(DispatchSending::SkipReceived)
    );
    let wrapper = incoming
        .occurrences
        .iter()
        .find(|fact| fact.locator == &site(25))
        .unwrap();
    assert_eq!(
        serde_json::to_value(&wrapper.details.dispatch_path[1..])
            .unwrap()
            .as_array()
            .unwrap()
            .iter()
            .map(|path| path["sending"].clone())
            .collect::<Vec<_>>(),
        [
            serde_json::json!({"override_candidates": [
                {"transport": "unused", "configured_service": "override.service"},
                {"transport": "missing"},
                {"transport": "unavailable"}
            ]}),
            serde_json::json!({"override_candidates": []}),
            serde_json::json!("override_unknown"),
            serde_json::json!("configured_routes_possible"),
        ]
    );

    for (subject, total) in [
        (r"message:App\Base", 4),
        (r"message:App\*", 4),
        ("message:*", 4),
        (r"message:Ap\*", 0),
    ] {
        let answer = graph
            .answer(Query::References, subject, limit(10), 0, &[])
            .unwrap();
        assert_eq!(answer.total, total);
    }
    assert_eq!(
        incoming
            .occurrences
            .iter()
            .filter(|site| !site.details.dispatch_path.is_empty())
            .count(),
        2
    );
    let outgoing = graph
        .answer(Query::Dependencies, &publisher.name, limit(10), 0, &[])
        .unwrap();
    assert!(
        outgoing
            .occurrences
            .iter()
            .all(|site| site.details.dispatch_path.is_empty())
    );
    assert_eq!(
        incoming.incomplete_sources,
        [Producer::Php, Producer::Container]
    );
    assert!(matches!(
        graph.answer(
            Query::References,
            r"message:App\Nested\job",
            limit(10),
            0,
            &[]
        ),
        Err(LookupError::Unknown)
    ));
    let dependencies = graph
        .answer(
            Query::Dependencies,
            r"message:App\Nested\Job",
            limit(10),
            0,
            &[],
        )
        .unwrap();
    assert_eq!(dependencies.total, 6);
    assert_eq!(dependencies.incomplete_sources, [Producer::Container]);
    assert!(
        dependencies
            .occurrences
            .iter()
            .any(|item| item.source == &namespace)
    );
    assert!(
        !dependencies
            .occurrences
            .iter()
            .any(|item| item.source == &global)
    );
    let typed_dependencies = graph
        .answer(
            Query::Dependencies,
            r"message:App\Nested\TypedJob",
            limit(10),
            0,
            &[],
        )
        .unwrap();
    assert_eq!(typed_dependencies.total, 2);
    assert!(
        typed_dependencies
            .occurrences
            .iter()
            .any(|item| item.source == &typed_base)
    );
    assert!(typed_dependencies.incomplete_sources.is_empty());
    let abstract_dependencies = graph
        .answer(Query::Dependencies, r"message:App\Base", limit(10), 0, &[])
        .unwrap();
    assert_eq!(abstract_dependencies.total, 2);
    assert!(
        abstract_dependencies
            .occurrences
            .iter()
            .any(|item| item.source == &global)
    );
    let wildcard_dependencies = graph
        .answer(Query::Dependencies, r"message:App\*", limit(10), 0, &[])
        .unwrap();
    assert_eq!(wildcard_dependencies.total, 1);
    let route = serde_json::to_value(
        dependencies
            .occurrences
            .iter()
            .find(|item| item.details.attribute_fallback)
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        route["details"],
        serde_json::json!({"transport": "async", "attribute_fallback": true})
    );
    let callers = graph
        .answer(Query::Callers, &parent.name, limit(10), 0, &[])
        .unwrap();
    assert_eq!(callers.total, 0);
}

#[test]
fn namespace_wildcard_coverage_tracks_nonconcrete_dispatches_by_bus() {
    let job = id(Kind::Message, r"Shared\Job");
    let concrete = id(Kind::Message, r"Ap\Job");
    let wildcard = id(Kind::Message, r"App\*");
    let handler = id(Kind::Method, "Handler::run");
    let other_handler = id(Kind::Method, "OtherHandler::run");
    let publisher = id(Kind::Function, "publish");
    let edge = |source: &Identity, relation, start, target: &Identity, bus: &str| {
        let mut item = occurrence(
            source.clone(),
            relation,
            start,
            vec![Target {
                identity: target.clone(),
                resolution: Resolution::Resolved,
                role: None,
                di_supported: false,
            }],
        );
        item.details.bus = Some(bus.to_owned());
        if relation == Relation::HandledBy {
            item.producer = Producer::Container;
        }
        item
    };
    let graph = Graph::new([&Evidence {
        message_hierarchies: [
            MessageHierarchy {
                name: job.name.clone(),
                ancestors: vec![],
                concrete: false,
                complete: true,
            },
            MessageHierarchy {
                name: concrete.name.clone(),
                ancestors: vec![],
                concrete: true,
                complete: true,
            },
        ]
        .into(),
        occurrences: vec![
            edge(&publisher, Relation::DispatchesMessage, 10, &job, "command"),
            edge(
                &publisher,
                Relation::DispatchesMessage,
                20,
                &concrete,
                "query",
            ),
            edge(&wildcard, Relation::HandledBy, 30, &handler, "command"),
            edge(&wildcard, Relation::HandledBy, 40, &other_handler, "query"),
            edge(
                &id(Kind::Message, "*"),
                Relation::HandledBy,
                50,
                &handler,
                "global",
            ),
        ],
        ..Evidence::default()
    }]);

    for (query, subject, incomplete_sources) in [
        (Query::References, r"message:App\*", &[Producer::Php][..]),
        (Query::Origins, &handler.name, &[Producer::Php][..]),
        (Query::Origins, &other_handler.name, &[][..]),
    ] {
        let answer = graph.answer(query, subject, limit(10), 0, &[]).unwrap();
        assert_eq!(answer.total, 0);
        assert!(answer.registrations.is_empty());
        assert_eq!(answer.incomplete_sources, incomplete_sources, "{subject}");
    }
    let global = graph
        .answer(Query::References, "message:*", limit(10), 0, &[])
        .unwrap();
    assert_eq!(global.total, 2);
    assert!(global.incomplete_sources.is_empty());
}
