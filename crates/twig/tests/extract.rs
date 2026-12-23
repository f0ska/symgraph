use std::{
    fs,
    os::unix::fs::symlink,
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
};

use symgraph_graph::{Evidence, Locator, TemplateRoot};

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
            path: (*path).to_owned(),
            locator: Locator::Console {
                command: "debug:twig".into(),
                path: (*path).to_owned(),
            },
        })
        .collect();
    symgraph_twig::extract(project, &roots, &[project.join("vendor")])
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
fn an_unfinished_template_is_one_gap() {
    for source in [
        "{{ path('a') }}\n{{ path('b'",
        "{{ path('a') }}\n{{ path('b' }}",
        "{{ path('a') }}\n{{ path('b\\",
        "{{ path('a') }}\n{{ \"#{path('b')\" }}",
        "{{ path('a') }}\n{# {{ path('b') }}",
        "{{ path('a') }}\n{% verbatim %}{{ path('b') }}",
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
