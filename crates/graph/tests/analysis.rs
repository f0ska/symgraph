use serde_json::json;
use symgraph_graph::*;

fn analyze_evidence(
    evidence: &[Evidence],
    routes: Result<std::collections::BTreeSet<String>, SourceFailure>,
    php_version: String,
) -> Report {
    analyze(evidence, &Graph::new(evidence), routes, php_version)
}

fn site(line: u32) -> Locator {
    Locator::Php {
        path: "src/Example.php".into(),
        start: line * 10,
        end: line * 10 + 1,
        line,
    }
}

fn reference(line: u32, name: Result<&str, &'static str>) -> RouteReference {
    RouteReference {
        name: name.map(str::to_owned),
        source: Identity::new(Kind::Method, "Example::run"),
        locator: site(line),
        routers: Default::default(),
    }
}

fn issue(line: u32, code: &'static str, message: &str) -> MagoIssue {
    MagoIssue {
        locator: site(line),
        code,
        message: message.to_owned(),
        source: Identity::new(Kind::Method, "Example::run"),
    }
}

fn php_use(relation: Relation, source: Identity, target: Identity, line: u32) -> Occurrence {
    Occurrence {
        relation,
        targets: vec![Target {
            identity: target,
            resolution: Resolution::Resolved,
            role: None,
            di_supported: false,
        }],
        source,
        locator: site(line),
        producer: Producer::Php,
        details: Default::default(),
        call_arguments: Vec::new(),
    }
}

fn evidence() -> [Evidence; 2] {
    let php = Evidence {
        route_references: vec![
            reference(9, Ok("missing")),
            reference(3, Ok("missing")),
            reference(2, Ok("home")),
            reference(4, Err("route_name_unknown")),
        ],
        application_gaps: vec![Gap {
            reason: "php_parse_error",
            locator: Some(site(1)),
            owner: None,
            relation: None,
            target_kind: None,
            possible_targets: None,
            bus: None,
        }],
        ..Evidence::default()
    };
    let twig = Evidence {
        route_references: vec![RouteReference {
            name: Ok("missing".to_owned()),
            source: Identity::new(Kind::File, "templates/a.html.twig"),
            locator: Locator::Twig {
                path: "templates/a.html.twig".into(),
                line: 1,
            },
            routers: Default::default(),
        }],
        route_gaps: vec![Gap {
            reason: "twig_export_unavailable",
            locator: None,
            owner: None,
            relation: None,
            target_kind: None,
            possible_targets: None,
            bus: None,
        }],
        ..Evidence::default()
    };
    [php, twig]
}

