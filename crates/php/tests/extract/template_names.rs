use super::Project;
use std::collections::BTreeSet;
use std::fs;
use symgraph_graph::{Evidence, Locator, NamePart, TemplateName};
use symgraph_php::{configuration_paths, extract, extract_for_analysis};

const STOCK: &str = r#"<?php
namespace Twig {
    class TemplateWrapper {}
    class Environment {
        public function render($name, array $context = []): string { return ''; }
        public function load($name): TemplateWrapper { return new TemplateWrapper(); }
        public function resolveTemplate($names): TemplateWrapper { return new TemplateWrapper(); }
        public function createTemplate(string $template, ?string $name = null): TemplateWrapper { return new TemplateWrapper(); }
    }
}
namespace Symfony\Bundle\FrameworkBundle\Controller {
    abstract class AbstractController {
        protected function render(string $view, array $parameters = []): object { return $this; }
        protected function hook(string $name): string { return $name; }
    }
}
namespace Symfony\Bridge\Twig\Mime {
    class TemplatedEmail { public function htmlTemplate(?string $template): static { return $this; } }
}
namespace Symfony\Bridge\Twig\Attribute {
    #[\Attribute] class Template { public function __construct(public string $template, public array $vars = []) {} }
}
"#;

fn analyze(project: &Project) -> Evidence {
    extract_for_analysis(&project.0, "8.4".parse().unwrap()).unwrap()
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

fn path(locator: &Locator) -> &str {
    let Locator::Php { path, .. } = locator else {
        panic!("PHP locator required")
    };
    path
}

/// Each case is one file. The expected names are those of the file, without repetition, and the
/// flag tells whether a call that loads a template has an unknown name.
fn check(cases: &[(&str, &[&str], bool)]) {
    let project = Project::new("<?php");
    fs::create_dir_all(project.0.join("vendor/stock")).unwrap();
    fs::write(project.0.join("vendor/stock/stock.php"), STOCK).unwrap();
    for (index, (source, ..)) in cases.iter().enumerate() {
        fs::write(
            project.0.join(format!("src/case{index}.php")),
            format!("<?php\nnamespace Case{index};\n{source}"),
        )
        .unwrap();
    }
    let evidence = analyze(&project);
    assert!(
        evidence
            .application_gaps
            .iter()
            .all(|gap| gap.reason != "php_parse_error")
    );
    for (index, (source, expected, undecided)) in cases.iter().enumerate() {
        let file = format!("src/case{index}.php");
        let names: BTreeSet<_> = evidence
            .template_names
            .iter()
            .filter(|name| path(&name.locator) == file)
            .map(pattern)
            .collect();
        let expected = expected.iter().map(|name| (*name).to_owned()).collect();
        assert_eq!(names, expected, "{source}");
        let has_unknown = evidence
            .undecided_template_names
            .iter()
            .any(|entry| path(entry.locator.as_ref().unwrap()) == file);
        assert_eq!(has_unknown, *undecided, "{source}");
    }
}

#[test]
fn every_php_input_contributes_the_names_in_its_code() {
    let project = Project::new(
        r#"<?php
namespace Demo;
use Symfony\Bridge\Twig\Attribute\Template;
/** @see phpdoc.html.twig */
class Page {
    const NAME = 'constant.html.twig';
    public string $property = 'property.html.twig';
    #[Template('attribute.html.twig')]
    public function show($grid, string $name = 'default.html.twig'): array {
        // comment.html.twig
        $grid->setTemplate('setter.html.twig');
        return ['key.html.twig' => 'value.html.twig', '%literal%.html.twig'];
    }
    #[Other(['nested.html.twig'])]
    public function mail(\Symfony\Bridge\Twig\Mime\TemplatedEmail $mail, \Twig\Environment $twig): void {
        $mail->htmlTemplate(template: 'mail.html.twig');
        $twig->createTemplate('source.html.twig');
        $twig->resolveTemplate(['first.html.twig', 'second.html.twig']);
    }
}
"#,
    );
    let write = |path: &str, source: &str| {
        let path = project.0.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, source).unwrap();
    };
    write("src/stock.php", STOCK);
    write(
        "composer.json",
        r#"{"autoload":{"psr-4":{"Demo\\":"src/"}},
            "autoload-dev":{"psr-4":{"Tests\\":"tests/","Lib\\Tests\\":"vendor/acme/lib/tests/"}}}"#,
    );
    write(
        "vendor/composer/installed.json",
        r#"{"packages":[{"name":"acme/lib","install-path":"../acme/lib","autoload":{"psr-4":{"Lib\\":"src/"}}}]}"#,
    );
    write(
        "tests/PageTest.php",
        r#"<?php class PageTest { const DIR = 'tested/'; function test($twig) { $twig->render(self::DIR . 'page.html.twig'); } }"#,
    );
    write(
        "vendor/acme/lib/src/Maker.php",
        r#"<?php class Maker { function make(string $name): array {
            return ['vendor.html.twig', '@Lib/' . $name . '.html.twig', $name . '/index.html.twig', 'directory/' . $name, 'directory/'];
        } }"#,
    );
    write(
        "vendor/acme/lib/tests/Helper.php",
        "<?php return 'helper.html.twig';",
    );
    write(
        "config/packages/twig.php",
        r#"<?php // config-comment.html.twig
            $directory = 'forms/';
            return ['form_themes' => ['theme.html.twig', $directory . 'field.html.twig'],
                'parameters' => ['%app.theme%/a.html.twig', '%app.' . 'theme%/b.html.twig',
                    '%' . $name . '%/c.html.twig', '%%d%%.html.twig', sprintf('%s/%s.html.twig', $x, 'e')]];"#,
    );
    let evidence = analyze(&project);
    let names: BTreeSet<_> = evidence
        .template_names
        .iter()
        .map(|name| {
            let kind = match (name.loading_site, name.exact) {
                (true, false) => "loads",
                (false, true) => "exact",
                (false, false) => "",
                (true, true) => "loads exact",
            };
            format!("{} {} {kind}", path(&name.locator), pattern(name))
                .trim_end()
                .to_owned()
        })
        .collect();
    let expected = [
        "config/packages/twig.php %d%.html.twig",
        "config/packages/twig.php ?/a.html.twig",
        "config/packages/twig.php ?/b.html.twig",
        "config/packages/twig.php ?/c.html.twig",
        "config/packages/twig.php ?/e.html.twig",
        "config/packages/twig.php ?field.html.twig",
        "config/packages/twig.php forms/",
        "config/packages/twig.php theme.html.twig",
        "src/app.php ?.html.twig",
        "src/app.php attribute.html.twig loads",
        "src/app.php constant.html.twig",
        "src/app.php default.html.twig",
        "src/app.php first.html.twig loads",
        "src/app.php key.html.twig",
        "src/app.php mail.html.twig loads",
        "src/app.php nested.html.twig",
        "src/app.php property.html.twig",
        "src/app.php second.html.twig loads",
        "src/app.php setter.html.twig",
        "src/app.php source.html.twig",
        "src/app.php value.html.twig",
        "tests/PageTest.php tested/",
        "tests/PageTest.php tested/page.html.twig",
        "vendor/acme/lib/src/Maker.php @Lib/?.html.twig exact",
        "vendor/acme/lib/src/Maker.php vendor.html.twig exact",
        "vendor/acme/lib/tests/Helper.php helper.html.twig exact",
    ];
    assert_eq!(
        names,
        expected.iter().map(|name| (*name).to_owned()).collect()
    );
    assert!(evidence.undecided_template_names.is_empty());
    assert!(extract(&project.0).unwrap().template_names.is_empty());
}

