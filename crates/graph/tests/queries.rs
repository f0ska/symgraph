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
    let mut reversed = targets.clone();
    reversed.reverse();
    let graph = Graph::new([Evidence {
        declarations: vec![Declaration {
            identity: method.clone(),
            locator: Some(site(1)),
        }],
        occurrences: vec![
            occurrence(source.clone(), Relation::Calls, 30, reversed),
            occurrence(source.clone(), Relation::Calls, 20, targets.clone()),
            occurrence(source.clone(), Relation::References, 40, targets),
            occurrence(source, Relation::Calls, 50, vec![]),
        ],
        ..Evidence::default()
    }]);

    let callers = graph
        .answer(Query::Callers, r"\example::Run", limit(1))
        .unwrap();
    assert_eq!(callers.subject, &method);
    assert_eq!((callers.total, callers.truncated), (2, true));
    let site_match = &callers.occurrences[0];
    assert_eq!(site_match.locator, &site(20));
    assert_eq!(site_match.targets.len(), 2);
    assert_eq!(site_match.targets[1].declaration, Some(&site(1)));
    assert_eq!(
        graph
            .answer(Query::References, "example::run", limit(10))
            .unwrap()
            .total,
        3
    );

    let outgoing = graph
        .answer(Query::Dependencies, "drive", limit(10))
        .unwrap();
    assert_eq!(outgoing.unresolved_count, 1);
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
    match graph.answer(Query::References, "shared", limit(1)) {
        Err(LookupError::Ambiguous(candidates)) => assert_eq!(candidates.len(), 2),
        _ => panic!("expected ambiguous name"),
    }
    assert!(matches!(
        graph.answer(Query::Dependencies, "service:example", limit(1)),
        Err(LookupError::Unknown)
    ));
    for (subject, kind) in [
        ("service:Example", Kind::Service),
        ("event:Example", Kind::Event),
    ] {
        let answer = graph
            .answer(Query::Dependencies, subject, limit(1))
            .unwrap();
        assert_eq!(answer.subject.kind, kind);
        assert_eq!(answer.total, 0);
        assert!(answer.occurrences.is_empty());
        assert!(!answer.truncated);
    }
}