#[test]
fn report_separates_findings_from_undecided_entries() {
    let mut evidence = evidence();
    evidence[0].application_files = ["src/Example.php".to_owned()].into();
    evidence[0].development_files = 2;
    evidence[0].development_gaps = evidence[0].application_gaps.clone();
    evidence[0].deprecations = [
        issue(
            6,
            "deprecated-method",
            "Call to deprecated method: `Api::old`.",
        ),
        issue(
            5,
            "deprecated-method",
            "Call to deprecated method: `Api::older`.",
        ),
        issue(
            5,
            "deprecated-method",
            "Call to deprecated method: `Api::old`.",
        ),
        issue(
            5,
            "deprecated-method",
            "Call to deprecated method: `Api::old`.",
        ),
    ]
    .into();
    let property = |line, name: &str, rejections| MappedProperty {
        locator: site(line),
        property: Identity::new(Kind::Property, format!("App\\Order::${name}")),
        class: Identity::new(Kind::Class, "App\\Order"),
        rejections,
    };
    let getter = |line, name: &str| NullRejection::Getter {
        method: Identity::new(Kind::Method, name),
        locator: site(line),
    };
    evidence[0].mapped_properties = [
        property(20, "accepted", Ok(vec![])),
        property(21, "typed", Ok(vec![NullRejection::Property])),
        property(
            22,
            "read",
            Ok(vec![
                getter(31, "App\\Child::read"),
                getter(30, "App\\Order::getRead"),
            ]),
        ),
        property(23, "hooked", Err("property_hook")),
    ]
    .into();
    evidence[0].certain_errors = [
        issue(41, "too-few-arguments", "Too few arguments."),
        issue(40, "null-argument", "The argument is `null`."),
    ]
    .into();
    evidence[0].undecided_errors = [Undecided {
        reason: "class_declaration_unread",
        locator: Some(site(42)),
        source: Some(Identity::new(Kind::Method, "Example::run")),
    }]
    .into();
    let caller = Identity::new(Kind::Method, "Example::caller");
    for target in ["Example::run", "App\\Order::getRead"] {
        evidence[0].occurrences.push(php_use(
            Relation::Calls,
            caller.clone(),
            Identity::new(Kind::Method, target),
            51,
        ));
    }
    let report = analyze_evidence(&evidence, Ok(["home".to_owned()].into()), "8.6.0".into());
    assert_eq!(
        report
            .suggestions
            .iter()
            .map(|entry| (entry.check, entry.reason, entry.count))
            .collect::<Vec<_>>(),
        [
            (Some("deprecations"), "deprecated-method", 1),
            (Some("entity_nullability"), "getter_rejects_null", 1),
            (Some("certain_errors"), "null-argument", 1),
            (Some("certain_errors"), "too-few-arguments", 1),
        ],
    );
    let finding = |line: u32| {
        json!({
            "check": "routes",
            "reason": "route_not_loaded",
            "level": "confirmed",
            "subject": {"kind": "route", "name": "missing"},
            "source": {"kind": "method", "name": "Example::run"},
            "locator": {"kind": "php", "path": "src/Example.php", "start": line * 10, "end": line * 10 + 1, "line": line},
        })
    };
    let deprecated = |line: u32, method: &str| {
        json!({
            "check": "deprecations",
            "reason": "deprecated-method",
            "level": "deprecated",
            "message": format!("Call to deprecated method: `Api::{method}`."),
            "source": {"kind": "method", "name": "Example::run"},
            "locator": site(line),
        })
    };
    let certain = |line: u32, reason: &str, message: &str| {
        json!({
            "check": "certain_errors",
            "reason": reason,
            "level": "confirmed",
            "message": message,
            "source": {"kind": "method", "name": "Example::run"},
            "locator": site(line),
        })
    };
    let rejected = |line: u32, reason: &str, property: &str, kind: &str, source: &str| {
        json!({
            "check": "entity_nullability",
            "reason": reason,
            "level": "possible",
            "doubt": "null_rows_not_checked",
            "subject": {"kind": "property", "name": format!("App\\Order::${property}")},
            "source": {"kind": kind, "name": source},
            "locator": site(line),
        })
    };
    assert_eq!(
        serde_json::to_value(&report).unwrap(),
        json!({
            "environment": "dev",
            "php_version": "8.6.0",
            "findings": [finding(3), finding(9), {
                "check": "routes",
                "reason": "route_not_loaded",
                "level": "confirmed",
                "subject": {"kind": "route", "name": "missing"},
                "source": {"kind": "file", "name": "templates/a.html.twig"},
                "locator": {"kind": "twig", "path": "templates/a.html.twig", "line": 1},
            },
            deprecated(5, "old"), deprecated(5, "older"), deprecated(6, "old"),
            rejected(21, "property_rejects_null", "typed", "class", "App\\Order"),
            rejected(30, "getter_rejects_null", "read", "method", "App\\Order::getRead"),
            rejected(31, "getter_rejects_null", "read", "method", "App\\Child::read"),
            certain(40, "null-argument", "The argument is `null`."),
            certain(41, "too-few-arguments", "Too few arguments.")],
            "total": {"confirmed": 5, "possible": 3, "deprecated": 3},
            "checks": [{
                "check": "routes",
                "status": "complete",
                "examined": 4,
                "undecided": [
                    {"reason": "php_parse_error", "count": 1},
                    {"reason": "route_name_unknown", "count": 1},
                    {"reason": "twig_export_unavailable", "count": 1},
                ],
            }, {
                "check": "workflows",
                "status": "complete",
                "examined": 0,
                "undecided": [{"reason": "php_parse_error", "count": 1}],
            }, {
                "check": "event_classes",
                "status": "complete",
                "examined": 0,
                "undecided": [{"reason": "php_parse_error", "count": 1}],
            }, {
                "check": "deprecations",
                "status": "complete",
                "examined": 3,
                "undecided": [{"reason": "php_parse_error", "count": 2}],
            }, {
                "check": "entity_nullability",
                "status": "complete",
                "examined": 3,
                "undecided": [
                    {"reason": "php_parse_error", "count": 1},
                    {"reason": "property_hook", "count": 1},
                ],
            }, {
                "check": "certain_errors",
                "status": "complete",
                "examined": 1,
                "undecided": [
                    {"reason": "class_declaration_unread", "count": 1},
                    {"reason": "php_parse_error", "count": 1},
                ],
            }, {
                "check": "templates",
                "status": "complete",
                "examined": 0,
                "undecided": [
                    {"reason": "php_parse_error", "count": 2},
                    {"reason": "twig_export_unavailable", "count": 1},
                ],
            }],
            "undecided_templates": [],
        })
    );
}