#[test]
fn composed_names_keep_their_known_parts() {
    check(&[
        // Mago knows every value.
        (
            r#"enum Kind: string { case A = 'a'; case B = 'b'; }
            function f(Kind $kind, bool $wide): string { return 'dir/' . $kind->value . ($wide ? '_wide' : '') . '.html.twig'; }"#,
            &[
                "dir/a.html.twig",
                "dir/b.html.twig",
                "dir/a_wide.html.twig",
                "dir/b_wide.html.twig",
            ],
            false,
        ),
        (
            r#"function f(string $name): array { return ["dir/$name.html.twig", "@Shop/{$name}/x.html.twig", $name . '.html.twig']; }"#,
            &["dir/?.html.twig", "@Shop/?/x.html.twig", "?.html.twig"],
            false,
        ),
        (
            r#"function f(string $name, int $id): array { return [sprintf('f/%s/%05d%%.html.twig', $name, $id), sprintf('g/%2$s-%1$s.html.twig', 'a', $name)]; }"#,
            &["f/?/?%.html.twig", "g/?-a.html.twig"],
            false,
        ),
        // A string in a call argument or a condition is a name of its own.
        (
            r#"function f($x): string { return 'dir/' . ($x === 'cond.html.twig' ? 'a' : $x->get('argument.html.twig')) . '.html.twig'; }"#,
            &[
                "dir/a.html.twig",
                "dir/?.html.twig",
                "cond.html.twig",
                "argument.html.twig",
            ],
            false,
        ),
        // A name built with `.=`, partly inside a condition.
        (
            r#"function f(object $o, ?string $design): string {
                $t = '@Mail/html/';
                $t .= $o->entity();
                if ($design !== null) { $t .= '-' . $design; }
                $t .= '-send.html.twig';
                return $t;
            }"#,
            &[
                "@Mail/html/",
                "@Mail/html/?",
                "@Mail/html/?-?",
                "@Mail/html/?-send.html.twig",
            ],
            false,
        ),
        // Two starts.
        (
            r#"function f(object $o): string {
                if ($o->x()) { $t = 'one/'; } else { $t = 'two/'; }
                $t .= $o->name();
                $t .= '.html.twig';
                return $t;
            }"#,
            &[
                "one/",
                "two/",
                "one/?",
                "two/?",
                "one/?.html.twig",
                "two/?.html.twig",
            ],
            false,
        ),
        // One start that is not known.
        (
            r#"function f(object $o): string {
                $t = 'one/';
                if ($o->x()) { $t = $o->directory(); }
                $t .= $o->name() . '.html.twig';
                return $t;
            }"#,
            &["one/", "one/?.html.twig", "?.html.twig"],
            false,
        ),
        // A write through a reference.
        (
            r#"function change(string &$t): void {}
            function f(object $o): string { $t = 'one/' . $o->x(); change($t); $t .= '.html.twig'; return $t; }"#,
            &["one/?", "?.html.twig"],
            false,
        ),
        (
            r#"function f(object $o): string { $t = 'one/'; $alias = &$t; $alias = $o->x(); $t .= '.html.twig'; return $t; }"#,
            &["one/", "?.html.twig"],
            false,
        ),
        // Another kind of write.
        (
            r#"function f(object $o): string { $t = 'one/' . $o->x(); foreach ($o->all() as $t) {} return $t . '.html.twig'; }"#,
            &["one/?", "?.html.twig"],
            false,
        ),
        // A parameter that only a condition assigns.
        (
            r#"function f(object $o, string $t): string { if ($o->x()) { $t = 'one/' . $o->y(); } return $t . '.html.twig'; }"#,
            &["one/?", "one/?.html.twig", "?.html.twig"],
            false,
        ),
        // A captured variable.
        (
            r#"function f(object $o, string $t): \Closure { return function () use ($o, $t) { if ($o->x()) { $t = 'one/' . $o->y(); } return $t . '.html.twig'; }; }"#,
            &["one/?", "one/?.html.twig", "?.html.twig"],
            false,
        ),
        // A local start in a later concatenation, through another local.
        (
            r#"function f(object $o): string { $base = 'dir/' . $o->x(); $path = $base . '/' . $o->y(); return $path . '.html.twig'; }"#,
            &["dir/?", "dir/?/?", "dir/?.html.twig"],
            false,
        ),
        (
            r#"function f(object $o): string { $t = 'dir/' . $o->x(); while ($o->y()) { $t = $t . $o->z(); } return $t . '.html.twig'; }"#,
            &["dir/?", "?.html.twig", "dir/?.html.twig"],
            false,
        ),
    ]);
}

