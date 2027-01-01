use std::{
    fs,
    os::unix::fs::symlink,
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
};

use symgraph_graph::{ComponentTemplates, Evidence, Locator, NamePart, TemplateName, TemplateRoot};
use symgraph_twig::{Configuration, extract_configuration};

struct Directory(PathBuf);

impl Directory {
    fn new() -> Self {
        static SEQUENCE: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().canonicalize().unwrap().join(format!(
            "symgraph-twig-{}-{}",
            std::process::id(),
            SEQUENCE.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn write(&self, path: &str, source: &str) {
        let path = self.0.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, source).unwrap();
    }
}

impl Drop for Directory {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn extract(project: &Path, roots: &[&str]) -> Evidence {
    let roots: Vec<_> = roots
        .iter()
        .map(|path| TemplateRoot {
            namespace: None,
            path: (*path).to_owned(),
            locator: Locator::Console {
                command: "debug:twig".into(),
                path: (*path).to_owned(),
            },
        })
        .collect();
    symgraph_twig::extract(project, &roots, &[project.join("vendor")], None)
}

type Reference = (u32, Result<String, &'static str>);

/// Returns the references of one template, or its only gap.
fn read(source: &str) -> Result<Vec<Reference>, (&'static str, u32)> {
    let project = Directory::new();
    project.write("templates/a.html.twig", source);
    let evidence = extract(&project.0, &["templates"]);
    let line = |locator: &Locator| match locator {
        Locator::Twig { path, line } if path == "templates/a.html.twig" => *line,
        locator => panic!("unexpected locator {locator:?}"),
    };
    if let [gap] = evidence.route_gaps.as_slice() {
        assert!(evidence.route_references.is_empty());
        assert!(evidence.template_names.is_empty());
        assert!(evidence.undecided_template_names.is_empty());
        return Err((gap.reason, line(gap.locator.as_ref().unwrap())));
    }
    Ok(evidence
        .route_references
        .into_iter()
        .map(|reference| (line(&reference.locator), reference.name))
        .collect())
}

#[test]
fn only_calls_in_template_code_are_references() {
    for source in [
        "path('text') {path('text')}",
        "{# {{ path('comment') }} #}{##}{#- path('comment') -#}",
        "{% verbatim %}{{ path('raw') }}{% if path('raw') %}{% endverbatim %}",
        "{%- verbatim -%}{{ path('raw') }}{%~ endverbatim ~%}",
        "{{ \"path('string')\" }}{{ 'path(\"string\")' }}{{ 'it\\'s path(\"string\")' }}",
        "{{ \"escaped \\#{path('string')}\" }}{{ \"# {path('string')}\" }}",
        "{{ value|path('filter') }}{{ value | url('filter') }}",
        "{{ routes.path('attribute') }}{{ routes?.url('attribute') }}{{ _self.path('macro') }}",
        "{% macro path(name) %}{% endmacro %}",
        "{% apply path('filter') %}{% endapply %}",
        "{{ path }}{{ ('group') }}{{ {path: ('group')} }}{{ Path('case') }}{{ my_path('other') }}",
        "{{ 1 # path('inline comment')\n }}",
    ] {
        assert_eq!(read(source), Ok(vec![]), "{source}");
    }
}

#[test]
fn a_name_is_decided_by_one_complete_literal() {
    let known = |line, name: &str| (line, Ok(name.to_owned()));
    let unknown = |line| (line, Err("route_name_unknown"));
    for (source, expected) in [
        (
            "{{ path('a\r\nb\rc') }}\r{{ url('after-cr') }}\r\n{{ path('after-crlf') }}",
            vec![
                known(1, "a\nb\nc"),
                known(4, "after-cr"),
                known(5, "after-crlf"),
            ],
        ),
        (
            "{{ path('a') }}\n{{- url ( \"b\", {id: 1} ) -}}\r\n{%~ if path('c') == 'x' ~%}",
            vec![known(1, "a"), known(2, "b"), known(3, "c")],
        ),
        (
            "{{ path(name: 'a') }}{{ url(parameters = {name: 'x'}, name = 'b') }}",
            vec![known(1, "a"), known(1, "b")],
        ),
        (
            // Twig drops the backslash before an ordinary character.
            r#"{{ path('App\\Page') }}{{ path("it's \"b\"") }}{{ path("a#b") }}{{ path('a\.b') }}"#,
            vec![
                known(1, r"App\Page"),
                known(1, "it's \"b\""),
                known(1, "a#b"),
                known(1, "a.b"),
            ],
        ),
        (
            "{{ \"one #{path('a')}\n two #{\"#{url('b')}\"}\" }}{{ 'x' ~ path('c') }}",
            vec![known(1, "a"), known(2, "b"), known(2, "c")],
        ),
        (
            "{{ 'x'|filter(path('a')) }}{{ [1..url('b'), ...path('c')] }}{{ {(path('d')): 1}}}",
            vec![known(1, "a"), known(1, "b"), known(1, "c"), known(1, "d")],
        ),
        (
            "{% verbatim %}{% endverbatim %}{# x\n #}{{ path('a') }}{{ {a: {b: '}}'}} }}{{ path('b') }}",
            vec![known(2, "a"), known(2, "b")],
        ),
        (
            "{% apply path('filter', url('nested')) | url('filter') %}{{ path('body') }}{% endapply %}",
            vec![known(1, "nested"), known(1, "body")],
        ),
        (
            "{% raw %}{{ path('paired') }}{% endraw %}{% raw 'header.twig' %}{{ path('inside') }}{% endraw %}{{ path('after') }}{% verbatim x %}{{ path('argument') }}",
            vec![
                known(1, "paired"),
                known(1, "inside"),
                known(1, "after"),
                known(1, "argument"),
            ],
        ),
        (
            "{%- verbatim ~%}\r{% endverbatim example %}{{ path('hidden') }}\r\n{%~ endverbatim -%}{{ path('visible') }}",
            vec![known(3, "visible")],
        ),
        ("{{ path(path('a')) }}", vec![unknown(1), known(1, "a")]),
        (
            "{{ path(\"a#{b}\") }}{{ path('a' ~ b) }}{{ path(a ? 'b' : 'c') }}{{ path(name) }}\n{{ path() }}{{ path(...a) }}{{ path(parameters: {}) }}{{ path('a'|b) }}{{ path('\\x41') }}",
            [vec![unknown(1); 4], vec![unknown(2); 5]].concat(),
        ),
    ] {
        assert_eq!(read(source), Ok(expected), "{source}");
    }
}

#[test]
fn from_imports_shadow_stock_calls() {
    for source in [
        "{{ path('before') }}{% from 'macros.twig' import link as path, url %}{{ path('macro') }}{{ url('macro') }}",
        "{{ path('before') }}{% from primary ?? import import link as path %}{{ path('missing') }}",
        "{{ path('before') }}{% from as import as as path, link as import, import as url %}{{ path('macro') }}{{ url('macro') }}",
    ] {
        assert_eq!(read(source), Ok(vec![(1, Ok("before".into()))]), "{source}");
    }
}

#[test]
fn imported_macros_obey_twig_scopes() {
    for (source, expected) in [
        (
            concat!(
                "{% block content %}{% from 'm.twig' import path %}",
                "{{ path(url('nested')) }}{% block inner %}{{ path('inner') }}{% endblock %}",
                "{{ path('local') }}{% endblock %}{{ path('after') }}",
            ),
            vec!["nested", "inner", "after"],
        ),
        (
            concat!(
                "{% from 'm.twig' import path %}",
                "{% macro render() %}{{ path('global') }}{% from 'm.twig' import url %}{{ url('local') }}{% endmacro %}",
                "{{ url('after') }}{% embed 'base.twig' %}{{ path('embedded') }}{% endembed %}{{ path('global') }}",
            ),
            vec!["after", "embedded"],
        ),
        (
            concat!(
                "{% block content %}{% from 'm.twig' import path %}",
                "{% block title path('short-block') %}{{ path('restored') }}{% endblock %}",
            ),
            vec!["short-block"],
        ),
    ] {
        assert_eq!(
            read(source),
            Ok(expected
                .into_iter()
                .map(|name| (1, Ok(name.into())))
                .collect()),
            "{source}",
        );
    }
}

#[test]
fn guards_can_change_which_function_a_bare_call_targets() {
    for guard in ["guard function include", "guard filter invoke"] {
        let source = format!(
            "{{% {guard} %}}\n{{% else %}}\n{{% from 'm.twig' import path %}}\n{{{{ path('same-branch') }}}}\n{{% endguard %}}{{{{ path('ambiguous') }}}}{{{{ url('unaffected') }}}}\n{{% from 'm.twig' import path %}}{{{{ path('certain-macro') }}}}"
        );
        assert_eq!(
            read(&source),
            Ok(vec![
                (5, Err("twig_guard_unknown")),
                (5, Ok("unaffected".into())),
            ]),
            "{guard}",
        );
    }
    assert_eq!(
        read(concat!(
            "{% guard function include %}\n",
            "{% from 'm.twig' import path %}{{ path('first-branch') }}\n",
            "{% guard filter invoke %}{{ path('nested') }}{% endguard %}\n",
            "{% else %}{{ path('ambiguous') }}\n",
            "{% for x in xs %}{% else %}{% endfor %}{{ path('still-ambiguous') }}\n",
            "{% from 'n.twig' import path %}{{ path('second-branch') }}\n",
            "{% endguard %}{{ path('both-branches') }}",
        )),
        Ok(vec![
            (4, Err("twig_guard_unknown")),
            (5, Err("twig_guard_unknown"))
        ]),
    );
}

#[test]
fn an_unfinished_template_is_one_gap() {
    for source in [
        "{{ path('a') }}\n{{ path('b'",
        "{{ path('a') }}\n{{ path('b' }}",
        "{{ path('a') }}\n{{ path('b\\",
        "{{ path('a') }}\n{{ \"#{path('b')\" }}",
        "{{ path('a') }}\n{# {{ path('b') }}",
        "{{ path('a') }}\n{% verbatim %}{{ path('b') }}",
        "{{ path('a') }}{{ include('a.twig') }}{{ include(dynamic) }}\r{% verbatim %}{% endverbatim example %}{{ path('b') }}",
    ] {
        assert_eq!(read(source), Err(("twig_syntax_error", 2)), "{source}");
    }
}

#[test]
fn templates_are_read_once_inside_the_project_and_outside_vendor() {
    let project = Directory::new();
    let outside = Directory::new();
    let link = "{{ path('a') }}";
    for path in [
        "templates/a.html.twig",
        "templates/nested/b.xml.twig",
        "templates/c.html",
        "bundle/views/d.html.twig",
        "vendor/acme/views/vendor.html.twig",
        "unused/e.html.twig",
    ] {
        project.write(path, link);
    }
    outside.write("views/outside.html.twig", link);
    symlink(
        project.0.join("bundle"),
        project.0.join("vendor/acme/linked"),
    )
    .unwrap();
    symlink(project.0.join("vendor"), project.0.join("templates/vendor")).unwrap();
    symlink(
        project.0.join("templates"),
        project.0.join("templates/loop"),
    )
    .unwrap();

    let shared = outside.0.join("views");
    let evidence = extract(
        &project.0,
        &[
            "templates",
            "templates/nested",
            "vendor/acme/views",
            "vendor/acme/linked/views",
            "vendor/missing",
            "vendor/../bundle/views",
            shared.to_str().unwrap(),
            "missing",
            // A second namespace does not repeat the gap.
            "missing",
        ],
    );
    let read: Vec<_> = evidence
        .route_references
        .iter()
        .map(|reference| reference.source.name.as_str())
        .collect();
    assert_eq!(
        read,
        [
            "bundle/views/d.html.twig",
            "templates/a.html.twig",
            "templates/nested/b.xml.twig",
        ]
    );
    let gaps: Vec<_> = evidence
        .route_gaps
        .iter()
        .map(|gap| match &gap.locator {
            Some(Locator::Console { path, .. }) => (gap.reason, path.as_str()),
            locator => panic!("unexpected locator {locator:?}"),
        })
        .collect();
    assert_eq!(
        gaps,
        [
            ("twig_root_outside_project", shared.to_str().unwrap()),
            ("twig_root_unavailable", "missing"),
        ]
    );
}

/// `?` stands for an unknown part.
fn pattern(name: &TemplateName) -> String {
    name.text
        .parts()
        .iter()
        .map(|part| match part {
            NamePart::Literal(text) => text.as_str(),
            NamePart::Unknown => "?",
        })
        .collect()
}

/// The path and line of a Twig or configuration file.
fn place(locator: &Locator) -> (&str, u32) {
    match locator {
        Locator::Twig { path, line } | Locator::Config { path, line } => (path, *line),
        locator => panic!("unexpected locator {locator:?}"),
    }
}

/// The sorted names. `!` marks a name at a stock loading site.
fn names(evidence: &Evidence) -> Vec<String> {
    let mut names: Vec<_> = evidence
        .template_names
        .iter()
        .map(|name| {
            let mark = if name.loading_site { "!" } else { "" };
            format!("{mark}{}", pattern(name))
        })
        .collect();
    names.sort();
    names
}

#[test]
fn every_string_in_template_code_can_name_a_template() {
    for (source, expected, undecided) in [
        // Stock tags and functions.
        ("{% extends 'a.twig' %}", &["!a.twig"][..], false),
        (
            "{% include 'a.twig' ignore missing with {x: 'b.twig'} only %}{% embed 'c.twig' %}{% endembed %}",
            &["!a.twig", "!c.twig", "b.twig"],
            false,
        ),
        (
            "{% use 'a.twig' with x as y %}{% import 'b.twig' as m %}{% from 'c.twig' import m %}",
            &["!a.twig", "!b.twig", "!c.twig"],
            false,
        ),
        (
            "{% form_theme form.with 'a.twig' 'b.twig' %}{% form_theme form with ['c.twig', 'd.twig'] only %}",
            &["!a.twig", "!b.twig", "!c.twig", "!d.twig"],
            false,
        ),
        (
            "{{ include('a.twig') }}{{ include_only(template: 'b.twig') }}{{ source('c.twig') }}{{ block('d.twig', 'e.twig') }}",
            &["!a.twig", "!b.twig", "!c.twig", "!e.twig", "d.twig"],
            false,
        ),
        ("{% include(['a.twig', b]) %}", &["!a.twig"], true),
        // The loader opens a file with any name.
        (
            "{% include 'landing' %}{{ source('a/b') }}{{ call('text') }}",
            &["!a/b", "!landing"],
            false,
        ),
        // Everything else needs no list.
        (
            "{% custom 'a.twig' %}{% set x = {'b.twig': ['c.twig']} %}{{ value|filter('d.twig') }}{{ call(x == 'e.twig') }}",
            &["a.twig", "b.twig", "c.twig", "d.twig", "e.twig"],
            false,
        ),
        // Text, comments and `verbatim` load nothing.
        (
            "'a.twig' {# {% include 'b.twig' %} #}{% verbatim %}{% include 'c.twig' %}{% endverbatim %}{{ 1 # 'd.twig'\n }}",
            &[],
            false,
        ),
        (
            "{% raw 'header.twig' %}{{ include('inside.twig') }}{% endraw %}{{ include('after.twig') }}",
            &["!after.twig", "!inside.twig", "header.twig"],
            false,
        ),
        (
            "{% raw %}{{ include('paired.twig') }}{% endraw %}{% verbatim 'argument.twig' %}{{ include('visible.twig') }}",
            &["!paired.twig", "!visible.twig", "argument.twig"],
            false,
        ),
        (
            "{% verbatim %}{% endverbatim example %}{{ include('hidden.twig') }}{% endverbatim %}{{ include('visible.twig') }}",
            &["!visible.twig"],
            false,
        ),
        (
            "{% apply include('filter.twig', source('nested.twig')) %}{% include 'body.twig' %}{% endapply %}",
            &["!body.twig", "!nested.twig", "filter.twig"],
            false,
        ),
        (
            "{% from 'macros.twig' import render as include %}{{ include('macro.twig', source('nested.twig')) }}",
            &["!macros.twig", "!nested.twig", "macro.twig"],
            false,
        ),
        (
            "{% from 'dir/' ~ import ~ '.twig' import render as include %}{{ include('ordinary.twig') }}",
            &["!dir/?.twig", "ordinary.twig"],
            false,
        ),
        (
            "{{ include(\"a\r\n#{'b\rc'}.twig\") }}",
            &["!a\nb\nc.twig"],
            false,
        ),
        // Composed names.
        (
            "{{ include('a/' ~ x.y|lower ~ '/' ~ 1 ~ '.twig') }}{% set z = \"b/#{x ~ 'c'}.twig\" %}",
            &["!a/?/1.twig", "b/?c.twig"],
            false,
        ),
        (
            "{% set x = 'a/' ~ (y ? 'b' : 'c') ~ '.twig' %}{% set x = '%s/%2$s-%%%05d.twig'|format('d', y) %}",
            &["a/b.twig", "a/c.twig", "d/?-%?.twig"],
            false,
        ),
        (
            "{% set x = 'a/' ~ index + 1 ~ '.twig' %}{% set x = 'b/' ~ y ?? 'z' ~ '.twig' %}",
            &["a/?.twig", "b/?.twig", "b/z.twig"],
            false,
        ),
        (
            "{% set x = 'a/' ~ call('b.twig', y ? 'c.twig') ~ '.twig' %}{{ x ~ '.twig' }}",
            &["?.twig", "a/?.twig", "b.twig", "c.twig"],
            false,
        ),
        // Every branch at a loading site is a value.
        (
            "{% include x == 'a.twig' ? 'b.twig' : y ?: z|default('c.twig') %}",
            &["!b.twig", "!c.twig", "a.twig"],
            true,
        ),
        (
            "{% include 'receipt-' ~ id %}{{ 'other-' ~ id }}",
            &["!receipt-?"],
            false,
        ),
        // A name without known text.
        ("{% extends layout %}", &[], true),
        ("{{ include(x ~ y) }}", &[], true),
        ("{{ include(...x) }}", &[], true),
        ("{{ include(find('a.twig')) }}", &["a.twig"], true),
        (
            "{% import _self as m %}{% include x ? _self : null %}",
            &[],
            false,
        ),
        (
            "{{ block('title') }}{{ x.include(y) }}{% block include %}{% endblock %}",
            &[],
            false,
        ),
    ] {
        let project = Directory::new();
        project.write("templates/a.html.twig", source);
        let evidence = extract(&project.0, &["templates"]);
        assert!(evidence.route_gaps.is_empty(), "{source}");
        assert_eq!(names(&evidence), expected, "{source}");
        let entries: Vec<_> = evidence.undecided_template_names.iter().collect();
        assert_eq!(!entries.is_empty(), undecided, "{source}");
        for entry in entries {
            assert_eq!(entry.reason, "template_name_unknown");
            assert_eq!(entry.source.as_ref().unwrap().name, "templates/a.html.twig");
        }
    }
}

#[test]
fn ambiguous_template_calls_keep_names_and_possible_patterns() {
    let project = Directory::new();
    project.write(
        "templates/a.html.twig",
        concat!(
            "{% guard filter invoke %}\n",
            "{% from 'm.twig' import load as include %}{{ include('first.twig') }}\n",
            "{% else %}{{ include('ambiguous.twig') }}\n",
            "{% from 'n.twig' import load as include %}{{ include('second.twig') }}\n",
            "{% endguard %}{{ include('both.twig') }}\n",
            "{% guard function path %}{% else %}{% from 'm.twig' import source %}{% endguard %}\n",
            "{{ source('receipt-' ~ id) }}\n",
            "{{ source('no-extension') }}",
        ),
    );
    let evidence = extract(&project.0, &["templates"]);
    assert!(evidence.route_gaps.is_empty());
    assert_eq!(
        names(&evidence),
        [
            "!m.twig",
            "!m.twig",
            "!n.twig",
            "!receipt-?",
            "ambiguous.twig",
            "both.twig",
            "first.twig",
            "no-extension",
            "second.twig"
        ],
    );
    let diagnostics: Vec<_> = evidence
        .undecided_template_names
        .iter()
        .map(|entry| (entry.reason, place(entry.locator.as_ref().unwrap()).1))
        .collect();
    assert_eq!(
        diagnostics,
        [
            ("twig_guard_unknown", 3),
            ("twig_guard_unknown", 7),
            ("twig_guard_unknown", 8)
        ]
    );
}

#[test]
fn a_name_in_a_template_has_its_line_and_the_vendor_limit() {
    let project = Directory::new();
    let source = "{% extends layout %}\n{% include 'a.twig' %}{% include 'landing' %}{% set x = [\n'b/' ~ x ~ '.twig', x ~ '.twig', 'b/'] %}";
    project.write("templates/page.html.twig", source);
    project.write("vendor/acme/views/page.html.twig", source);
    project.write("vendor/acme/views/broken.html.twig", "{{");
    let evidence = extract(&project.0, &["templates", "vendor/acme/views"]);
    assert!(evidence.route_gaps.is_empty());
    let found: Vec<_> = evidence
        .template_names
        .iter()
        .map(|name| {
            let (path, line) = place(&name.locator);
            (pattern(name), path, line, name.exact)
        })
        .collect();
    let (own, vendor) = (
        "templates/page.html.twig",
        "vendor/acme/views/page.html.twig",
    );
    assert_eq!(
        found,
        [
            ("a.twig".to_owned(), own, 2, false),
            ("a.twig".to_owned(), vendor, 2, true),
            ("b/".to_owned(), own, 3, false),
            ("b/?.twig".to_owned(), own, 3, false),
            ("b/?.twig".to_owned(), vendor, 3, true),
            ("landing".to_owned(), own, 2, false),
            ("landing".to_owned(), vendor, 2, true),
            ("?.twig".to_owned(), own, 3, false),
        ]
    );
    let undecided: Vec<_> = evidence
        .undecided_template_names
        .iter()
        .map(|entry| place(entry.locator.as_ref().unwrap()))
        .collect();
    assert_eq!(undecided, [(own, 1)]);
}

#[test]
fn the_first_root_of_a_namespace_gives_a_file_its_name() {
    let project = Directory::new();
    let outside = Directory::new();
    for path in [
        "templates/page.html.twig",
        "templates/bundles/Acme/shared.html.twig",
        "templates/bundles/Acme/own.html.twig",
        "templates/@at.html.twig",
        "late/page.html.twig",
        "late/only.html.twig",
        "late/components/Button/index.html.twig",
        "late/other/components/Button.html.twig",
        "vendor/acme/views/shared.html.twig",
        "vendor/acme/views/vendor.html.twig",
        "vendor/early/only.html.twig",
    ] {
        project.write(path, "");
    }
    outside.write(
        "package/linked.html.twig",
        "{% include 'from-link.html.twig' %}",
    );
    symlink(outside.0.join("package"), project.0.join("vendor/linked")).unwrap();
    let root = |namespace: Option<&str>, path: &str| TemplateRoot {
        namespace: namespace.map(str::to_owned),
        path: path.to_owned(),
        locator: Locator::Console {
            command: "debug:twig".into(),
            path: path.to_owned(),
        },
    };
    let finder = Locator::Console {
        command: "debug:container".into(),
        path: "/finder".into(),
    };
    let evidence = symgraph_twig::extract(
        &project.0,
        &[
            root(None, "templates"),
            root(None, "vendor/early"),
            root(None, "late"),
            root(Some("Acme"), "templates/bundles/Acme"),
            root(Some("Acme"), "vendor/acme/views"),
            root(Some("!Acme"), "vendor/acme/views"),
            root(Some("Late"), "late"),
            root(Some("Linked"), "vendor/linked"),
        ],
        &[project.0.join("vendor")],
        Some(&ComponentTemplates {
            directory: "bundles/".into(),
            locator: finder.clone(),
        }),
    );
    let templates: Vec<_> = evidence
        .templates
        .iter()
        .map(|template| {
            let names: Vec<_> = template.names.iter().map(String::as_str).collect();
            let replaces = template.replaces.as_ref().map(|locator| place(locator).0);
            if let Some(locator) = &template.component_finder {
                assert_eq!(locator, &finder);
            }
            (
                template.path.as_str(),
                names,
                replaces,
                template.component_finder.is_some(),
            )
        })
        .collect();
    assert_eq!(
        templates,
        [
            // An anonymous component of a namespace lies below `components` in it.
            (
                "late/components/Button/index.html.twig",
                vec![
                    "@Late/components/Button/index.html.twig",
                    "components/Button/index.html.twig"
                ],
                None,
                true
            ),
            // The vendor root comes first, and another namespace still names the file.
            (
                "late/only.html.twig",
                vec!["@Late/only.html.twig"],
                None,
                false
            ),
            (
                "late/other/components/Button.html.twig",
                vec![
                    "@Late/other/components/Button.html.twig",
                    "other/components/Button.html.twig"
                ],
                None,
                false
            ),
            (
                "late/page.html.twig",
                vec!["@Late/page.html.twig"],
                None,
                false
            ),
            (
                "templates/@at.html.twig",
                vec!["@__main__/@at.html.twig"],
                None,
                false
            ),
            (
                "templates/bundles/Acme/own.html.twig",
                vec!["@Acme/own.html.twig", "bundles/Acme/own.html.twig"],
                None,
                true,
            ),
            (
                "templates/bundles/Acme/shared.html.twig",
                vec!["@Acme/shared.html.twig", "bundles/Acme/shared.html.twig"],
                Some("vendor/acme/views/shared.html.twig"),
                true,
            ),
            (
                "templates/page.html.twig",
                vec!["page.html.twig"],
                None,
                false
            ),
        ]
    );
    let others: Vec<_> = evidence
        .other_template_names
        .iter()
        .map(String::as_str)
        .collect();
    assert_eq!(
        others,
        [
            "@!Acme/shared.html.twig",
            "@!Acme/vendor.html.twig",
            "@Acme/vendor.html.twig",
            "@Linked/linked.html.twig",
            "only.html.twig",
        ]
    );
    let vendor: Vec<_> = evidence
        .vendor_templates
        .iter()
        .map(|template| {
            assert_eq!(
                (&template.replaces, &template.component_finder),
                (&None, &None)
            );
            let names: Vec<_> = template.names.iter().map(String::as_str).collect();
            (template.path.as_str(), names)
        })
        .collect();
    assert_eq!(
        vendor,
        [
            (
                "vendor/acme/views/shared.html.twig",
                vec!["@!Acme/shared.html.twig"]
            ),
            (
                "vendor/acme/views/vendor.html.twig",
                vec!["@!Acme/vendor.html.twig", "@Acme/vendor.html.twig"]
            ),
            ("vendor/early/only.html.twig", vec!["only.html.twig"]),
            // The files of a linked package lie outside the project.
            (
                "vendor/linked/linked.html.twig",
                vec!["@Linked/linked.html.twig"]
            ),
        ]
    );
    let linked = evidence.template_names.first().unwrap();
    assert_eq!(
        place(&linked.locator),
        ("vendor/linked/linked.html.twig", 1)
    );
}

#[test]
fn links_give_a_template_more_names() {
    let project = Directory::new();
    project.write("templates/page.html.twig", "");
    project.write("templates/sub/list.html.twig", "");
    project.write("shared/part.html.twig", "");
    let link = |target: &str, path: &str| {
        symlink(project.0.join(target), project.0.join(path)).unwrap();
    };
    link("templates/page.html.twig", "templates/alias.html.twig");
    link("shared", "templates/linked");
    link("shared", "templates/other");
    link("templates", "templates/sub/up");
    let evidence = extract(&project.0, &["templates"]);
    let names: Vec<_> = evidence
        .templates
        .iter()
        .map(|template| {
            let names: Vec<_> = template.names.iter().map(String::as_str).collect();
            (template.path.as_str(), names)
        })
        .collect();
    assert_eq!(
        names,
        [
            (
                "shared/part.html.twig",
                vec![
                    "linked/part.html.twig",
                    "other/part.html.twig",
                    "sub/up/linked/part.html.twig",
                    "sub/up/other/part.html.twig",
                ]
            ),
            (
                "templates/page.html.twig",
                vec![
                    "alias.html.twig",
                    "page.html.twig",
                    "sub/up/alias.html.twig",
                    "sub/up/page.html.twig",
                ]
            ),
            (
                "templates/sub/list.html.twig",
                vec!["sub/list.html.twig", "sub/up/sub/list.html.twig"]
            ),
        ]
    );
}

fn configured(project: &Directory) -> Evidence {
    let path = |path: &str| project.0.join(path);
    extract_configuration(&Configuration {
        root: &project.0,
        directories: &[path("config")],
        vendor: &[path("vendor")],
        php_files: &[path("src/Kernel.php")].into(),
        php_roots: &[path("src")].into(),
    })
}

#[test]
fn configuration_strings_outside_comments_are_names() {
    let project = Directory::new();
    project.write(
        "config/twig.yaml",
        r#"# 'comment.twig'
twig:
    form_themes: ['a.twig', b.twig, "c\\d.twig"] # comment.twig
    e.twig: &anchor f#g.twig
    list:
        - h.twig
        - !tag "i.twig"
        - text: |
            # j.twig
          next: >- # comment.twig
            k.twig
        - |
          text l.twig
          more.twig
    quoted: 'it''s # m.twig'
    empty: |
    map: {template: n.twig, "o":p.twig}
when@test:
    q: '@Shop/%name%.twig'
    r: templates/
    s: "\x41.twig"
    t: ['%app.theme%/base.twig', '100%%/50% of 60%.twig', '%%a%%.twig']
"#,
    );
    project.write(
        "config/services.xml",
        r#"<?xml version="1.0"?>
<!-- <a>comment.twig</a> -->
<container name="a.twig" other='b"&amp;c.twig'>
    <argument>
        d.twig <!-- comment.twig --></argument>
    <argument><![CDATA[e&amp;.twig]]></argument>
    <argument>text f.html</argument>
    <argument>theme/%env(THEME)%.twig</argument>
</container>
"#,
    );
    let evidence = configured(&project);
    let found = |file: &str| {
        evidence
            .template_names
            .iter()
            .filter(|name| place(&name.locator).0 == file)
            .map(|name| {
                assert!(name.exact && !name.loading_site);
                (pattern(name), place(&name.locator).1)
            })
            .collect::<Vec<_>>()
    };
    let named = |(name, line): (&str, u32)| (name.to_owned(), line);
    assert_eq!(
        found("config/twig.yaml"),
        [
            ("# j.twig", 9),
            ("%a%.twig", 22),
            ("100%/50% of 60%.twig", 22),
            ("@Shop/?.twig", 19),
            ("a.twig", 3),
            ("b.twig", 3),
            ("c/d.twig", 3),
            ("e.twig", 4),
            ("f#g.twig", 4),
            ("h.twig", 6),
            ("i.twig", 7),
            ("it's # m.twig", 15),
            ("k.twig", 11),
            ("n.twig", 17),
            ("p.twig", 17),
            ("?/base.twig", 22),
        ]
        .map(named)
    );
    assert_eq!(
        found("config/services.xml"),
        [
            ("a.twig", 3),
            ("b\"&c.twig", 3),
            ("d.twig", 5),
            ("e&amp;.twig", 6),
            ("theme/?.twig", 8)
        ]
        .map(named)
    );
    assert!(evidence.undecided_template_names.is_empty());
}

#[test]
fn configuration_is_read_with_the_files_that_it_names() {
    let project = Directory::new();
    project.write(
        "config/services.yaml",
        r#"imports:
    - ../shared/first.yml
    - '%kernel.project_dir%/shared/second.xml'
    - ../shared/services.php
    - { resource: '../shared/*.yaml' }
    - '../src/*.{php,xml}'
    - '../shared/*.php'
    # Read already, or not present.
    - ../src/Kernel.php
    - '../src/{Entity,Kernel.php}'
    - packages/twig.php
    - '{packages}/*.yaml'
    - '../missing/*.yaml'
    - ../missing.php
    - ../vendor/acme/services.yaml
    - ../vendor/acme/services.php
"#,
    );
    project.write("shared/first.yml", "[first.twig, nested.yaml]");
    project.write("shared/nested.yaml", "nested.twig");
    project.write("shared/second.xml", "<a>second.twig</a>");
    project.write("shared/unnamed.yaml", "unnamed.twig");
    for path in [
        "shared/services.php",
        "src/Kernel.php",
        "config/packages/twig.php",
        "vendor/acme/services.php",
    ] {
        project.write(path, "<?php");
    }
    project.write("vendor/acme/services.yaml", "vendor.twig");
    project.write("config/broken.yaml", "a: b.twig\nc: 'd");
    project.write("config/broken.xml", "<a>c.twig</a>\n<!-- ");
    let evidence = configured(&project);
    assert_eq!(
        names(&evidence),
        [
            "b.twig",
            "c.twig",
            "first.twig",
            "nested.twig",
            "second.twig"
        ]
    );
    let undecided: Vec<_> = evidence
        .undecided_template_names
        .iter()
        .map(|entry| (entry.reason, place(entry.locator.as_ref().unwrap())))
        .collect();
    let unread = |line| {
        (
            "configuration_import_unread",
            ("config/services.yaml", line),
        )
    };
    assert_eq!(
        undecided,
        [
            unread(4),
            unread(5),
            unread(6),
            unread(7),
            ("configuration_syntax_error", ("config/broken.xml", 2)),
            ("configuration_syntax_error", ("config/broken.yaml", 2)),
        ]
    );
}

#[test]
fn del_in_twig_identifiers_preserves_file_evidence() {
    let project = Directory::new();
    let source = concat!(
        "{% set \x7fstart = 1 %}\n",
        "{% set end\x7f = 2 %}{{ path('route\x7f') }}\n",
        "{{ include(\"dir/\x7f#{end\x7f}.twig\") }}{{ include('literal\x7f.twig') }}",
    );
    project.write("templates/a.html.twig", source);
    let evidence = extract(&project.0, &["templates"]);
    assert!(evidence.route_gaps.is_empty(), "{:?}", evidence.route_gaps);
    assert_eq!(names(&evidence), ["!dir/\x7f?.twig", "!literal\x7f.twig"]);
    assert_eq!(read(source), Ok(vec![(2, Ok("route\x7f".into()))]));
}

#[test]
fn mago_del_identifier_behavior_matches_the_input_correction() {
    use mago_database::file::FileId;
    use mago_syntax_core::input::Input;
    use mago_twig_syntax::{error::SyntaxError, lexer::TwigLexer, settings::LexerSettings};

    for source in [b"{{ \x7fstart }}".as_slice(), b"{{ end\x7f }}"] {
        let mut lexer = TwigLexer::new(Input::new(FileId::zero(), source), LexerSettings);
        let result = std::iter::from_fn(|| lexer.advance()).collect::<Result<Vec<_>, _>>();
        assert!(
            matches!(result, Err(SyntaxError::UnexpectedCharacter(_, 0x7f, _))),
            "Reassess the DEL identifier correction for {source:?} against the extraction expectations",
        );
    }
}

#[test]
fn mago_literal_mode_matches_the_assumptions_of_the_delimiter_corrections() {
    use mago_database::file::FileId;
    use mago_syntax_core::input::Input;
    use mago_twig_syntax::{
        error::SyntaxError, lexer::TwigLexer, settings::LexerSettings, token::TwigTokenKind,
    };

    let lex = |source: &'static [u8]| {
        let mut lexer = TwigLexer::new(Input::new(FileId::zero(), source), LexerSettings);
        std::iter::from_fn(|| lexer.advance().map(|token| token.map(|token| token.kind)))
            .collect::<Result<Vec<_>, _>>()
    };
    assert!(
        lex(b"{% raw %}{{ path('hidden') }}{% endraw %}")
            .unwrap()
            .contains(&TwigTokenKind::VerbatimText),
        "Reassess the raw opener correction against the extraction expectations",
    );
    for source in [b"{% raw 'arg' %}".as_slice(), b"{% verbatim arg %}"] {
        assert!(
            matches!(
                lex(source),
                Err(SyntaxError::UnclosedTag(_, "verbatim tag", _))
            ),
            "Reassess the correction for literal openers with arguments against the extraction expectations",
        );
    }
    assert!(
        matches!(
            lex(b"{% verbatim %}{% endverbatim extra %}{{ x }}{% endverbatim %}"),
            Err(SyntaxError::UnclosedTag(_, "verbatim tag", _))
        ),
        "Reassess the endverbatim closer correction against the extraction expectations",
    );
}