#[test]
fn the_router_of_the_container_decides_whether_a_missing_route_is_certain() {
    let class = |name: &str| Identity::new(Kind::Class, name);
    let service = |name: &str| Identity::new(Kind::Service, name);
    let link = |source: Identity, relation: Relation, target: Option<Identity>| Occurrence {
        relation,
        targets: target
            .into_iter()
            .map(|identity| Target {
                identity,
                resolution: Resolution::Resolved,
                role: None,
                di_supported: false,
            })
            .collect(),
        source,
        locator: console("/router"),
        producer: Producer::Container,
        details: Details::default(),
        call_arguments: Vec::new(),
    };
    let certain = (Level::Confirmed, None);
    let possible = (Level::Possible, Some("route_method_may_be_overridden"));
    let service_of = |name: &str| RouterSource::Service(name.to_owned());
    let stock = Some(Some("Stock\\Router"));
    let own = Some(Some("App\\Prefixed"));
    for (source, router, has_own, expected) in [
        (service_of("RouterInterface"), stock, true, certain),
        (service_of("RouterInterface"), own, true, possible),
        (service_of("router"), own, true, possible),
        (service_of("router"), Some(None), true, possible),
        (service_of("router"), None, true, possible),
        (service_of("router"), None, false, certain),
        (RouterSource::Descendant, stock, true, possible),
    ] {
        let evidence = Evidence {
            route_references: vec![RouteReference {
                routers: [source].into(),
                ..reference(1, Ok("missing"))
            }],
            routers: Routers {
                stock: [class("Stock\\Router")].into(),
                has_own,
            },
            occurrences: router
                .into_iter()
                .flat_map(|name| {
                    [
                        link(
                            service("RouterInterface"),
                            Relation::Aliases,
                            Some(service("router")),
                        ),
                        link(
                            service("router"),
                            Relation::Aliases,
                            Some(service("router.default")),
                        ),
                        link(
                            service("router.default"),
                            Relation::InstanceOf,
                            name.map(class),
                        ),
                    ]
                })
                .collect(),
            ..Evidence::default()
        };
        let report = analyze_evidence(&[evidence], Ok(["home".to_owned()].into()), "8.6.0".into());
        let [finding] = report.findings.as_slice() else {
            panic!("one finding expected")
        };
        assert_eq!((finding.level, finding.doubt), expected, "{router:?}");
    }
}