#[test]
fn stock_calls_mark_their_names() {
    check(&[
        (
            r#"function f(\Twig\Environment $twig, string $name): void { $twig->render($name); }"#,
            &[],
            true,
        ),
        (
            r#"function f(\Twig\Environment $twig, array $arguments): void { $twig->render(...$arguments); }"#,
            &[],
            true,
        ),
        (
            r#"function f(\Twig\Environment $twig): void { $twig->render($twig->load('loaded.html.twig')); $twig->render('text'); }"#,
            &["loaded.html.twig", "text"],
            false,
        ),
        (
            r#"function f(\Twig\Environment $twig, string $id): void { $twig->render('receipt-' . $id); strlen('invoice-' . $id); }"#,
            &["receipt-?"],
            false,
        ),
        (
            r#"function f(\Twig\Environment $twig, object $o): void { $t = 'dir/' . $o->x(); $t .= $o->y(); $twig->render($t); }"#,
            &["dir/?"],
            false,
        ),
        (
            r#"class Other { public function render(string $view): void {} }
            function f(Other $other, string $name): void { $other->render($name); }"#,
            &[],
            false,
        ),
    ]);
}

#[test]
fn wrapper_methods_take_the_values_of_their_calls() {
    const BASE: &str = "use Symfony\\Bundle\\FrameworkBundle\\Controller\\AbstractController;\n";
    let wrapper = |visibility: &str, rest: &str| {
        format!(
            "{BASE}class Page extends AbstractController {{
                {visibility} function page(string $page, string $end = 'html'): object {{ return $this->render('p/' . $page . '.' . $end . '.twig'); }}
                public function one(): object {{ return $this->page('one'); }}
                {rest}
            }}"
        )
    };
    let closed: &[&str] = &["p/one.html.twig"];
    let open: &[&str] = &["p/one.html.twig", "p/?.?.twig"];
    let cases: Vec<(String, &[&str])> = vec![
        (wrapper("private", ""), closed),
        (
            wrapper("private", "public function two(bool $x): object { return $this->page(end: 'txt', page: $x ? 'two' : 'three'); }"),
            &["p/one.html.twig", "p/two.txt.twig", "p/three.txt.twig"],
        ),
        // The argument can change through a reference.
        (wrapper("private", "public function two(string $x): object { $p = 'two'; $q = &$p; $q = $x; return $this->page($p); }"), open),
        // Every condition that leaves the calls open.
        (wrapper("public", ""), open),
        (wrapper("private", "public function two(string $x): object { return $this->page($x); }"), open),
        (wrapper("private", "public function two(): \\Closure { return $this->page(...); }"), open),
        (wrapper("private", "public function two(): array { return [$this, 'page']; }"), open),
        (wrapper("private", "public function two(string $m): array { return [$this, $m]; }"), open),
        (wrapper("private", "public function two(string $m): object { return $this->{$m}('x'); }"), open),
        // Its type excludes the class.
        (wrapper("private", "public function two(string $m, \\Twig\\Environment $twig): array { $twig->{$m}('x'); return [$twig, $m]; }"), closed),
        (wrapper("private", "public function two(string $m, int $x): array { return [[$x, $m], ['label', $m], [$this, $x]]; }"), closed),
        (
            format!("{BASE}class Page extends AbstractController {{
                protected function hook(string $name): string {{ return 'p/' . $name . '.html.twig'; }}
                public function one(): string {{ return $this->hook('one'); }}
            }}"),
            &["p/one.html.twig", "p/?.html.twig"],
        ),
        // One parameter has one value in a name, and different parameters combine.
        (
            "class Page {
                private function page(string $kind, string $end): string { return $kind . '/' . $kind . $end . '.twig'; }
                public function one(bool $x, bool $y): string { return $this->page($x ? 'a' : 'b', $y ? '.txt' : '.html'); }
            }".into(),
            &["a/a.html.twig", "a/a.txt.twig", "b/b.html.twig", "b/b.txt.twig"],
        ),
        // No call.
        (
            "class Page { private function page(string $page): string { return 'p/' . $page . '.html.twig'; } }".into(),
            &["p/?.html.twig"],
        ),
        // Descendants can call a protected method, and can override it.
        (
            wrapper("protected", "") + "class Child extends Page { public function two(string $m): object { return $this->$m('x'); } }",
            open,
        ),
        (
            wrapper("private", "") + "class Child extends Page { public function two(string $m): object { return $this->$m('x'); } }",
            closed,
        ),
        (
            "abstract class Base { abstract protected function name(string $x): string; public function run(): string { return $this->name('one'); } }
             class Child extends Base { protected function name(string $x): string { return 'p/' . $x . '.html.twig'; } }".into(),
            closed,
        ),
        // The class that uses a trait can call its methods and rename them.
        (
            "trait Pages { private function page(string $x): string { return 'p/' . $x . '.html.twig'; } public function one(): string { return $this->page('one'); } }
             class Page { use Pages; }".into(),
            closed,
        ),
        (
            "trait Pages { private function page(string $x): string { return 'p/' . $x . '.html.twig'; } public function one(): string { return $this->page('one'); } }
             class Page { use Pages; public function two(string $m): string { return $this->$m('x'); } }".into(),
            &["p/one.html.twig", "p/?.html.twig"],
        ),
        (
            "trait Pages { private function page(string $x): string { return 'p/' . $x . '.html.twig'; } public function one(): string { return $this->page('one'); } }
             class Page { use Pages { page as public; } }".into(),
            &["p/one.html.twig", "p/?.html.twig"],
        ),
        // A parameter that the method changes.
        (
            "class Page { private function page(string $x): string { $x = trim($x); return 'p/' . $x . '.html.twig'; } public function one(): string { return $this->page('one'); } }".into(),
            &["p/?.html.twig"],
        ),
    ];
    let cases: Vec<_> = cases
        .iter()
        .map(|(source, expected)| (source.as_str(), *expected, false))
        .collect();
    check(&cases);
}

