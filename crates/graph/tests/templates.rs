//! The check `templates` through the report of `analyze`, and the query for the uses of one
//! template.

use std::num::NonZeroUsize;

use serde_json::{Value, json};
use symgraph_graph::*;

/// `?` stands for an unknown part.
fn text(pattern: &str) -> NameText {
    let mut parts = Vec::new();
    for (index, text) in pattern.split('?').enumerate() {
        if index > 0 {
            parts.push(NamePart::Unknown);
        }
        parts.push(NamePart::Literal(text.to_owned()));
    }
    NameText::new(parts)
}

fn twig(path: &str, line: u32) -> Locator {
    Locator::Twig {
        path: path.into(),
        line,
    }
}

fn php(line: u32) -> Locator {
    Locator::Php {
        path: "src/Example.php".into(),
        start: line,
        end: line + 1,
        line,
    }
}

fn name(locator: Locator, pattern: &str) -> TemplateName {
    TemplateName {
        text: text(pattern),
        locator,
        loading_site: false,
        exact: false,
        origin: NameOrigin::Place,
    }
}

/// A template with the loader name `name`, in the directory `templates`.
fn template(name: &str) -> Template {
    Template {
        path: format!("templates/{name}"),
        names: [name.to_owned()].into(),
        replaces: None,
        component_finder: None,
    }
}

fn report(evidence: Evidence) -> Report {
    analyze(&[evidence], Ok(Default::default()), "8.6.0".into())
}

fn check(report: &Report) -> (&Check, &CheckDiagnostics) {
    let last = |name| name == "templates";
    let check = report.checks.last().unwrap();
    let diagnostics = report.diagnostics.checks.last().unwrap();
    assert!(last(check.check) && last(diagnostics.check));
    (check, diagnostics)
}

/// The findings as `template: reason user` and the undecided templates as
/// `template: reason place`, without the directory `templates`.
fn decisions(report: &Report) -> (Vec<String>, Vec<String>) {
    let file = |identity: &Identity| {
        assert_eq!(identity.kind, Kind::File);
        identity.name.trim_start_matches("templates/").to_owned()
    };
    let findings = report
        .findings
        .iter()
        .filter(|finding| finding.check == "templates")
        .map(|finding| {
            let user = finding.subject.as_ref().map(file).unwrap_or_default();
            let template = file(finding.source.as_ref().unwrap());
            assert_eq!(finding.locator, twig(&format!("templates/{template}"), 1));
            format!("{template}: {} {user}", finding.reason)
        })
        .collect();
    let undecided = check(report)
        .1
        .undecided
        .iter()
        .filter_map(|entry| {
            let place = match entry.entry.locator.as_ref().unwrap() {
                Locator::Php { line, .. } => format!("php:{line}"),
                Locator::Twig { path, line } => {
                    format!("{}:{line}", path.trim_start_matches("templates/"))
                }
                Locator::Console { path, .. } => path.clone(),
                Locator::Config { path, .. } => path.clone(),
            };
            let template = file(entry.subject.as_ref()?);
            Some(format!("{template}: {} {place}", entry.entry.reason))
        })
        .collect();
    (findings, undecided)
}

#[test]
fn text_of_a_name_decides_which_templates_it_uses_or_can_use() {
    const USED: &str = "used";
    const POSSIBLE: &str = "possible";
    const UNUSED: &str = "unused";
    let anywhere = |pattern| name(php(1), pattern);
    let loading = |pattern| TemplateName {
        loading_site: true,
        ..name(php(1), pattern)
    };
    let vendor = |pattern| TemplateName {
        exact: true,
        ..name(php(1), pattern)
    };
    for (name, template_name, expected) in [
        (anywhere("a/b.html.twig"), "a/b.html.twig", USED),
        (vendor("a/b.html.twig"), "a/b.html.twig", USED),
        // Ends in `.twig` and has an unknown part.
        (anywhere("a/?.html.twig"), "a/b/c.html.twig", POSSIBLE),
        (anywhere("a/?.html.twig"), "x/a/b.html.twig", UNUSED),
        (anywhere("?.html.twig"), "@Shop/b.html.twig", POSSIBLE),
        (anywhere("?.html.twig"), "b.txt.twig", UNUSED),
        (anywhere("a/?/b-?.twig"), "a/x/b-b-c.twig", POSSIBLE),
        (vendor("a/?.twig"), "a/b.twig", POSSIBLE),
        // The loader drops an empty directory.
        (anywhere("a/?/b.twig"), "a/b.twig", POSSIBLE),
        (anywhere("?/b.twig"), "b.twig", POSSIBLE),
        (anywhere("a/x?/b.twig"), "a/xb.twig", UNUSED),
        // Ends in `.twig`, is complete and names no template.
        (anywhere("b.html.twig"), "a/b.html.twig", POSSIBLE),
        (anywhere("b.html.twig"), "a/ab.html.twig", UNUSED),
        (anywhere("vendor.html.twig"), "a/vendor.html.twig", UNUSED),
        (vendor("b.html.twig"), "a/b.html.twig", UNUSED),
        // The start of a name.
        (anywhere("a/"), "a/b/c.html.twig", POSSIBLE),
        (anywhere("a/b"), "a/b/c.html.twig", POSSIBLE),
        (anywhere("a/b"), "a/b.html.twig", POSSIBLE),
        (anywhere("a/b"), "a/bc.html.twig", UNUSED),
        (anywhere("a/b?"), "a/bc.html.twig", POSSIBLE),
        (anywhere("a/?/c"), "a/b/c.html.twig", POSSIBLE),
        (anywhere("a/?/c"), "a/b/cd.html.twig", UNUSED),
        (anywhere("@Shop/?"), "@Shop/b.html.twig", POSSIBLE),
        // The loader drops an empty directory before `..` removes one.
        (anywhere("a/?/../b.twig"), "b.twig", POSSIBLE),
        (anywhere("a/?/../b.twig"), "a/x/b.twig", POSSIBLE),
        (anywhere("@Shop/a/?/../b.twig"), "@Shop/b.twig", POSSIBLE),
        (anywhere("@Shop/a/?/../b.twig"), "b.twig", UNUSED),
        // A stock loading site opens exactly its complete name.
        (loading("a/b"), "a/b", USED),
        (loading("a/b"), "a/b.html.twig", UNUSED),
        // Text that only a stock loading site makes a name.
        (loading("receipt-??"), "receipt-1.txt.twig", POSSIBLE),
        (loading("receipt-?"), "a/receipt-1.txt.twig", UNUSED),
        (anywhere("receipt-?"), "receipt-1.txt.twig", UNUSED),
        (loading("?-receipt?"), "a/b-receipt.twig", POSSIBLE),
        (anywhere("?-receipt?"), "a/b-receipt.twig", UNUSED),
    ] {
        let context = format!("{name:?} for {template_name}");
        let report = report(Evidence {
            templates: [template(template_name)].into(),
            other_template_names: ["vendor.html.twig".to_owned()].into(),
            template_names: [name].into(),
            ..Evidence::default()
        });
        let (check, _) = check(&report);
        let (findings, undecided) = decisions(&report);
        let actual = match (findings.len(), undecided.len()) {
            (0, 0) => USED,
            (0, 1) => POSSIBLE,
            (1, 0) => UNUSED,
            _ => panic!("{context}"),
        };
        assert_eq!(actual, expected, "{context}");
        assert_eq!(check.examined + undecided.len(), 1, "{context}");
    }
}