#[test]
fn failed_route_export_leaves_only_undecided_evidence() {
    let mut evidence = evidence();
    evidence[0]
        .route_references
        .extend((10..70).map(|line| reference(line, Err("receiver_unresolved"))));
    let report = analyze_evidence(
        &evidence,
        Err(SourceFailure {
            producer: Producer::Router,
            reason: "Console command failed".into(),
        }),
        "8.6.0".into(),
    );
    assert!(report.findings.is_empty());
    let check = &report.checks[0];
    assert_eq!((check.status, check.examined), (Status::Unavailable, 0));
    assert_eq!(
        check
            .undecided
            .iter()
            .map(|entry| (entry.reason, entry.count))
            .collect::<Vec<_>>(),
        [
            ("php_parse_error", 1),
            ("receiver_unresolved", 60),
            ("route_name_unknown", 1),
            ("twig_export_unavailable", 1),
        ]
    );
    let diagnostics = &report.diagnostics.checks[0];
    assert_eq!(
        check.unavailable.as_ref().unwrap().reason,
        "Console command failed"
    );
    assert_eq!(
        (diagnostics.undecided.len(), diagnostics.undecided_count),
        (50, 63)
    );
    assert!(diagnostics.undecided_truncated);
}

fn console(path: &str) -> Locator {
    Locator::Console {
        command: "debug:event-dispatcher".into(),
        path: path.into(),
    }
}

fn listeners(registrations: &[(Identity, Option<Identity>)]) -> Vec<Occurrence> {
    registrations
        .iter()
        .enumerate()
        .map(|(position, (event, callable))| Occurrence {
            relation: Relation::ListenedBy,
            targets: callable
                .iter()
                .map(|identity| Target {
                    identity: identity.clone(),
                    resolution: Resolution::Resolved,
                    role: None,
                    di_supported: false,
                })
                .collect(),
            source: event.clone(),
            locator: console(&format!("/{position}")),
            producer: Producer::EventDispatcher,
            details: Details::default(),
            call_arguments: Vec::new(),
        })
        .collect()
}

/// Application PHP is `src/Example.php`. Lines are declarations of the callables.
fn workflow_evidence(registrations: &[(Identity, Option<Identity>)]) -> [Evidence; 2] {
    let declaration = |kind, name: &str, locator| Declaration {
        identity: Identity::new(kind, name),
        locator: Some(locator),
    };
    let php = Evidence {
        application_files: ["src/Example.php".to_owned()].into(),
        declarations: vec![
            declaration(Kind::Method, "App\\Base::handle", site(1)),
            declaration(Kind::Function, "App\\handle", site(2)),
            declaration(Kind::Class, "App\\VendorChild", site(3)),
            declaration(
                Kind::Method,
                "Vendor\\Base::handle",
                Locator::Php {
                    path: "vendor/base.php".into(),
                    start: 0,
                    end: 1,
                    line: 1,
                },
            ),
        ],
        inherited_methods: [
            ("App\\Child::handle", "App\\Base::handle"),
            ("App\\VendorChild::handle", "Vendor\\Base::handle"),
        ]
        .map(|(receiver, declaration)| InheritedMethod {
            receiver: Identity::new(Kind::Method, receiver),
            declaration: Identity::new(Kind::Method, declaration),
        })
        .into(),
        ..Evidence::default()
    };
    let workflow = |name: &str, places: &[&str], transitions: &[&str]| Workflow {
        name: name.into(),
        places: places.iter().map(|&name| name.to_owned()).collect(),
        transitions: transitions.iter().map(|&name| name.to_owned()).collect(),
    };
    let dev = Evidence {
        workflows: vec![
            workflow("order", &["open"], &["close"]),
            workflow("order.guard.return", &["sent.back"], &["send"]),
        ],
        occurrences: listeners(registrations),
        ..Evidence::default()
    };
    [php, dev]
}