#[test]
fn a_forwarded_name_is_known_from_the_calls() {
    let source = |call: &str| {
        format!(
            "use Symfony\\Bundle\\FrameworkBundle\\Controller\\AbstractController;
            class Page extends AbstractController {{
                private function page(string $view): object {{ return $this->render($view); }}
                public function one(string $name): object {{ return $this->page({call}); }}
            }}"
        )
    };
    let (known, unknown) = (source("'one.html.twig'"), source("$name"));
    check(&[(&known, &["one.html.twig"], false), (&unknown, &[], true)]);
}

#[test]
fn a_vendor_ancestor_can_call_a_protected_method_by_a_dynamic_name() {
    let project = Project::new(
        r#"<?php
class Closed extends \Lib\Plain {
    protected function page(string $x): string { return 'closed/' . $x . '.html.twig'; }
    public function one(): string { return $this->page('one'); }
}
class Open extends \Lib\Dynamic {
    protected function page(string $x): string { return 'open/' . $x . '.html.twig'; }
    public function one(): string { return $this->page('one'); }
}
"#,
    );
    fs::create_dir_all(project.0.join("vendor/acme/lib")).unwrap();
    fs::write(
        project.0.join("vendor/acme/lib/lib.php"),
        r#"<?php namespace Lib;
abstract class Plain { public function run(): void { $this->other('x'); } }
abstract class Dynamic { public function run(string $m): void { $this->$m('x'); } }
"#,
    )
    .unwrap();
    let names: BTreeSet<_> = analyze(&project)
        .template_names
        .iter()
        .map(pattern)
        .collect();
    assert_eq!(
        names,
        [
            "closed/one.html.twig",
            "open/?.html.twig",
            "open/one.html.twig"
        ]
        .map(str::to_owned)
        .into()
    );
}