/// Templates that code reaches in every way that the check tells apart.
fn reached_templates() -> Evidence {
    let inside =
        |user: &str, line, pattern| name(twig(&format!("templates/{user}"), line), pattern);
    let mut overriding = template("override.twig");
    overriding.replaces = Some(twig("vendor/shop/override.twig", 1));
    let mut component = template("components/button.twig");
    component.component_finder = Some(Locator::Console {
        command: "debug:container".into(),
        path: "/finder".into(),
    });
    let mut reached_component = template("components/used.twig");
    reached_component
        .component_finder
        .clone_from(&component.component_finder);
    // Another root holds a file with the same name before this one.
    let mut hidden = template("shadow.twig");
    hidden.names.clear();
    Evidence {
        templates: [
            "page.twig",
            "layout.twig",
            "mail/a.twig",
            "mail/a-part.twig",
            "mail/b.twig",
            "old.twig",
            "old-part.twig",
            "old-leaf.twig",
            "pair/1.twig",
            "pair/2.twig",
            "self.twig",
            "override-part.twig",
        ]
        .map(template)
        .into_iter()
        .chain([overriding, component, reached_component, hidden])
        .collect(),
        template_names: [
            name(php(1), "page.twig"),
            name(php(2), "shadow.twig"),
            name(php(3), "?.html"),
            inside("page.twig", 4, "layout.twig"),
            inside("page.twig", 5, "components/used.twig"),
            // The narrower text names the site, in whatever order the sites are.
            inside("layout.twig", 1, "?a.twig"),
            inside("layout.twig", 2, "mail/?.twig"),
            inside("mail/a.twig", 1, "mail/a-part.twig"),
            inside("override.twig", 1, "override-part.twig"),
            inside("old.twig", 1, "old-part.twig"),
            inside("old-part.twig", 1, "old-?.twig"),
            // An unused template with only a suffix as text leaves nothing undecided.
            inside("old-leaf.twig", 1, "?.twig"),
            inside("pair/1.twig", 1, "pair/2.twig"),
            inside("pair/2.twig", 1, "pair/1.twig"),
            inside("self.twig", 1, "self.twig"),
        ]
        .into(),
        other_template_names: ["shadow.twig".to_owned()].into(),
        undecided_template_names: ["page.twig", "mail/b.twig", "old.twig"]
            .map(|user| Undecided {
                reason: "template_name_unknown",
                locator: Some(twig(&format!("templates/{user}"), 9)),
                source: None,
            })
            .into(),
        ..Evidence::default()
    }
}