#[test]
fn workflow_event_keys_are_compared_with_configured_names() {
    let configured = None;
    let workflow = Some("workflow_not_configured");
    let place = Some("workflow_place_not_configured");
    let transition = Some("workflow_transition_not_configured");
    for (event, expected) in [
        ("workflow.leave", Ok(configured)),
        ("workflow.announce", Ok(configured)),
        ("workflow.order.entered", Ok(configured)),
        ("workflow.order.leave.open", Ok(configured)),
        ("workflow.order.enter.open", Ok(configured)),
        ("workflow.order.entered.open", Ok(configured)),
        ("workflow.order.guard.close", Ok(configured)),
        ("workflow.order.transition.close", Ok(configured)),
        ("workflow.order.completed.close", Ok(configured)),
        ("workflow.order.announce.close", Ok(configured)),
        (
            "workflow.order.guard.return.enter.sent.back",
            Ok(configured),
        ),
        ("workflow.order.guard.return.enter.sent", Ok(place)),
        ("workflow.order.enter.close", Ok(place)),
        ("workflow.order.guard.open", Ok(transition)),
        ("workflow.other.guard", Ok(workflow)),
        ("workflow.other.enter.open", Ok(workflow)),
        ("workflow.order.changed", Err("workflow_event_type_unknown")),
        ("workflow.order", Err("workflow_event_type_unknown")),
    ] {
        let report = analyze_evidence(
            &workflow_evidence(&[(
                Identity::event(event, None),
                Some(Identity::new(Kind::Function, "App\\handle")),
            )]),
            Ok(Default::default()),
            "8.6.0".into(),
        );
        let check = &report.checks[1];
        assert_eq!(check.examined, usize::from(expected.is_ok()), "{event}");
        assert_eq!(
            check.undecided.first().map(|entry| entry.reason),
            expected.err(),
            "{event}"
        );
        assert_eq!(
            report.findings.first().map(|finding| finding.reason),
            expected.ok().flatten(),
            "{event}"
        );
    }
}

#[test]
fn workflow_findings_cover_application_listeners_on_every_dispatcher() {
    let event = || Identity::event("workflow.gone.enter", None);
    let method = |name| Some(Identity::new(Kind::Method, name));
    let mut evidence = workflow_evidence(&[
        (event(), None),
        (event(), Some(Identity::new(Kind::Function, "App\\handle"))),
        (
            Identity::event("workflow.gone.enter", Some("app.dispatcher")),
            method("App\\Child::HANDLE"),
        ),
        (event(), method("Vendor\\Base::handle")),
        (event(), method("App\\VendorChild::handle")),
        (
            Identity::event("gone.enter", None),
            method("App\\Base::handle"),
        ),
        (Identity::event("workflow.order.changed", None), None),
    ]);
    let report = analyze_evidence(&evidence, Ok(Default::default()), "8.6.0".into());
    let finding = |mut value: serde_json::Value, position: usize| {
        value["check"] = json!("workflows");
        value["reason"] = json!("workflow_not_configured");
        value["level"] = json!("confirmed");
        value["registration"] = json!(console(&format!("/{position}")));
        value
    };
    assert_eq!(
        serde_json::to_value(&report.findings).unwrap(),
        json!([
            finding(
                json!({
                    "subject": {"kind": "event", "name": "workflow.gone.enter", "dispatcher": "app.dispatcher"},
                    "source": {"kind": "method", "name": "App\\Child::HANDLE"},
                    "locator": site(1),
                }),
                2
            ),
            finding(
                json!({
                    "subject": {"kind": "event", "name": "workflow.gone.enter"},
                    "source": {"kind": "function", "name": "App\\handle"},
                    "locator": site(2),
                }),
                1
            ),
            finding(
                json!({
                    "subject": {"kind": "event", "name": "workflow.gone.enter"},
                    "source": {"kind": "method", "name": "App\\VendorChild::handle"},
                    "locator": site(3),
                }),
                4
            ),
            finding(
                json!({
                    "subject": {"kind": "event", "name": "workflow.gone.enter"},
                    "locator": console("/0"),
                }),
                0
            ),
        ])
    );

    evidence[1].workflows.clear();
    evidence[1].workflow_failure = Some(SourceFailure {
        producer: Producer::Container,
        reason: "unsupported workflow definition".into(),
    });
    let report = analyze_evidence(&evidence, Ok(Default::default()), "8.6.0".into());
    assert!(report.findings.is_empty());
    assert_eq!(report.checks[0].status, Status::Complete);
    let check = &report.checks[1];
    assert_eq!((check.status, check.examined), (Status::Unavailable, 0));
    assert_eq!(check.undecided[0].count, 1);
    assert_eq!(
        check.unavailable.as_ref().unwrap().reason,
        "unsupported workflow definition"
    );
}