#[test]
fn configuration_is_read_with_the_php_files_that_it_names() {
    let project = Project::new("<?php");
    let write = |path: &str, source: &str| {
        let path = project.0.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, source).unwrap();
    };
    write(
        "composer.json",
        r#"{"autoload":{"psr-4":{"Demo\\":"src/"}},"autoload-dev":{"psr-4":{"Tests\\":"tests/"}}}"#,
    );
    write("tests/PageTest.php", "<?php");
    write(
        "config/services.php",
        r#"<?php
            $loader->import('../shared/first.php');
            $loader->import(__DIR__ . '/../shared/second.php');
            $loader->import('%kernel.project_dir%/shared/third.php');
            $loader->import('../shared/services.yaml');
            $loader->import('../shared/*.{php,xml}');
            $loader->import('{packages}/*.yaml');
            $loader->import('packages/local.yaml');
            $loader->import('../missing/*.yaml');
            $loader->import('../vendor/acme/services.xml');
            $loader->load('Demo\\', '../src/')->exclude('../src/{Entity,Kernel.php}');
            $loader->import('../tests/*.php');
            $loader->import('../src/*.{php,xml}');
            $loader->import('../shared/*.php');
            // $loader->import('../shared/comment.php');
        "#,
    );
    for name in ["first", "second", "third", "comment", "unnamed"] {
        write(
            &format!("shared/{name}.php"),
            &format!("<?php return '{name}.html.twig';"),
        );
    }
    write(
        "shared/first.php",
        "<?php return ['first.html.twig', 'nested.php'];",
    );
    write("shared/nested.php", "<?php return 'nested.html.twig';");
    write("shared/services.yaml", "");
    write("config/packages/local.yaml", "");
    write("vendor/acme/services.xml", "");
    write("config/broken.php", "<?php return [");
    write(
        "src/Shop/Resources/config/services.php",
        "<?php return ['bundle.html.twig', '%app.theme%/theme.html.twig', 'themes/%app.theme%'];",
    );
    write(
        "src/Shop/Page.php",
        "<?php function f($a) { return ['%app.theme%/page.html.twig', '%' . $a . '.x%/alias.html.twig', '%s-%s.html.twig', 'users/%user.id%/edit']; }",
    );
    let evidence = analyze(&project);
    let names: BTreeSet<_> = evidence
        .template_names
        .iter()
        .filter(|name| name.text.ends_in_twig())
        .map(pattern)
        .collect();
    let starts: BTreeSet<_> = evidence
        .template_names
        .iter()
        .map(pattern)
        .filter(|name| name.contains("themes/") || name.contains("users/"))
        .collect();
    assert_eq!(
        starts,
        ["themes/?", "users/%user.id%/edit"]
            .map(String::from)
            .into()
    );
    assert_eq!(
        names,
        [
            "%s-%s", "?/alias", "?/page", "?/theme", "bundle", "first", "nested", "second", "third"
        ]
        .map(|name| format!("{name}.html.twig"))
        .into()
    );
    let undecided: Vec<_> = evidence
        .undecided_template_names
        .iter()
        .map(|entry| {
            let Some(Locator::Php { path, line, .. }) = &entry.locator else {
                panic!("PHP locator required")
            };
            (entry.reason, path.as_str(), *line)
        })
        .collect();
    assert_eq!(
        undecided,
        [
            ("configuration_import_unread", "config/services.php", 5),
            ("configuration_import_unread", "config/services.php", 6),
            ("configuration_import_unread", "config/services.php", 13),
            ("configuration_import_unread", "config/services.php", 14),
            ("php_parse_error", "config/broken.php", 1),
        ]
    );
    let paths: Vec<_> = configuration_paths(&project.0.canonicalize().unwrap())
        .directories
        .into_iter()
        .map(|path| {
            path.strip_prefix(project.0.canonicalize().unwrap())
                .unwrap()
                .to_owned()
        })
        .collect();
    assert_eq!(
        paths,
        ["config", "src/Shop/Resources/config"].map(std::path::PathBuf::from)
    );
}