#[test]
fn use_is_followed_from_code_through_the_templates_it_reaches() {
    let report = report(reached_templates());
    let (findings, undecided) = decisions(&report);
    assert_eq!(
        findings,
        [
            "old-leaf.twig: template_used_only_by_unused old-part.twig",
            "old-part.twig: template_used_only_by_unused old-leaf.twig",
            "old.twig: template_used_only_by_unused old-leaf.twig",
            "pair/1.twig: template_used_only_by_unused old-leaf.twig",
            "pair/2.twig: template_used_only_by_unused old-leaf.twig",
            "self.twig: template_used_only_by_unused old-leaf.twig",
            "shadow.twig: template_not_used ",
        ]
    );
    assert_eq!(
        undecided,
        [
            "components/button.twig: component_template /finder",
            "mail/a-part.twig: template_name_dynamic layout.twig:2",
            "mail/a.twig: template_name_dynamic layout.twig:2",
            "mail/b.twig: template_name_dynamic layout.twig:2",
            "override-part.twig: vendor_template_overridden vendor/shop/override.twig:1",
            "override.twig: vendor_template_overridden vendor/shop/override.twig:1",
        ]
    );
    let (check, _) = check(&report);
    // Certain: page, layout and one component.
    assert_eq!(check.examined, 3 + findings.len());
    let unknown = check
        .undecided
        .iter()
        .find(|entry| entry.reason == "template_name_unknown");
    assert_eq!(unknown.unwrap().count, 2);
}

#[test]
fn name_with_only_a_suffix_leaves_every_other_template_undecided() {
    let report = report(Evidence {
        templates: ["mail/a.twig", "b.twig", "c.twig"].map(template).into(),
        template_names: [name(php(1), "?.twig"), name(php(2), "c.twig")].into(),
        ..Evidence::default()
    });
    assert_eq!(
        decisions(&report),
        (
            vec![],
            vec![
                "b.twig: template_name_dynamic php:1".to_owned(),
                "mail/a.twig: template_name_dynamic php:1".to_owned(),
            ]
        )
    );
}

#[test]
fn report_marks_other_findings_in_a_reported_template() {
    let route = |path: &str| RouteReference {
        name: Ok("gone".into()),
        source: Identity::new(Kind::File, path),
        locator: twig(path, 3),
    };
    let report = report(Evidence {
        templates: ["used.twig", "unused.twig"].map(template).into(),
        template_names: [name(php(1), "used.twig")].into(),
        route_references: vec![route("templates/unused.twig"), route("templates/used.twig")],
        ..Evidence::default()
    });
    let route = |path: &str| {
        json!({
            "check": "routes",
            "reason": "route_not_loaded",
            "level": "confirmed",
            "subject": {"kind": "route", "name": "gone"},
            "source": {"kind": "file", "name": path},
            "locator": {"kind": "twig", "path": path, "line": 3},
        })
    };
    let mut marked = route("templates/unused.twig");
    marked["template_possibly_unused"] = json!(true);
    assert_eq!(
        serde_json::to_value(&report.findings).unwrap(),
        json!([marked, route("templates/used.twig"), {
            "check": "templates",
            "reason": "template_not_used",
            "level": "possible",
            "doubt": "use_not_visible",
            "source": {"kind": "file", "name": "templates/unused.twig"},
            "locator": {"kind": "twig", "path": "templates/unused.twig", "line": 1},
        }])
    );
    assert_eq!((report.total.confirmed, report.total.possible), (2, 1));
}

#[test]
fn diagnostics_list_every_undecided_template_and_a_sample_of_the_other_entries() {
    let gap = |reason, line| Gap {
        reason,
        locator: Some(php(line)),
        owner: None,
        relation: None,
        target_kind: None,
        possible_targets: None,
        bus: None,
    };
    let report = analyze(
        &[Evidence {
            templates: (0..60).map(|n| template(&format!("a/{n}.twig"))).collect(),
            template_names: [name(php(1), "a/")].into(),
            application_gaps: vec![gap("php_parse_error", 1)],
            route_gaps: vec![gap("twig_syntax_error", 1)],
            development_gaps: (0..60).map(|n| gap("php_file_unreadable", n)).collect(),
            ..Evidence::default()
        }],
        Err(SourceFailure {
            producer: Producer::Router,
            reason: "Console command failed".into(),
        }),
        "8.6.0".into(),
    );
    let (check, diagnostics) = check(&report);
    assert_eq!((check.status, check.examined), (Status::Complete, 0));
    assert_eq!(
        serde_json::to_value(&check.undecided).unwrap(),
        json!([
            {"reason": "php_file_unreadable", "count": 60},
            {"reason": "php_parse_error", "count": 1},
            {"reason": "router_export_unavailable", "count": 1},
            {"reason": "template_name_dynamic", "count": 60},
            {"reason": "twig_syntax_error", "count": 1},
        ])
    );
    assert_eq!(
        (diagnostics.undecided.len(), diagnostics.undecided_count),
        (110, 123)
    );
    assert!(diagnostics.undecided_truncated);
    let listed: Value = serde_json::to_value(&diagnostics.undecided[0]).unwrap();
    assert_eq!(
        listed,
        json!({
            "reason": "template_name_dynamic",
            "locator": php(1),
            "subject": {"kind": "file", "name": "templates/a/0.twig"},
        })
    );
}

#[test]
fn check_is_unavailable_without_the_loader_roots() {
    let report = report(Evidence {
        template_names: [name(php(1), "a.twig")].into(),
        twig_failure: Some(SourceFailure {
            producer: Producer::Twig,
            reason: "Console command failed".into(),
        }),
        ..Evidence::default()
    });
    let (check, diagnostics) = check(&report);
    assert_eq!((check.status, check.examined), (Status::Unavailable, 0));
    let reason = |failure: &Option<SourceFailure>| failure.as_ref().unwrap().reason.clone();
    assert_eq!(reason(&diagnostics.unavailable), "Console command failed");
    assert_eq!(
        reason(&report.diagnostics.twig_unavailable),
        "Console command failed"
    );
    assert_eq!(report.checks[0].status, Status::Complete);
}