#[test]
fn report_suggests_the_first_method_with_another_caller_and_counts_distinct_methods() {
    let method = |name| Identity::new(Kind::Method, name);
    let subjects = [
        "Example::missing",
        "Example::recursive",
        "Example::z",
        "Example::a",
        "example::Z",
    ];
    let mut php = Evidence::default();
    for (line, subject) in (1..).zip(subjects) {
        let mut finding = issue(line, "too-few-arguments", "Too few arguments.");
        finding.source = method(subject);
        php.certain_errors.insert(finding);
    }
    for name in ["Example::recursive", "Example::z"] {
        php.occurrences
            .push(php_use(Relation::Calls, method(name), method(name), 50));
    }
    for name in ["Example::a", "Example::z"] {
        php.occurrences.push(php_use(
            Relation::Calls,
            method("Example::zzCaller"),
            method(name),
            51,
        ));
    }
    php.occurrences.push(php_use(
        Relation::References,
        method("Example::zzCaller"),
        method("Example::recursive"),
        52,
    ));
    let report = analyze_evidence(&[php], Ok(Default::default()), "8.6.0".into());
    assert_eq!(
        report.suggestions,
        [Suggestion {
            check: Some("certain_errors"),
            reason: "too-few-arguments",
            count: 2,
            subject: method("Example::z"),
            first_use: Some(1),
        }]
    );
}

