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

/// The relations that each incomplete source can miss. None stands for any relation.
fn incomplete(answer: &Answer<'_>) -> Vec<(Producer, Option<Vec<Relation>>)> {
    answer
        .incomplete_sources
        .iter()
        .map(|incomplete| {
            let relations = (!incomplete.any_relation).then(|| incomplete.relations.clone());
            (incomplete.source, relations)
        })
        .collect()
}

/// A filter that restricts usages to the calls with this first argument.
fn first_argument(value: &str) -> [(usize, String); 1] {
    [(0, value.to_owned())]
}

fn relations(answer: &Answer<'_>) -> Vec<(Relation, usize)> {
    answer
        .relations
        .iter()
        .map(|group| (group.relation, group.count))
        .collect()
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

    let usages = graph
        .answer(Query::Usages, r"\example::Run", limit(1), 0, &[])
        .unwrap();
    assert_eq!(usages.subject, &method);
    assert_eq!((usages.total, usages.truncated), (3, true));
    let site_match = &usages.occurrences[0];
    assert_eq!(site_match.locator, &site(20));
    assert_eq!(site_match.resolution, "possible");
    assert_eq!(site_match.targets.len(), 1);
    assert_eq!(site_match.targets[0].declaration, Some(&site(1)));
    assert_eq!(site_match.targets[0].target.role, Some(Role::Declared));
    assert_eq!(usages.unresolved_count, 0);
    let filtered = |pairs: &[(usize, &str)]| {
        let filters = pairs
            .iter()
            .map(|&(index, value)| (index, value.into()))
            .collect::<Vec<_>>();
        graph
            .answer(Query::Usages, &method.name, limit(1), 0, &filters)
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
    let usages = graph
        .answer(Query::Usages, "example::run", limit(10), 0, &[])
        .unwrap();
    assert_eq!(
        relations(&usages),
        [(Relation::Calls, 2), (Relation::References, 1)]
    );
    assert!(
        usages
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
    match graph.answer(Query::Usages, "shared", limit(1), 0, &[]) {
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
            .answer(Query::Usages, subject, limit(1), 0, &[])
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

    let filter = first_argument("value");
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
        for (query, filters, subject, incomplete) in [
            (Query::Dependencies, &[][..], "service:product", true),
            (Query::Dependencies, &[][..], "service:another", false),
            (Query::Usages, &[][..], "service:product", false),
            (Query::Usages, &[][..], "Maker::create", method_incomplete),
            (Query::Usages, &[][..], "build", function_incomplete),
            (Query::Usages, &filter, "Maker::create", false),
        ] {
            let answer = graph.answer(query, subject, limit(1), 0, filters).unwrap();
            let expected = incomplete.then(|| (Producer::Container, Some(vec![relation])));
            assert_eq!(
                self::incomplete(&answer),
                Vec::from_iter(expected),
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
    let mut evidence = Evidence {
        declarations,
        coverage: vec![Coverage {
            producer: Producer::EventDispatcher,
            roots: vec![],
            counts: Default::default(),
            gaps,
        }],
        ..Evidence::default()
    };
    let graph = Graph::new([&evidence]);

    let filter = first_argument("value");
    // A hidden registration of a listener hides the dispatches joined through it too.
    let joined = [Relation::ListenedBy, Relation::Dispatches];
    for (filters, subject, incomplete) in [
        (&[][..], "event:event.with_gap", &joined[..1]),
        (&[], "event:event.empty", &[]),
        (&[], "Listener::handle", &joined),
        (&filter, "Listener::handle", &[]),
    ] {
        let answer = graph
            .answer(Query::Usages, subject, limit(1), 0, filters)
            .unwrap();
        assert_eq!(answer.total, 0);
        assert_eq!(answer.unresolved_count, 0);
        assert!(answer.relations.is_empty());
        let expected = (!incomplete.is_empty())
            .then(|| (Producer::EventDispatcher, Some(incomplete.to_vec())));
        assert_eq!(self::incomplete(&answer), Vec::from_iter(expected));
    }

    let diagnostics = graph.diagnostics();
    assert_eq!(diagnostics.coverage[0].gap_count, 51);
    assert!(diagnostics.coverage[0].gaps_truncated);

    let php_gap = |relation| Gap {
        bus: None,
        reason: "php_problem",
        locator: None,
        owner: None,
        relation,
        target_kind: None,
        possible_targets: None,
    };
    evidence.coverage.push(Coverage {
        producer: Producer::Php,
        roots: vec![],
        counts: Default::default(),
        gaps: vec![php_gap(Some(Relation::Calls)), php_gap(None)],
    });
    let graph = Graph::new([&evidence]);
    for (filters, expected) in [
        (
            &[][..],
            serde_json::json!([
                {"source": "php", "any_relation": true},
                {"source": "event_dispatcher", "relations": ["listened_by", "dispatches"]},
            ]),
        ),
        (
            &filter,
            serde_json::json!([{"source": "php", "relations": ["calls"]}]),
        ),
    ] {
        let answer = graph
            .answer(Query::Usages, "Listener::handle", limit(1), 0, filters)
            .unwrap();
        assert_eq!(
            serde_json::to_value(&answer.incomplete_sources).unwrap(),
            expected
        );
    }
}

#[test]
fn inherited_callables_keep_the_registered_method_and_have_the_calls_of_the_declaration() {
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
        occurrences: vec![Occurrence {
            call_arguments: vec![Some("value".to_owned())],
            ..occurrence(
                id(Kind::Function, "drive"),
                Relation::Calls,
                30,
                vec![Target {
                    identity: base.clone(),
                    resolution: Resolution::Resolved,
                    role: None,
                    di_supported: false,
                }],
            )
        }],
        coverage: vec![Coverage {
            producer: Producer::Php,
            roots: vec![],
            counts: Default::default(),
            gaps: vec![Gap {
                bus: None,
                reason: "test_gap",
                locator: None,
                owner: None,
                relation: Some(Relation::Calls),
                target_kind: Some(Kind::Method),
                possible_targets: Some(vec![base.clone()]),
            }],
        }],
        ..Evidence::default()
    };
    // PHP names the declaration, also when the configuration names the inheriting class.
    let assert_calls_of_the_declaration = |graph: &Graph, subject: &Identity| {
        let filter = first_argument("value");
        for (filters, expected) in [(&[][..], subject), (&filter, &base)] {
            let answer = graph
                .answer(Query::Usages, &subject.name, limit(10), 0, filters)
                .unwrap();
            assert_eq!(answer.subject, expected);
            assert_eq!(answer.filtered, !filters.is_empty());
            assert_eq!(answer.relations[0].relation, Relation::Calls);
            assert_eq!(answer.relations[0].count, 1);
            let call = &answer.occurrences[0];
            assert_eq!(
                (call.locator, &call.targets[0].target.identity),
                (&site(30), &base)
            );
            assert_eq!(
                incomplete(&answer),
                [(Producer::Php, Some(vec![Relation::Calls]))]
            );
        }
        let other = first_argument("other");
        let answer = graph.answer(Query::Usages, &subject.name, limit(10), 0, &other);
        assert_eq!(answer.unwrap().total, 0);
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
        (&base.name, Query::Usages),
        (&child.name, Query::Usages),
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
    assert_calls_of_the_declaration(&configured_graph, &base);
    assert_calls_of_the_declaration(&configured_graph, &child);

    for graph in [
        Graph::new([&console(), &php()]),
        Graph::new([&php(), &console()]),
    ] {
        let references = graph
            .answer(Query::Usages, &base.name, limit(10), 0, &[])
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
                .answer(Query::Usages, &method.name, limit(10), 0, &[])
                .unwrap();
            let [calls @ .., registration] = result.occurrences.as_slice() else {
                panic!("expected a registration")
            };
            assert_eq!(calls.len(), if position < 2 { 1 } else { 0 });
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
        assert_calls_of_the_declaration(&graph, &base);
        assert_calls_of_the_declaration(&graph, &child);
    }

    let unregistered = Graph::new([&php()]);
    let filter = first_argument("value");
    for filters in [&[][..], &filter] {
        for subject in [&child.name, r"\\CHILD::Handle"] {
            let answer = unregistered
                .answer(Query::Usages, subject, limit(10), 0, filters)
                .unwrap();
            assert_eq!((answer.subject, answer.total), (&base, 1), "{subject}");
        }
    }
    assert!(matches!(
        unregistered.answer(Query::Usages, "Child::missing", limit(10), 0, &[]),
        Err(LookupError::Unknown)
    ));
}

#[test]
fn usages_of_a_listener_page_its_registrations_before_the_joined_dispatches() {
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
    let answer = |offset| {
        graph
            .answer(Query::Usages, r"\HANDLE", limit(5), offset, &[])
            .unwrap()
    };
    let (page, last, empty) = (answer(0), answer(5), answer(6));
    for (answer, truncated, shown) in [(&page, true, 5), (&last, false, 1), (&empty, false, 0)] {
        assert_eq!(answer.subject, &listener);
        assert_eq!((answer.total, answer.unresolved_count), (6, 0));
        assert_eq!(
            relations(answer),
            [(Relation::ListenedBy, 4), (Relation::Dispatches, 2)]
        );
        assert_eq!(
            incomplete(answer),
            [(Producer::Php, Some(vec![Relation::Dispatches]))]
        );
        assert_eq!(
            (answer.truncated, answer.occurrences.len()),
            (truncated, shown)
        );
    }
    let (registrations, dispatches) = page.occurrences.split_at(4);
    assert_eq!(
        registrations
            .iter()
            .map(|item| (item.source, item.details.position))
            .collect::<Vec<_>>(),
        [
            (&alpha, Some(0)),
            (&alpha, Some(1)),
            (&beta, Some(0)),
            (&later, Some(0))
        ],
    );
    assert_eq!(dispatches[0].locator, &site(20));
    assert_eq!(
        dispatches[0]
            .targets
            .iter()
            .map(|item| &item.target.identity)
            .collect::<Vec<_>>(),
        [&alpha, &beta],
    );
    assert_eq!(last.occurrences[0].locator, &site(10));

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
        .answer(Query::Usages, &another.name, limit(10), 0, &[])
        .unwrap();
    assert_eq!(
        relations(&separate),
        [(Relation::ListenedBy, 2), (Relation::Dispatches, 2)]
    );
    assert_eq!(separate.occurrences[1].source, &scoped_alpha);
    assert_eq!(separate.occurrences[3].locator, &site(60));
    assert_eq!(
        separate.occurrences[3].targets[0].target.identity,
        scoped_alpha
    );
    assert_eq!(
        incomplete(&separate),
        [
            (Producer::Php, Some(vec![Relation::Dispatches])),
            (
                Producer::EventDispatcher,
                Some(vec![Relation::ListenedBy, Relation::Dispatches])
            ),
        ]
    );
    let default = scoped
        .answer(Query::Usages, &listener.name, limit(1), 0, &[])
        .unwrap();
    assert_eq!(default.total, 6);
    assert!(incomplete(&default).is_empty());

    for additional_gap in [false, true] {
        let mut scoped_gap = gap(Relation::Dispatches, &[]);
        scoped_gap.locator = Some(site(40));
        scoped_gap.owner = Some(dispatching.clone());
        scoped_gap.target_kind = Some(Kind::Event);
        scoped_gap.possible_targets = None;
        let mut input = evidence(scoped_gap, gap(Relation::ListenedBy, &[&another]));
        input.coverage[1].gaps[0].owner = Some(beta.clone());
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
        assert_eq!(
            incomplete(&dependencies),
            [(Producer::Php, Some(vec![Relation::Dispatches]))]
        );
        assert_eq!(
            dependencies.unresolved_count,
            if additional_gap { 2 } else { 1 }
        );
        // The listeners are complete, and only the dispatches can be missing.
        for (subject, listeners, dispatches) in
            [("event:alpha", 3, 1), (listener.name.as_str(), 4, 2)]
        {
            let answer = graph
                .answer(Query::Usages, subject, limit(20), 0, &[])
                .unwrap();
            assert_eq!(
                relations(&answer),
                [
                    (Relation::ListenedBy, listeners),
                    (Relation::Dispatches, dispatches)
                ]
            );
            let expected =
                additional_gap.then(|| (Producer::Php, Some(vec![Relation::Dispatches])));
            assert_eq!(incomplete(&answer), Vec::from_iter(expected));
        }
    }

    let graph = Graph::new([&evidence(
        gap(Relation::Dispatches, &[&different_case]),
        gap(Relation::ListenedBy, &[&listener]),
    )]);
    let page = graph
        .answer(Query::Usages, &listener.name, limit(1), 0, &[])
        .unwrap();
    assert_eq!(
        incomplete(&page),
        [(
            Producer::EventDispatcher,
            Some(vec![Relation::ListenedBy, Relation::Dispatches])
        )]
    );
    let filter = first_argument("value");
    for (subject, expected) in [
        ("missing", LookupError::Unknown),
        ("event:alpha", LookupError::NotCallable),
    ] {
        assert_eq!(
            graph
                .answer(Query::Usages, subject, limit(1), 0, &filter)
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
    let usages = graph
        .answer(Query::Usages, &parent.name, limit(10), 0, &[])
        .unwrap();
    assert_eq!(
        relations(&usages),
        [
            (Relation::ListenedBy, 1),
            (Relation::HandledBy, 3),
            (Relation::Dispatches, 1),
            (Relation::DispatchesMessage, 2),
        ]
    );
    assert_eq!(
        usages
            .occurrences
            .iter()
            .map(|item| item.locator.clone())
            .collect::<Vec<_>>(),
        [60, 3, 76, 77, 10, 20, 25].map(site)
    );
    // One dispatch has an unknown bus, and one path of another names an unavailable sender.
    let dispatch_gap = || Some(vec![Relation::DispatchesMessage]);
    assert_eq!(
        incomplete(&usages),
        [
            (Producer::Php, dispatch_gap()),
            (Producer::Container, dispatch_gap())
        ]
    );
    let other_usages = graph
        .answer(Query::Usages, &other.name, limit(10), 0, &[])
        .unwrap();
    assert_eq!(
        relations(&other_usages),
        [(Relation::HandledBy, 2), (Relation::DispatchesMessage, 1)]
    );
    assert_eq!(other_usages.occurrences[2].locator, &site(30));
    assert_eq!(
        incomplete(&other_usages),
        [
            (Producer::Php, dispatch_gap()),
            (
                Producer::Container,
                Some(vec![Relation::HandledBy, Relation::DispatchesMessage])
            )
        ]
    );
    let handler = usages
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
    let incoming = graph
        .answer(Query::Usages, r"message:\App\Nested\Job", limit(10), 0, &[])
        .unwrap();
    assert_eq!(
        relations(&incoming),
        [
            (Relation::HandledBy, 4),
            (Relation::RoutedTo, 2),
            (Relation::DispatchesMessage, 4),
        ]
    );
    // The service of one route is unknown.
    assert_eq!(incoming.unresolved_count, 1);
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
            .answer(Query::Usages, subject, limit(10), 0, &[])
            .unwrap();
        let dispatches = relations(&answer)
            .into_iter()
            .find(|(relation, _)| *relation == Relation::DispatchesMessage);
        assert_eq!(dispatches.map_or(0, |(_, count)| count), total);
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
        incomplete(&incoming),
        [
            (Producer::Php, dispatch_gap()),
            (
                Producer::Container,
                Some(vec![Relation::RoutedTo, Relation::DispatchesMessage])
            )
        ]
    );
    assert!(matches!(
        graph.answer(Query::Usages, r"message:App\Nested\job", limit(10), 0, &[]),
        Err(LookupError::Unknown)
    ));
    let has_source = |answer: &Answer<'_>, source| {
        let mut occurrences = answer.occurrences.iter();
        occurrences.any(|item| item.source == source)
    };
    assert!(has_source(&incoming, &namespace));
    assert!(!has_source(&incoming, &global));
    let configuration = |subject| {
        let answer = graph
            .answer(Query::Usages, subject, limit(10), 0, &[])
            .unwrap();
        let mut relations = relations(&answer);
        relations.retain(|(relation, _)| *relation != Relation::DispatchesMessage);
        (answer, relations)
    };
    let (typed, relations) = configuration(r"message:App\Nested\TypedJob");
    assert_eq!(
        relations,
        [(Relation::HandledBy, 1), (Relation::RoutedTo, 1)]
    );
    assert!(has_source(&typed, &typed_base));
    assert_eq!(incomplete(&typed), [(Producer::Php, dispatch_gap())]);
    let (nonconcrete, relations) = configuration(r"message:App\Base");
    assert_eq!(
        relations,
        [(Relation::HandledBy, 1), (Relation::RoutedTo, 1)]
    );
    assert!(has_source(&nonconcrete, &global));
    let (_, relations) = configuration(r"message:App\*");
    assert_eq!(relations, [(Relation::RoutedTo, 1)]);
    let route = serde_json::to_value(
        incoming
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

    let dispatch_gap = || vec![(Producer::Php, Some(vec![Relation::DispatchesMessage]))];
    for (subject, expected, gaps) in [
        (
            r"message:App\*",
            &[(Relation::HandledBy, 2)][..],
            dispatch_gap(),
        ),
        (&handler.name, &[(Relation::HandledBy, 2)], dispatch_gap()),
        (&other_handler.name, &[(Relation::HandledBy, 1)], vec![]),
        (
            "message:*",
            &[(Relation::HandledBy, 1), (Relation::DispatchesMessage, 2)],
            vec![],
        ),
    ] {
        let answer = graph
            .answer(Query::Usages, subject, limit(10), 0, &[])
            .unwrap();
        assert_eq!(relations(&answer), expected, "{subject}");
        assert_eq!(incomplete(&answer), gaps, "{subject}");
    }
}