fn loading(name: TemplateName) -> TemplateName {
    TemplateName {
        loading_site: true,
        ..name
    }
}

fn inside(user: &str, line: u32, pattern: &str) -> TemplateName {
    name(twig(&format!("templates/{user}"), line), pattern)
}

fn method(name: &str) -> Identity {
    Identity::new(Kind::Method, name)
}

/// A name in the method `source` that the code of `called` reaches, or a route that runs `run`.
fn in_method(name: TemplateName, source: &str, called: &[&str], run: &[&str]) -> TemplateName {
    let methods = |names: &[&str]| names.iter().map(|name| method(name)).collect();
    TemplateName {
        origin: NameOrigin::Symbol {
            source: method(source),
            callers: NameCallers {
                called: methods(called),
                run: methods(run),
            },
        },
        ..name
    }
}

fn call(source: &str, target: &str, resolution: Resolution) -> Occurrence {
    Occurrence {
        relation: Relation::Calls,
        targets: vec![Target {
            identity: method(target),
            resolution,
            role: None,
            di_supported: false,
        }],
        source: method(source),
        locator: php(1),
        producer: Producer::Php,
        details: Details::default(),
        call_arguments: Vec::new(),
    }
}

fn service(relation: Relation, id: &str, target: Identity) -> Occurrence {
    let mut occurrence = call("", "", Resolution::Resolved);
    occurrence.relation = relation;
    occurrence.source = Identity::new(Kind::Service, id);
    occurrence.targets[0].identity = target;
    occurrence
}

fn route(name: &str, controller: &str) -> LoadedRoute {
    LoadedRoute {
        name: name.into(),
        controller: Some(controller.into()),
    }
}

fn answer<'a>(evidence: &'a [Evidence], subject: &str) -> TemplateAnswer<'a> {
    template_uses(evidence, false, subject, NonZeroUsize::MAX, 0).unwrap()
}

fn place(locator: &Locator) -> String {
    match locator {
        Locator::Php { line, .. } => format!("php:{line}"),
        Locator::Twig { path, line } => {
            format!("{}:{line}", path.trim_start_matches("templates/"))
        }
        Locator::Console { path, .. } | Locator::Config { path, .. } => path.clone(),
    }
}

/// The places as `group place < template < template`, from the place to the subject. The mark of
/// a link that only can open its template is the written name or the reason.
fn places(answer: &TemplateAnswer<'_>) -> Vec<String> {
    let mark = |mark: Option<String>| mark.map(|mark| format!(" ({mark})")).unwrap_or_default();
    answer
        .places
        .iter()
        .map(|found| {
            let own = found.name.map(ToString::to_string);
            let mut text = format!(
                "{:?} {}{}",
                found.group,
                place(found.locator),
                mark(own.or(found.reason.map(str::to_owned)))
            );
            for step in &found.via {
                let name = step.name.map(ToString::to_string);
                text.push_str(&format!(" < {}{}", place(step.locator), mark(name)));
            }
            text
        })
        .collect()
}

fn users(answer: &TemplateAnswer<'_>) -> Vec<String> {
    answer
        .templates
        .iter()
        .map(|user| {
            let mark = if user.template_possibly_unused {
                " unused"
            } else {
                ""
            };
            format!("{:?} {}{mark}", user.group, place(user.locator))
        })
        .collect()
}

/// The routes of each place as `place: route controller, route controller`.
fn routes(answer: &TemplateAnswer<'_>) -> Vec<String> {
    answer
        .places
        .iter()
        .map(|found| {
            let routes: Vec<_> = found
                .routes
                .iter()
                .map(|route| {
                    let controller = route.controller.map_or("?", |method| method.name.as_str());
                    format!("{} {controller}", route.name)
                })
                .collect();
            format!("{}: {}", place(found.locator), routes.join(", "))
        })
        .collect()
}

fn suggestions(suggestions: &[Suggestion]) -> Vec<String> {
    suggestions
        .iter()
        .map(|suggestion| {
            format!(
                "{} {} {:?} {}",
                suggestion.reason, suggestion.count, suggestion.query, suggestion.subject.name
            )
        })
        .collect()
}