#[test]
fn event_classes_are_compared_with_constructed_classes() {
    let class = |name: &str| Identity::new(Kind::Class, name);
    let method = |name: &str| Identity::new(Kind::Method, name);
    let vendor = Locator::Php {
        path: "vendor/event.php".into(),
        start: 0,
        end: 1,
        line: 1,
    };
    let hierarchy = |name: &str, ancestors: &[&str]| MessageHierarchy {
        name: name.into(),
        ancestors: ancestors.iter().map(|&name| name.to_owned()).collect(),
        concrete: true,
        complete: true,
    };
    let callables = [
        ("App\\Listener::stale", Some("App\\Stale")),
        ("App\\Listener::created", Some("App\\Created")),
        ("App\\Listener::parent", Some("App\\Base")),
        ("App\\Listener::contract", Some("App\\Contract")),
        ("App\\Listener::child", Some("App\\Child")),
        ("App\\Listener::vendor", Some("Vendor\\Event")),
        ("App\\Listener::untyped", None),
    ];
    let mut php = Evidence {
        application_files: ["src/Example.php".to_owned()].into(),
        declarations: vec![
            Declaration {
                identity: Identity::new(Kind::Function, "App\\handle"),
                locator: Some(site(20)),
            },
            Declaration {
                identity: class("Vendor\\Event"),
                locator: Some(vendor.clone()),
            },
            Declaration {
                identity: method("Vendor\\Listener::on"),
                locator: Some(vendor),
            },
        ],
        inherited_methods: vec![InheritedMethod {
            receiver: method("App\\Heir::stale"),
            declaration: method("App\\Listener::stale"),
        }],
        first_parameter_classes: [(
            Identity::new(Kind::Function, "App\\handle"),
            class("App\\Stale"),
        )]
        .into(),
        constructed_classes: [
            class("app\\created"),
            class("App\\Grandchild"),
            class("{anonymous-class:src/Example.php:1:1}"),
        ]
        .into(),
        message_hierarchies: vec![
            hierarchy("App\\Child", &["App\\Base"]),
            hierarchy("App\\Grandchild", &["App\\Base", "App\\Middle"]),
            hierarchy("{anonymous-class:src/Example.php:1:1}", &["App\\Contract"]),
        ],
        ..Evidence::default()
    };
    for name in ["Stale", "Created", "Base", "Contract", "Child"] {
        php.declarations.push(Declaration {
            identity: class(&format!("App\\{name}")),
            locator: Some(site(30)),
        });
    }
    for (line, (name, event)) in (1..).zip(callables) {
        php.declarations.push(Declaration {
            identity: method(name),
            locator: Some(site(line)),
        });
        if let Some(event) = event {
            php.first_parameter_classes
                .insert(method(name), class(event));
        }
    }
    let event = |name: &str| Identity::event(name, None);
    let mut registrations = vec![
        // The key does not decide, even when it names a constructed class.
        (event("App\\Created"), Some(method("App\\Listener::STALE"))),
        (event("stale"), Some(method("App\\Heir::stale"))),
        (
            Identity::event("stale", Some("app.dispatcher")),
            Some(Identity::new(Kind::Function, "App\\handle")),
        ),
        (event("vendor"), Some(method("Vendor\\Listener::on"))),
        (event("closure"), None),
    ];
    registrations.extend(
        callables[1..]
            .iter()
            .map(|(name, _)| (event("other"), Some(method(name)))),
    );
    let dev = Evidence {
        occurrences: listeners(&registrations),
        ..Evidence::default()
    };
    let stale = class("App\\Stale");
    php.occurrences.push(php_use(
        Relation::Extends,
        class("App\\Subclass"),
        stale.clone(),
        30,
    ));
    for source in [
        method("App\\Listener::stale"),
        Identity::new(Kind::Function, "App\\handle"),
        Identity::new(Kind::File, "src/Example.php"),
    ] {
        php.occurrences
            .push(php_use(Relation::References, source, stale.clone(), 31));
    }
    let sibling = Identity::new(Kind::Function, "App\\reference");
    let mut evidence = [php, dev];
    let report = analyze_evidence(&evidence, Ok(Default::default()), "8.6.0".into());
    assert!(report.suggestions.is_empty());
    evidence[0]
        .occurrences
        .push(php_use(Relation::References, sibling, stale.clone(), 32));
    let report = analyze_evidence(&evidence, Ok(Default::default()), "8.6.0".into());
    assert_eq!(
        report.suggestions,
        [Suggestion {
            check: Some("event_classes"),
            reason: "event_class_not_constructed",
            count: 1,
            subject: stale,
            first_use: Some(3),
        }]
    );
    evidence[0].declarations.push(Declaration {
        identity: Identity::new(Kind::Function, "App\\Stale"),
        locator: Some(site(33)),
    });
    let ambiguous = analyze_evidence(&evidence, Ok(Default::default()), "8.6.0".into());
    assert!(ambiguous.suggestions.is_empty());

    let finding = |kind: &str, source: &str, event: &str, line, position: usize| {
        json!({
            "check": "event_classes",
            "reason": "event_class_not_constructed",
            "level": "possible",
            "doubt": "construction_not_visible",
            "subject": {"kind": "class", "name": event},
            "source": {"kind": kind, "name": source},
            "locator": site(line),
            "registration": console(&format!("/{position}")),
        })
    };
    assert_eq!(
        serde_json::to_value(&report.findings).unwrap(),
        json!([
            finding("method", "App\\Listener::STALE", "App\\Stale", 1, 0),
            finding("method", "App\\Heir::stale", "App\\Stale", 1, 1),
            finding("method", "App\\Listener::child", "App\\Child", 5, 8),
            finding("function", "App\\handle", "App\\Stale", 20, 2),
        ])
    );
    assert_eq!((report.total.confirmed, report.total.possible), (0, 4));
    let check = &report.checks[2];
    assert_eq!((check.status, check.examined), (Status::Complete, 7));
    let [undecided] = check.undecided.as_slice() else {
        panic!("one undecided reason expected")
    };
    assert_eq!(
        (undecided.reason, undecided.count),
        ("event_class_unknown", 1)
    );
}
