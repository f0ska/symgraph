//! The check `templates` through the report of `analyze`.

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

#[test]
fn use_is_followed_from_code_through_the_templates_it_reaches() {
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
    let report = report(Evidence {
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
    });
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