#[test]
fn chain_has_the_group_of_its_weakest_link_and_each_place_has_its_best_chain() {
    let evidence = [Evidence {
        templates: [
            "base", "layout", "page", "list", "self", "loop/1", "loop/2", "b/part",
        ]
        .map(|name| template(&format!("{name}.twig")))
        .into(),
        template_names: [
            loading(name(php(1), "page.twig")),
            name(php(2), "layout.twig"),
            // The direct link is weaker than the longer chain.
            loading(name(php(3), "b?.twig")),
            loading(name(php(3), "page.twig")),
            // Two chains of the same length.
            loading(name(php(4), "list.twig")),
            loading(name(php(4), "layout.twig")),
            loading(name(php(5), "loop/1.twig")),
            loading(name(php(6), "self.twig")),
            loading(inside("page.twig", 2, "layout.twig")),
            loading(inside("page.twig", 1, "part.twig")),
            loading(inside("layout.twig", 7, "base.twig")),
            loading(inside("layout.twig", 9, "base.twig")),
            loading(inside("list.twig", 1, "layout.twig")),
            inside("list.twig", 3, "base.twig"),
            loading(inside("loop/1.twig", 1, "loop/2.twig")),
            loading(inside("loop/2.twig", 1, "loop/1.twig")),
            loading(inside("loop/2.twig", 2, "base.twig")),
            loading(inside("self.twig", 1, "self.twig")),
        ]
        .into(),
        ..Evidence::default()
    }];
    let base = answer(&evidence, "base.twig");
    assert_eq!(
        places(&base),
        [
            "LoadingSite php:4 < layout.twig:7",
            "LoadingSite php:1 < page.twig:2 < layout.twig:7",
            "LoadingSite php:3 < page.twig:2 < layout.twig:7",
            "LoadingSite php:5 < loop/1.twig:1 < loop/2.twig:2",
            "Named php:2 < layout.twig:7",
        ]
    );
    assert_eq!(
        users(&base),
        [
            "LoadingSite layout.twig:7",
            "LoadingSite layout.twig:9",
            "LoadingSite loop/2.twig:2",
            "Named list.twig:3",
        ]
    );
    assert_eq!((base.total, base.template_total), (5, 4));
    assert_eq!(
        serde_json::to_value(&base.groups).unwrap(),
        json!({"loading_site": 4, "named": 1, "possible": 0})
    );
    let part = answer(&evidence, "b/part.twig");
    assert_eq!(
        places(&part),
        [
            "Possible php:3 (b*.twig)",
            "Possible php:1 < page.twig:1 (part.twig)",
        ]
    );
    let own = answer(&evidence, "self.twig");
    assert_eq!(
        (places(&own), users(&own)),
        (vec!["LoadingSite php:6".into()], vec![])
    );
    let cycle = answer(&evidence, "loop/1.twig");
    assert_eq!(places(&cycle), ["LoadingSite php:5"]);
    assert_eq!(users(&cycle), ["LoadingSite loop/2.twig:1"]);
}

#[test]
fn uses_of_a_template_agree_with_the_check() {
    let evidence = [reached_templates()];
    let report = report(reached_templates());
    let (findings, undecided) = decisions(&report);
    let starts = |entries: &[String], path: &str| {
        let start = format!("{path}: ");
        entries.iter().any(|entry| entry.starts_with(&start))
    };
    for template in &evidence[0].templates {
        let path = template.path.trim_start_matches("templates/");
        let answer = answer(&evidence, &format!("./{}", template.path));
        let certain = answer.total - answer.groups.possible;
        if starts(&findings, path) {
            assert_eq!(answer.total, 0, "{path}");
        } else if starts(&undecided, path) {
            assert_eq!((certain, answer.total > 0), (0, true), "{path}");
        } else {
            assert!(certain > 0, "{path}");
        }
        let unknown = answer
            .undecided
            .iter()
            .map(|entry| (entry.reason, entry.count));
        assert_eq!(unknown.collect::<Vec<_>>(), [("template_name_unknown", 2)]);
        assert_eq!(answer.diagnostics.checks[0].undecided.len(), 2);
    }
    let answer_of = |subject| answer(&evidence, subject);
    assert_eq!(
        places(&answer_of("override-part.twig")),
        ["Possible vendor/shop/override.twig:1 (vendor_template_overridden) < override.twig:1"]
    );
    assert_eq!(
        places(&answer_of("components/button.twig")),
        ["Possible /finder (component_template)"]
    );
    // A used template keeps its possible places.
    assert_eq!(
        places(&answer_of("components/used.twig")),
        [
            "Named php:1 < page.twig:5",
            "Possible /finder (component_template)"
        ]
    );
    assert_eq!(
        users(&answer_of("old-part.twig")),
        ["Named old.twig:1 unused", "Possible old-leaf.twig:1 unused",]
    );
}

#[test]
fn text_selects_one_template_by_its_path_or_a_loader_name() {
    let mut shop = template("shop/list.twig");
    shop.names.insert("@Shop/list.twig".into());
    // Another template has the path of the first one as its name.
    let mut other = template("other.twig");
    other.names.insert("templates/shop/list.twig".into());
    let vendor = Template {
        path: "vendor/acme/views/box.twig".into(),
        ..template("@Acme/box.twig")
    };
    let evidence = [Evidence {
        templates: [shop, other].into(),
        vendor_templates: [vendor].into(),
        ..Evidence::default()
    }];
    let select = |subject| {
        template_uses(&evidence, false, subject, NonZeroUsize::MIN, 0).map(|answer| {
            assert_eq!(answer.subject.kind, Kind::Template);
            answer.subject.name
        })
    };
    for (subject, path) in [
        ("shop/list.twig", "templates/shop/list.twig"),
        ("@__main__/shop/list.twig", "templates/shop/list.twig"),
        ("@Shop//./list.twig", "templates/shop/list.twig"),
        ("./templates/shop/list.twig", "templates/shop/list.twig"),
        ("templates/other.twig", "templates/other.twig"),
        ("@Acme/box.twig", "vendor/acme/views/box.twig"),
        ("vendor/acme/views/box.twig", "vendor/acme/views/box.twig"),
    ] {
        assert_eq!(select(subject), Ok(path.to_owned()), "{subject}");
    }
    for subject in ["", "./shop/list.twig", "list.twig", "@Shop", "templates/"] {
        assert_eq!(select(subject), Err(LookupError::Unknown), "{subject}");
    }
    let candidate = |path: &str| Identity::new(Kind::Template, path);
    assert_eq!(
        select("templates/shop/list.twig"),
        Err(LookupError::Ambiguous(vec![
            candidate("templates/other.twig"),
            candidate("templates/shop/list.twig"),
        ]))
    );
    assert_eq!(
        template_uses(&[], false, "a.twig", NonZeroUsize::MIN, 0).err(),
        Some(LookupError::Unknown)
    );
}

