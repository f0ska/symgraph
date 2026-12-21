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
        },
        Target {
            identity: id(Kind::Method, "EXAMPLE::RUN"),
            resolution: Resolution::Resolved,
            role: Some(Role::Declared),
        },
    ];
    let mut other = targets.clone();
    other[0].identity = id(Kind::Method, "Alpha::run");
    let mut first = occurrence(source.clone(), Relation::Calls, 20, targets.clone());
    first.call_arguments = vec![Some("record".into()), Some("before".into())];
    let mut second = occurrence(source.clone(), Relation::Calls, 30, other);
    second.call_arguments = vec![Some("Record".into()), Some("after".into()), None];
    let graph = Graph::new([Evidence {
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
        id(Kind::Event, "Example"),
    ]
    .into_iter()
    .map(|identity| Declaration {
        identity,
        locator: None,
    })
    .collect();
    let graph = Graph::new([Evidence {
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
    for (subject, kind) in [
        ("service:Example", Kind::Service),
        ("event:Example", Kind::Event),
    ] {
        let answer = graph
            .answer(Query::Dependencies, subject, limit(1), 0, &[])
            .unwrap();
        assert_eq!(answer.subject.kind, kind);
        assert_eq!(answer.total, 0);
        assert!(answer.occurrences.is_empty());
        assert!(!answer.truncated);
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
        reason: "z_problem",
        locator: None,
        owner: Some(event),
        relation: Some(Relation::ListenedBy),
        target_kind: None,
        possible_targets: None,
    });
    let graph = Graph::new([Evidence {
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
    for graph in [
        Graph::new([console(), php()]),
        Graph::new([php(), console()]),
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
        assert_eq!(
            graph
                .answer(Query::Callers, &child.name, limit(10), 0, &[])
                .unwrap()
                .total,
            0
        );
    }
}