#[test]
fn routes_lead_to_a_place_through_its_method_and_the_calls_that_give_the_name() {
    let own = |line, source: &str| in_method(name(php(line), "a.twig"), source, &[source], &[]);
    let default = TemplateName {
        origin: NameOrigin::Route("default".into()),
        ..name(
            Locator::Console {
                command: "debug:router".into(),
                path: "/default".into(),
            },
            "a.twig",
        )
    };
    let methods = [
        "App\\Page::show",
        "App\\Page::__invoke",
        "App\\Base::inherited",
        "App\\Mail::send",
        "App\\Mail::build",
        "App\\Tool::render",
        "App\\Tool::given",
    ];
    let evidence = [Evidence {
        templates: [template("a.twig")].into(),
        declarations: methods
            .iter()
            .map(|name| Declaration {
                identity: method(name),
                locator: None,
            })
            .collect(),
        inherited_methods: vec![InheritedMethod {
            receiver: method("App\\Page::inherited"),
            declaration: method("App\\Base::inherited"),
        }],
        template_names: [
            own(1, "App\\Page::show"),
            own(2, "App\\Page::__invoke"),
            own(3, "App\\Base::inherited"),
            // Mail::send calls Mail::build, which calls Tool::render.
            own(4, "App\\Tool::render"),
            // Only one of the two calls gives this name.
            in_method(
                name(php(5), "a.twig"),
                "App\\Tool::given",
                &["App\\Mail::build"],
                &[],
            ),
            // An attribute of the class.
            TemplateName {
                origin: NameOrigin::Symbol {
                    source: Identity::new(Kind::Class, "App\\Page"),
                    callers: NameCallers::default(),
                },
                ..loading(name(php(6), "a.twig"))
            },
            in_method(
                name(php(7), "a?.twig"),
                "App\\Tool::render",
                &["App\\Tool::render"],
                &[],
            ),
            in_method(
                name(php(8), "a?.twig"),
                "App\\Page::show",
                &["App\\Mail::build"],
                &[],
            ),
            default,
        ]
        .into(),
        occurrences: vec![
            call("App\\Mail::send", "App\\Mail::build", Resolution::Resolved),
            call(
                "App\\Mail::build",
                "App\\Tool::render",
                Resolution::Resolved,
            ),
            call("App\\Mail::build", "App\\Tool::given", Resolution::Resolved),
            call("App\\Page::show", "App\\Tool::given", Resolution::Resolved),
            call("App\\Page::show", "App\\Tool::render", Resolution::Possible),
            call("App\\Mail::build", "App\\Mail::send", Resolution::Resolved),
            service(
                Relation::InstanceOf,
                "mail",
                Identity::new(Kind::Class, "App\\Mail"),
            ),
            service(
                Relation::Aliases,
                "mail_alias",
                Identity::new(Kind::Service, "mail"),
            ),
        ],
        routes: [
            route("page", "App\\Page::show"),
            route("page_upper", "\\app\\page::SHOW"),
            route("invoke", "App\\Page"),
            route("inherited", "App\\Page::inherited"),
            route("service", "mail::send"),
            route("alias", "mail_alias::send"),
            route("given", "App\\Tool::given"),
            route("default", "App\\Missing::show"),
            route("single_colon", "mail:send"),
        ]
        .into(),
        ..Evidence::default()
    }];
    let answer = answer(&evidence, "a.twig");
    assert_eq!(
        routes(&answer),
        [
            "php:6: inherited App\\Base::inherited, invoke App\\Page::__invoke, \
             page App\\Page::show, page_upper App\\Page::show",
            "php:1: page App\\Page::show, page_upper App\\Page::show",
            "php:2: invoke App\\Page::__invoke",
            "php:3: inherited App\\Base::inherited",
            "php:4: alias App\\Mail::send, service App\\Mail::send",
            "php:5: alias App\\Mail::send, service App\\Mail::send",
            "/default: default ?",
            "php:7: ",
            "php:8: page App\\Page::show, page_upper App\\Page::show",
        ]
    );
    assert_eq!(answer.places[5].source, Some(&method("App\\Tool::given")));
}

#[test]
fn routes_come_from_every_chain_of_the_group_of_a_place() {
    let given = |pattern, caller| {
        let name = in_method(name(php(1), pattern), "App\\Page::show", &[caller], &[]);
        loading(name)
    };
    let callers = [
        "App\\Page::a",
        "App\\Page::b",
        "App\\Page::c",
        "App\\Page::d",
    ];
    let evidence = [Evidence {
        templates: ["a.twig", "b.twig", "c.twig", "d.twig", "layout.twig"]
            .map(template)
            .into(),
        declarations: callers
            .map(|name| Declaration {
                identity: method(name),
                locator: None,
            })
            .into(),
        template_names: [
            given("a.twig", callers[0]),
            given("b.twig", callers[1]),
            given("c.twig", callers[2]),
            given("d.twig", callers[3]),
            loading(inside("a.twig", 1, "layout.twig")),
            loading(inside("b.twig", 1, "layout.twig")),
            // A longer chain.
            loading(inside("c.twig", 1, "b.twig")),
            // A chain of a weaker group.
            inside("d.twig", 1, "layout.twig"),
        ]
        .into(),
        routes: [
            route("a", callers[0]),
            route("b", callers[1]),
            route("c", callers[2]),
            route("d", callers[3]),
        ]
        .into(),
        ..Evidence::default()
    }];
    let answer = answer(&evidence, "layout.twig");
    assert_eq!(places(&answer), ["LoadingSite php:1 < a.twig:1"]);
    assert_eq!(
        routes(&answer),
        ["php:1: a App\\Page::a, b App\\Page::b, c App\\Page::c"]
    );
}

#[test]
fn report_suggests_the_uses_of_a_template_that_say_more_than_it() {
    let suggested = |names: Vec<TemplateName>| {
        let paths = ["a.twig", "b/1.twig", "b/2.twig", "old.twig", "older.twig"];
        let report = report(Evidence {
            templates: paths.map(template).into(),
            template_names: names.into_iter().collect(),
            routes: [route("page", "App\\Page::show")].into(),
            declarations: vec![Declaration {
                identity: method("App\\Page::show"),
                locator: None,
            }],
            ..Evidence::default()
        });
        assert!(
            report
                .suggestions
                .iter()
                .all(|suggestion| suggestion.check == Some("templates"))
        );
        suggestions(&report.suggestions)
    };
    let used = || ["a.twig", "old.twig", "older.twig"].map(|used| name(php(1), used));
    let with = |names: Vec<TemplateName>| suggested([used().to_vec(), names].concat());
    // The entry already names the only place.
    assert!(with(vec![name(php(2), "b/")]).is_empty());
    assert_eq!(
        with(vec![name(php(2), "b/"), name(php(3), "b/1?.twig")]),
        ["template_name_dynamic 1 References templates/b/1.twig"]
    );
    assert_eq!(
        with(vec![name(php(2), "b/"), inside("a.twig", 1, "b/?")]),
        ["template_name_dynamic 2 References templates/b/1.twig"]
    );
    assert_eq!(
        with(vec![in_method(
            name(php(2), "b/"),
            "App\\Page::show",
            &[],
            &["App\\Page::show"]
        )]),
        ["template_name_dynamic 2 References templates/b/1.twig"]
    );
    // Without a use there is nothing to show, and the finding names a single user.
    let unused = |names: Vec<TemplateName>| {
        suggested(
            [
                vec![name(php(1), "b/1.twig"), name(php(1), "b/2.twig")],
                names,
            ]
            .concat(),
        )
    };
    assert!(
        unused(vec![
            inside("old.twig", 1, "a.twig"),
            inside("old.twig", 2, "a.twig")
        ])
        .is_empty()
    );
    assert_eq!(
        unused(vec![
            inside("old.twig", 1, "a.twig"),
            inside("older.twig", 1, "a.twig"),
        ]),
        ["template_used_only_by_unused 1 References templates/a.twig"]
    );
}

#[test]
fn vendor_template_ends_a_chain_and_is_a_subject_of_its_own() {
    let vendor = |path: &str, name: &str| Template {
        path: format!("vendor/acme/{path}"),
        ..template(name)
    };
    let within = |path: &str, line, pattern| TemplateName {
        exact: true,
        ..name(twig(&format!("vendor/acme/{path}"), line), pattern)
    };
    let evidence = |names: Vec<TemplateName>| {
        [Evidence {
            templates: ["theme.twig", "page.twig"].map(template).into(),
            vendor_templates: [
                vendor("form.twig", "@Acme/form.twig"),
                vendor("grid.twig", "@Acme/grid.twig"),
            ]
            .into(),
            other_template_names: ["@Acme/form.twig", "@Acme/grid.twig"]
                .map(str::to_owned)
                .into(),
            template_names: [
                loading(within("form.twig", 1, "theme.twig")),
                loading(within("grid.twig", 1, "theme.twig")),
            ]
            .into_iter()
            .chain(names)
            .collect(),
            ..Evidence::default()
        }]
    };
    let alone = evidence(vec![]);
    let theme = answer(&alone, "theme.twig");
    assert_eq!(
        places(&theme),
        [
            "LoadingSite vendor/acme/form.twig:1",
            "LoadingSite vendor/acme/grid.twig:1",
        ]
    );
    assert!(theme.suggestions.is_empty());

    let used = evidence(vec![
        name(php(1), "@Acme/form.twig"),
        name(php(2), "@Acme/?.twig"),
        loading(within("grid.twig", 2, "@Acme/form.twig")),
        loading(within("form.twig", 2, "@Acme/form.twig")),
        loading(inside("page.twig", 1, "@Acme/form.twig")),
        name(php(3), "page.twig"),
    ]);
    let theme = answer(&used, "theme.twig");
    assert_eq!(theme.total, 2);
    assert_eq!(
        suggestions(&theme.suggestions),
        ["vendor_template 2 References vendor/acme/form.twig"]
    );
    for subject in ["@Acme/form.twig", "./vendor/acme/form.twig"] {
        let form = answer(&used, subject);
        assert_eq!(
            places(&form),
            [
                "LoadingSite vendor/acme/grid.twig:2",
                "Named php:1",
                "Named php:3 < page.twig:1",
                "Possible php:2 (@Acme/*.twig)",
            ]
        );
        assert_eq!(users(&form), ["LoadingSite page.twig:1"]);
        // Only grid.twig is a place, and its place php:2 is known here.
        assert!(form.suggestions.is_empty());
    }
}

#[test]
fn vendor_template_is_suggested_only_when_it_names_the_next_one_and_adds_a_use() {
    let evidence = |vendor_name: Option<&str>, names: Vec<TemplateName>| {
        let within = |pattern| TemplateName {
            exact: true,
            ..loading(name(twig("vendor/acme/form.twig", 3), pattern))
        };
        [Evidence {
            templates: [
                Template {
                    replaces: Some(twig("vendor/acme/form.twig", 1)),
                    ..template("form.twig")
                },
                template("page.twig"),
            ]
            .into(),
            vendor_templates: [Template {
                path: "vendor/acme/form.twig".into(),
                ..template("@!Acme/form.twig")
            }]
            .into(),
            other_template_names: ["@!Acme/form.twig".to_owned()].into(),
            template_names: names.into_iter().chain(vendor_name.map(within)).collect(),
            ..Evidence::default()
        }]
    };
    let own = || loading(inside("form.twig", 1, "@!Acme/form.twig"));
    let page = || loading(inside("page.twig", 1, "@!Acme/form.twig"));
    let hint = "vendor_template 1 References vendor/acme/form.twig";
    for (case, vendor_name, names, expected) in [
        ("override extends the original", None, vec![own()], None),
        (
            "other code names the original",
            None,
            vec![name(php(1), "@!Acme/form.twig")],
            None,
        ),
        (
            "only the subject names it",
            Some("form.twig"),
            vec![own()],
            None,
        ),
        (
            "the answer lists the same line",
            Some("form.twig"),
            vec![page(), inside("page.twig", 1, "form.twig")],
            None,
        ),
        (
            "another template names it",
            Some("form.twig"),
            vec![own(), page()],
            Some(hint),
        ),
    ] {
        let evidence = evidence(vendor_name, names);
        let found = answer(&evidence, "form.twig");
        assert_eq!(
            suggestions(&found.suggestions),
            Vec::from_iter(expected.map(str::to_owned)),
            "{case}"
        );
    }
}

#[test]
fn answer_suggests_the_callers_of_a_method_without_a_route() {
    let own = |line, source: &str| in_method(name(php(line), "a.twig"), source, &[source], &[]);
    let evidence = [Evidence {
        templates: [template("a.twig")].into(),
        declarations: vec![Declaration {
            identity: method("App\\Page::show"),
            locator: None,
        }],
        template_names: [
            own(1, "App\\Page::show"),
            own(2, "App\\Tool::uncalled"),
            own(3, "App\\Tool::render"),
            own(4, "App\\Tool::render"),
            own(5, "App\\Tool::other"),
        ]
        .into(),
        occurrences: vec![
            call("App\\Page::list", "App\\Page::show", Resolution::Resolved),
            call("App\\Page::list", "App\\Tool::render", Resolution::Possible),
            call("App\\Page::list", "App\\Tool::other", Resolution::Resolved),
        ],
        routes: [route("page", "App\\Page::show")].into(),
        ..Evidence::default()
    }];
    let limit = NonZeroUsize::new(2).unwrap();
    for offset in [0, 2, 9] {
        let answer = template_uses(&evidence, false, "a.twig", limit, offset).unwrap();
        assert_eq!(
            suggestions(&answer.suggestions),
            ["method_without_route 2 Callers App\\Tool::render"]
        );
    }
}

#[test]
fn page_covers_both_lists() {
    let evidence = [Evidence {
        templates: ["a.twig", "b.twig"].map(template).into(),
        template_names: [
            loading(name(php(1), "a.twig")),
            name(php(2), "a.twig"),
            inside("b.twig", 1, "a.twig"),
            inside("b.twig", 2, "a.twig"),
            inside("b.twig", 3, "a?.twig"),
        ]
        .into(),
        ..Evidence::default()
    }];
    let page = |offset| {
        let limit = NonZeroUsize::new(1).unwrap();
        template_uses(&evidence, true, "a.twig", limit, offset).unwrap()
    };
    let (second, last) = (page(1), page(2));
    assert_eq!(
        (places(&second), users(&second)),
        (
            vec!["Named php:2".into()],
            vec!["Named b.twig:2 unused".into()]
        )
    );
    assert!(second.truncated);
    assert_eq!((places(&last), last.truncated), (vec![], false));
    assert_eq!(
        serde_json::to_value(&last).unwrap(),
        json!({
            "query": "references",
            "subject": {"kind": "template", "name": "templates/a.twig"},
            "places": [],
            "total": 2,
            "groups": {"loading_site": 1, "named": 1, "possible": 0},
            "templates": [{
                "group": "possible",
                "locator": {"kind": "twig", "path": "templates/b.twig", "line": 3},
                "name": "a*.twig",
                "template_possibly_unused": true,
            }],
            "template_total": 3,
            "undecided": [{"reason": "router_export_unavailable", "count": 1}],
            "truncated": false,
        })
    );
}
