use super::Project;
use std::collections::BTreeSet;
use std::fs;
use symgraph_graph::{Evidence, Identity, Locator, NameOrigin, NamePart, Template, TemplateName};
use symgraph_php::configuration_paths;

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
    symgraph_php::extract(&project.0, &Default::default(), "8.4".parse().unwrap()).unwrap()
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
    let one: &[&str] = &["p/one.html.twig", "p/?.?.twig"];
    let one_name: &[&str] = &["p/one.html.twig", "p/?.html.twig"];
    let narrowed: &[&str] = &["p/one.html.twig", "p/?.html.twig", "p/?.?.twig"];
    let cases: Vec<(String, &[&str])> = vec![
        // Code can call a method of any visibility in ways that are not seen.
        (wrapper("private", ""), one),
        (wrapper("protected", ""), one),
        (wrapper("public", ""), one),
        (
            wrapper("private", "public function two(bool $x): object { return $this->page(end: 'txt', page: $x ? 'two' : 'three'); }"),
            &["p/one.html.twig", "p/two.txt.twig", "p/three.txt.twig", "p/?.?.twig"],
        ),
        // One call gives a value to only one of the parameters.
        (wrapper("private", "public function two(string $x): object { return $this->page($x); }"), narrowed),
        // The argument can change through a reference.
        (wrapper("private", "public function two(string $x): object { $p = 'two'; $q = &$p; $q = $x; return $this->page($p); }"), narrowed),
        // One parameter has one value in a name, and different parameters combine.
        (
            "class Page {
                private function page(string $kind, string $end): string { return $kind . '/' . $kind . $end . '.twig'; }
                public function one(bool $x, bool $y): string { return $this->page($x ? 'a' : 'b', $y ? '.txt' : '.html'); }
            }".into(),
            &["a/a.html.twig", "a/a.txt.twig", "b/b.html.twig", "b/b.txt.twig", "?/?.twig"],
        ),
        // No call.
        (
            "class Page { private function page(string $page): string { return 'p/' . $page . '.html.twig'; } }".into(),
            &["p/?.html.twig"],
        ),
        // A call of the method that this one overrides.
        (
            "abstract class Base { abstract protected function name(string $x): string; public function run(): string { return $this->name('one'); } }
             class Child extends Base { protected function name(string $x): string { return 'p/' . $x . '.html.twig'; } }".into(),
            one_name,
        ),
        // A trait calls its own method, or the one that the class with the trait declares.
        (
            "trait Pages { private function page(string $x): string { return 'p/' . $x . '.html.twig'; } public function one(): string { return $this->page('one'); } }
             class Page { use Pages; }".into(),
            one_name,
        ),
        (
            "trait Pages { abstract protected function page(string $x): string; public function one(): string { return $this->page('one'); } }
             class Page { use Pages; protected function page(string $x): string { return 'p/' . $x . '.html.twig'; } }".into(),
            one_name,
        ),
        // `__call` gets the name of the missing method and an array instead of these arguments.
        (
            "class Page { public function __call(string $name, array $x): string { return 'p/' . $name . '.html.twig'; } }
             function run(Page $page): void { $page->missing('x', []); $page->__call('one', []); }".into(),
            one_name,
        ),
        // A method that only a descendant of the receiver's class declares.
        (
            "class Page {}
             class Shop extends Page { public function page(string $x): string { return 'p/' . $x . '.html.twig'; } }
             function run(Page|Shop $page): void { $page->page('one'); }".into(),
            one_name,
        ),
        // A call that uses the parameter of its own method again.
        (
            "class Page {
                private function page(string $x): string { if ($_GET) { $this->page($x . '-old'); } return 'p/' . $x . '.html.twig'; }
                public function one(): string { return $this->page('one'); }
            }".into(),
            &["p/one.html.twig", "p/?-old.html.twig", "p/?.html.twig"],
        ),
        // Too many values in one call.
        (
            format!(
                "class Page {{
                    private function page(string $x, string $y): string {{ return 'p/' . $x . $y . '.html.twig'; }}
                    public function one(): string {{ return $this->page('one', ''); }}
                    public function many(bool $x, int $y): string {{ return $this->page($x ? 'a' : 'b', match ($y) {{ {} default => '' }}); }}
                }}",
                (0..100).map(|value| format!("{value} => 'v{value}', ")).collect::<String>()
            ),
            &["p/one.html.twig", "p/a?.html.twig", "p/b?.html.twig", "p/?.html.twig"],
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
fn constructors_take_the_values_of_their_calls() {
    let page = |rest: &str| {
        format!(
            "class Page {{
                public function __construct(string $kind) {{ strlen('new/' . $kind . '.html.twig'); }}
            }}
            {rest}"
        )
    };
    let cases: Vec<(String, &[&str])> = vec![
        (
            page("new Page('a');"),
            &["new/a.html.twig", "new/?.html.twig"],
        ),
        (page("new Page($_GET['a']);"), &["new/?.html.twig"]),
        (
            page(
                "class Child extends Page { static function make() { return [new static('a'), new self('b'), new parent('c')]; } }",
            ),
            &[
                "new/a.html.twig",
                "new/b.html.twig",
                "new/c.html.twig",
                "new/?.html.twig",
            ],
        ),
        (
            page(
                "class Child extends Page { function __construct(string $x) { parent::__construct('p' . $x); } } new Child(x: 'a');",
            ),
            &["new/pa.html.twig", "new/p?.html.twig", "new/?.html.twig"],
        ),
        (
            page("new class('a') extends Page {};"),
            &["new/a.html.twig", "new/?.html.twig"],
        ),
        (
            page("new class(...$_GET) extends Page {};"),
            &["new/?.html.twig"],
        ),
    ];
    let cases: Vec<_> = cases
        .iter()
        .map(|(source, expected)| (source.as_str(), *expected, false))
        .collect();
    check(&cases);
}

/// The members of `Base` name templates of `X` with the kind `a` and of `Y` with the kind `b`.
fn family(base: &str, x: &str, y: &str) -> String {
    format!(
        "abstract class Base {{ {base} }}
         class X extends Base {{ {x} public function run(): string {{ return $this->page('a'); }} }}
         class Y extends Base {{ {y} public function run(): string {{ return $this->page('b'); }} }}"
    )
}

#[test]
fn getters_take_the_value_of_the_class_that_calls_the_method() {
    let part = |value: &str| format!("protected function part(): string {{ {value} }}");
    let base = "protected function page(string $kind): string { return 'mail/' . $this->part() . '-' . $kind . '.html.twig'; }
                abstract protected function part(): string;";
    let run = "public function run(): string { return 'mail/' . $this->part() . '.html.twig'; }";
    let (x, y) = (part("return 'x';"), part("return 'y';"));
    let both: &[&str] = &[
        "mail/x-a.html.twig",
        "mail/x-?.html.twig",
        "mail/y-b.html.twig",
        "mail/y-?.html.twig",
        "mail/?-a.html.twig",
        "mail/?-b.html.twig",
        "mail/?-?.html.twig",
    ];
    let forwarded = [
        both,
        &["mail/x-?.?.twig", "mail/y-?.?.twig", "mail/?-?.?.twig"],
    ]
    .concat();
    let only_x: &[&str] = &["mail/x.html.twig", "mail/?.html.twig"];
    let cases: Vec<(String, &[&str])> = vec![
        (family(base, &x, &y), both),
        // Through a second method.
        (
            family(
                "protected function page(string $kind): string { return $this->compose($kind, 'html'); }
                 private function compose(string $kind, string $end): string { return 'mail/' . $this->part() . '-' . $kind . '.' . $end . '.twig'; }
                 abstract protected function part(): string;",
                &x,
                &y,
            ),
            &forwarded,
        ),
        // A getter in an argument, and a getter that calls another one.
        (
            family(
                "protected function page(string $kind): string { return $this->compose($this->part(), $kind); }
                 private function compose(string $part, string $kind): string { return 'mail/' . $part . '-' . $kind . '.html.twig'; }
                 private function part(): string { return $this->name(); }
                 abstract protected function name(): string;",
                "protected function name(): string { return 'x'; }",
                "protected function name(): string { return 'y'; }",
            ),
            both,
        ),
        // Two members of one object, and members of two objects.
        (
            "interface Kind { public function part(): string; public function end(): string; }
             class One implements Kind { public function part(): string { return 'one'; } public function end(): string { return 'txt'; } }
             enum Two implements Kind { case A; public function part(): string { return 'two'; } public function end(): string { return 'html'; } }
             class Page {
                public function same(Kind $kind): string { return 's/' . $kind->part() . '.' . $kind->end() . '.twig'; }
                public function other(Kind $first, Kind $last): string { return 'o/' . $first->part() . '.' . $last->end() . '.twig'; }
             }".into(),
            &[
                "s/one.txt.twig", "s/two.html.twig",
                "s/one.?.twig", "s/two.?.twig", "s/?.txt.twig", "s/?.html.twig", "s/?.?.twig",
                "o/one.txt.twig", "o/one.html.twig", "o/two.txt.twig", "o/two.html.twig",
                "o/one.?.twig", "o/two.?.twig", "o/?.txt.twig", "o/?.html.twig", "o/?.?.twig",
            ],
        ),
        // The same variable is another object in the next call.
        (
            "abstract class Node { abstract public function part(): string; }
             class First extends Node { public function part(): string { return 'first'; } }
             class Last extends Node { public function part(): string { return 'last'; } }
             class Page {
                private function page(string $part, Node $node, Node $other): string {
                    if ($_GET) { $this->page($node->part(), $other, $node); }
                    return 'n/' . $part . '-' . $node->part() . '.html.twig';
                }
                public function run(Node $node): string { return $this->page('new', $node, $node); }
             }".into(),
            &[
                "n/new-first.html.twig", "n/new-last.html.twig", "n/new-?.html.twig",
                "n/first-first.html.twig", "n/first-last.html.twig", "n/first-?.html.twig",
                "n/last-first.html.twig", "n/last-last.html.twig", "n/last-?.html.twig",
                "n/?-first.html.twig", "n/?-last.html.twig", "n/?-?.html.twig",
            ],
        ),
        // Every `return` with a known value counts.
        (
            format!("class Page {{ {} {run} }}", part("if ($_GET) { return 'x'; } return $_GET['x'];")),
            only_x,
        ),
        // Methods that are no getters.
        (
            format!("class Page {{ protected function part(string $x = 'z'): string {{ return 'x'; }} {run} }}"),
            &["mail/?.html.twig"],
        ),
        (
            format!("class Page {{ public function __call(string $x, array $y): string {{ return 'x'; }} {run} }}"),
            &["mail/?.html.twig"],
        ),
        // A getter that calls itself.
        (
            format!("class Page {{ {} {run} }}", part("return $_GET ? 'x' : $this->part() . 'y';")),
            &["mail/x.html.twig", "mail/?y.html.twig", "mail/?.html.twig"],
        ),
        // A private method belongs to the class around the call.
        (
            format!(
                "class Page {{ private function part(): string {{ return 'x'; }} {run} }}
                 class Child extends Page {{ private function part(): string {{ return 'y'; }} }}"
            ),
            only_x,
        ),
        (
            format!(
                "trait Parts {{ private function part(): string {{ return 'x'; }} {run} }}
                 class Page {{ use Parts; }}
                 class Child extends Page {{ protected function part(): string {{ return 'y'; }} }}"
            ),
            only_x,
        ),
        // The private members of the calling class are no members of another object.
        (
            "class Other { public string $end = 'txt'; public function part(): string { return 'other'; } }
             class Page {
                private string $end = 'html';
                private function part(): string { return 'page'; }
                public function run(Other $other): string { return 'mail/' . $other->part() . '.html.twig'; }
                public function end(Other $other): string { return 'mail/x.' . $other->end . '.twig'; }
             }".into(),
            &["mail/other.html.twig", "mail/?.html.twig", "mail/x.txt.twig", "mail/x.?.twig"],
        ),
        // An anonymous class.
        (
            format!(
                "abstract class Page {{ abstract protected function part(): string; {run} }}
                 function make(): Page {{ return new class extends Page {{ {x} }}; }}"
            ),
            only_x,
        ),
    ];
    let cases: Vec<_> = cases
        .iter()
        .map(|(source, expected)| (source.as_str(), *expected, false))
        .collect();
    check(&cases);
}

#[test]
fn properties_take_their_defaults_and_written_values() {
    let page = |declared: &str, rest: &str| {
        format!(
            "class Page {{
                {declared}
                public function run(): string {{ return 'mail/' . $this->part . '.html.twig'; }}
                {rest}
            }}"
        )
    };
    let with = |rest: &str| page("protected $part = 'x';", rest);
    let open: &[&str] = &["mail/?.html.twig"];
    let only_x: &[&str] = &["mail/x.html.twig", "mail/?.html.twig"];
    let x_and_y: &[&str] = &["mail/x.html.twig", "mail/y.html.twig", "mail/?.html.twig"];
    let cases: Vec<(String, &[&str])> = vec![
        (with(""), only_x),
        (
            with("") + " class Child extends Page { protected $part = 'y'; }",
            x_and_y,
        ),
        (page("protected $part = \\Missing::PART ?: 'x';", ""), open),
        // A property without a value gives an empty text, and a typed one throws.
        (page("protected $part;", ""), &["mail/.html.twig", "mail/?.html.twig"]),
        (page("protected string $part;", ""), open),
        // Written values, also through a method.
        (with("public function set(): void { $this->part = 'y'; }"), x_and_y),
        (with("public function set(self $other): void { $other->part = 'y'; }"), x_and_y),
        (
            with("public function y(): void { $this->set('y'); } private function set(string $x): void { $this->part = $x; }"),
            x_and_y,
        ),
        (with("public function set(self $other): void { $other->part .= 'y'; }"), only_x),
        // Not the property of this object.
        (
            with("public function set(\\ArrayObject $other): void { $other->part = 'y'; }"),
            only_x,
        ),
        (
            page("private $part = 'x';", "") + " class Child extends Page { private $part = 'z'; public function set(): void { $this->part = 'y'; } }",
            only_x,
        ),
        // The class of the object that is written and read.
        (
            with("public function set(string $x): void { $this->part = $x; }")
                + " class Child extends Page { public function y(): void { $this->set('y'); } }",
            x_and_y,
        ),
        // A constructor argument, also when a getter of another object returns it.
        (
            page("", "public function __construct(private string $part = 'x') {}")
                + " new Page('y'); new Page();",
            x_and_y,
        ),
        (
            "class Kind { public function __construct(private string $kind) {} public function kind(): string { return $this->kind; } }
             class Page { public function run(): string { return 'mail/' . (new Kind('y'))->kind() . '.html.twig'; } }".into(),
            &["mail/y.html.twig", "mail/?.html.twig"],
        ),
        // Reading these gives neither the default nor the written value.
        (page("protected static $part = 'x';", "public function set(): void { $this->part = 'y'; }"), open),
        (
            page("public string $part = 'x' { get => $this->part . 'z'; }", "public function set(): void { $this->part = 'y'; }"),
            open,
        ),
        (
            page("public string $part = 'x' { set { $this->part = 'z'; } }", "public function set(): void { $this->part = 'y'; }"),
            open,
        ),
        (
            "class Base { public string $part = 'z' { get => $this->part . 'z'; } }
             class Page extends Base { public string $part = 'x'; public function run(): string { return 'mail/' . $this->part . '.html.twig'; } }".into(),
            open,
        ),
    ];
    let cases: Vec<_> = cases
        .iter()
        .map(|(source, expected)| (source.as_str(), *expected, false))
        .collect();
    check(&cases);
}

#[test]
fn values_of_one_object_belong_to_one_class_that_it_can_have() {
    // `Child` inherits the trait but does not use it.
    let users = |body: &str| {
        format!(
            "trait Pages {{ {body} }}
             class Base {{ public function __construct(string $x) {{ strlen('base/' . $x . '.twig'); }} }}
             class Page extends Base {{ use Pages; public function __construct(string $x) {{ strlen('page/' . $x . '.twig'); }} }}
             class Child extends Page {{ public function __construct(string $x) {{ strlen('child/' . $x . '.twig'); }} }}"
        )
    };
    let kinds = "abstract class Base { public function name(string $end): string { return 'k/' . $this->part() . '.' . $end . '.twig'; } abstract public function part(): string; }
         abstract class Kind extends Base { public string $end; abstract public function end(): string; public function full(): string { return 'f/' . $this->part() . '.' . $this->end . '.twig'; } }
         class One extends Kind { public function part(): string { return 'one'; } public function end(): string { return 'one'; } }
         class Two extends Kind { public function part(): string { return 'two'; } public function end(): string { return 'two'; } }";
    let cases: Vec<(String, &[&str])> = vec![
        // One variable is the object of the call and supplies its argument.
        (
            format!("{kinds} function run(Kind $kind): string {{ return $kind->name($kind->end()); }}"),
            &[
                "k/one.one.twig", "k/one.?.twig", "k/two.two.twig", "k/two.?.twig",
                "k/?.one.twig", "k/?.two.twig", "k/?.?.twig",
                "f/one.?.twig", "f/two.?.twig", "f/?.?.twig",
            ],
        ),
        (
            "interface Kind { public function name(string $end): string; public function end(): string; }
             class One implements Kind { public function name(string $end): string { return 'one/' . $end . '.twig'; } public function end(): string { return 'a'; } }
             class Two implements Kind { public function name(string $end): string { return 'two/' . $end . '.twig'; } public function end(): string { return 'b'; } }
             function run(Kind $kind): string { return $kind->name($kind->end()); }".into(),
            &["one/a.twig", "one/?.twig", "two/b.twig", "two/?.twig"],
        ),
        // The object that is written supplies the value.
        (
            format!("{kinds} function run(Kind $kind): void {{ $kind->end = $kind->end(); }}"),
            &[
                "f/one.one.twig", "f/one.?.twig", "f/two.two.twig", "f/two.?.twig",
                "f/?.one.twig", "f/?.two.twig", "f/?.?.twig",
                "k/one.?.twig", "k/two.?.twig", "k/?.?.twig",
            ],
        ),
        // `new Page` is no `Child`.
        (
            "class Page { public string $end = 'x'; public function part(): string { return 'x'; } public function name(string $x): string { return 'n/' . $this->part() . '.' . $x . '.twig'; } }
             class Child extends Page { public string $end = 'y'; public function part(): string { return 'y'; } }
             function run(): array { return ['g/' . (new Page)->part() . '.twig', 'p/' . (new Page())->end . '.twig', (new Page)->name('a')]; }".into(),
            &[
                "g/x.twig", "g/?.twig", "p/x.twig", "p/?.twig",
                "n/x.a.twig", "n/x.?.twig", "n/y.?.twig", "n/?.a.twig", "n/?.?.twig",
            ],
        ),
        // An intersection requires every class, and a union one of them.
        (
            "interface Kind { public function part(): string; }
             interface Other {}
             class One implements Kind { public function part(): string { return 'one'; } }
             class Two implements Kind, Other { public function part(): string { return 'two'; } }
             class Three implements Other { public function part(): string { return 'three'; } }
             function both(Kind&Other $kind): string { return 'b/' . $kind->part() . '.twig'; }
             function either((Kind&Other)|Three $kind): string { return 'e/' . $kind->part() . '.twig'; }".into(),
            &["b/two.twig", "b/?.twig", "e/two.twig", "e/three.twig", "e/?.twig"],
        ),
        // `self` and `parent` in a trait belong to the class that uses it.
        (
            users("public static function make(): object { return new self('a'); }"),
            &["page/a.twig", "page/?.twig", "base/?.twig", "child/?.twig"],
        ),
        (
            users("public static function make(): object { return new parent('a'); }"),
            &["base/a.twig", "base/?.twig", "page/?.twig", "child/?.twig"],
        ),
        (
            "trait Pages { public static function one(): string { return self::page('one'); } abstract protected static function page(string $x): string; }
             class Page { use Pages; protected static function page(string $x): string { return 'p/' . $x . '.twig'; } }
             class Child extends Page { protected static function page(string $x): string { return 'c/' . $x . '.twig'; } }".into(),
            &["p/one.twig", "p/?.twig", "c/?.twig"],
        ),
        // So do private members.
        (
            "trait Pages { private function part(): string { return 'x'; } private $end = 'x'; public function run(): string { return 'm/' . $this->part() . '.' . $this->end . '.twig'; } }
             class Page { use Pages; }
             class Child extends Page { private function part(): string { return 'y'; } private $end = 'y'; }".into(),
            &["m/x.x.twig", "m/x.?.twig", "m/?.x.twig", "m/?.?.twig"],
        ),
        // One getter or property of one object has one value in a name.
        (
            "class Page {
                private $end = 'x';
                private function part(): string { return $_GET ? 'x' : $_GET['x']; }
                private function other(): string { return $_GET ? 'x' : 'y'; }
                public function set(): void { $this->end = 'y'; }
                public function run(): array { return ['g/' . $this->other() . '/' . $this->other() . '.twig', 'p/' . $this->end . '/' . $this->end . '.twig', $this->name($this->part())]; }
                private function name(string $x): string { return 'n/' . $x . '/' . $this->part() . '.twig'; }
             }".into(),
            &[
                "g/x/x.twig", "g/y/y.twig", "g/?/?.twig",
                "p/x/x.twig", "p/y/y.twig", "p/?/?.twig",
                "n/x/x.twig", "n/?/x.twig", "n/?/?.twig",
            ],
        ),
        // Also when the code of two classes reads it.
        (
            "abstract class Base {
                protected string $end = 'x';
                protected function part(): string { return $_GET ? 'x' : 'y'; }
                protected function name(string $a, string $b): string { return 'n/' . $a . $this->end . '/' . $b . $this->part() . '.twig'; }
             }
             class Page extends Base {
                public function set(): void { $this->end = 'y'; }
                public function run(): string { return $this->name($this->end, $this->part()); }
             }".into(),
            &[
                "n/xx/xx.twig", "n/xx/yy.twig", "n/xx/?.twig",
                "n/yy/xx.twig", "n/yy/yy.twig", "n/yy/?.twig",
                "n/?/xx.twig", "n/?/yy.twig", "n/?/?.twig",
                "n/?x/?x.twig", "n/?x/?y.twig", "n/?x/?.twig",
                "n/?y/?x.twig", "n/?y/?y.twig", "n/?y/?.twig",
                "n/?/?x.twig", "n/?/?y.twig",
            ],
        ),
        // No object has the abstract class itself.
        (
            "abstract class Base { public function __construct(string $x) { strlen('base/' . $x . '.twig'); } public static function make(): object { return new static('home'); } }
             class Child extends Base { public function __construct(string $x) { strlen('child/' . $x . '.twig'); } }".into(),
            &["base/?.twig", "child/home.twig", "child/?.twig"],
        ),
        // The code of the trait in `Page` does not reach a private method of `Child`.
        (
            "trait Pages { public function run(): string { return $this->page('one'); } abstract private function page(string $x): string; }
             class Page { use Pages; private function page(string $x): string { return 'p/' . $x . '.twig'; } }
             class Child extends Page { private function page(string $x): string { return 'c/' . $x . '.twig'; } }".into(),
            &["p/one.twig", "p/?.twig", "c/?.twig"],
        ),
        // A type with too many combinations of classes tells none.
        (
            format!(
                "class Kind {{ public function part(): string {{ return 'x'; }} }}
                 {} function run({} $kind): string {{ return 'k/' . $kind->part() . '.twig'; }}",
                (0..24).map(|i| format!("interface A{i} {{}} interface B{i} {{}} ")).collect::<String>(),
                (0..24).map(|i| format!("(Kind&A{i}&B{i})")).collect::<Vec<_>>().join("|"),
            ),
            &["k/?.twig"],
        ),
        // Code that PHP rejects does not stop the analysis.
        (
            "trait A { use B; }
             trait B { use A; }
             class Base { private function part(): string { return 'x'; } public function run(): string { return 'a/' . $this->part() . '.twig'; } }
             class Page extends Base { use B; }".into(),
            &["a/x.twig", "a/?.twig"],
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
    let source = |view: &str, rest: &str| {
        format!(
            "use Symfony\\Bundle\\FrameworkBundle\\Controller\\AbstractController;
            class Page extends AbstractController {{
                private function page(string $view): object {{ return $this->render({view}); }}
                {rest}
            }}"
        )
    };
    let call = |call: &str| {
        let call =
            format!("public function one(string $name): object {{ return $this->page({call}); }}");
        source("$view", &call)
    };
    let getter = source(
        "$this->view()",
        "private function view(): string { return 'one.html.twig'; }",
    );
    check(&[
        (&call("'one.html.twig'"), &["one.html.twig"], true),
        (&call("$name"), &[], true),
        (&getter, &["one.html.twig"], true),
        (
            &source("$_GET ? 'one.html.twig' : $view", ""),
            &["one.html.twig"],
            true,
        ),
        (&source("'one/' . $view", ""), &["one/?"], false),
    ]);
}

#[test]
fn the_error_renderer_names_a_page_for_each_status_code() {
    let project = Project::new("<?php");
    fs::create_dir_all(project.0.join("vendor/symfony")).unwrap();
    let renderer = |namespace: &str, page: &str| {
        format!(
            "<?php namespace {namespace}; class TwigErrorRenderer {{
                private function findTemplate(int $statusCode): string {{ return \\sprintf('@Twig/{page}%s.html.twig', $statusCode); }}
            }}"
        )
    };
    for (file, namespace, page) in [
        (
            "stock",
            "Symfony\\Bridge\\Twig\\ErrorRenderer",
            "Exception/error",
        ),
        ("other", "Acme", "Exception/error"),
        (
            "changed",
            "Symfony\\Bridge\\Twig\\ErrorRenderer",
            "Other/error",
        ),
    ] {
        fs::write(
            project.0.join(format!("vendor/symfony/{file}.php")),
            renderer(namespace, page),
        )
        .unwrap();
    }
    let mut evidence = analyze(&project);
    let complete: Vec<_> = evidence
        .template_names
        .iter()
        .filter(|name| name.text.complete().is_some())
        .collect();
    assert_eq!(complete.len(), 500);
    assert!(
        complete
            .iter()
            .all(|name| path(&name.locator) == "vendor/symfony/stock.php")
    );
    evidence.templates = ["404", "999", "599", "600", "099"]
        .map(|code| Template {
            path: format!("error{code}.html.twig"),
            names: [format!("@Twig/Exception/error{code}.html.twig")].into(),
            replaces: None,
            component_finder: None,
        })
        .into();
    let evidence = [evidence];
    let report = symgraph_graph::analyze(
        &evidence,
        &symgraph_graph::Graph::new(&evidence),
        Ok(Default::default()),
        "8.4.0".into(),
    );
    let check = report.checks.last().unwrap();
    assert_eq!((check.check, check.examined), ("templates", 2));
    let undecided: Vec<_> = report
        .undecided_templates
        .iter()
        .map(|entry| entry.subject.name.as_str())
        .collect();
    assert_eq!(
        undecided,
        [
            "error099.html.twig",
            "error600.html.twig",
            "error999.html.twig"
        ]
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

#[test]
fn a_name_keeps_its_symbol_and_the_calls_that_gave_it() {
    let project = Project::new(
        r#"<?php
namespace Demo;
use Symfony\Bridge\Twig\Attribute\Template;
return 'file.html.twig';
#[Template('class.html.twig')]
class Page extends \Symfony\Bundle\FrameworkBundle\Controller\AbstractController {
    private string $property = 'constant.html.twig';
    #[Template('attribute.html.twig')]
    function attribute() {}
    function closure() { return function () { return 'closure.html.twig'; }; }
    function first() { return $this->show('first'); }
    function second() { return array_map(fn () => $this->show('second'), [1]); }
    function show(string $page) { return $this->render('pages/' . $page . '.html.twig'); }
    function given() { return $this->outer('given.html.twig'); }
    function outer(string $name) { return $this->inner($name); }
    function inner(string $name) { return $this->render($name); }
    function omits() { return $this->defaulted(); }
    function passes() { return $this->defaulted('passed'); }
    function defaulted(string $page = 'default') { return $this->render("d/$page.twig"); }
    function name() { return 'got'; }
    function getter() { return $this->render('g/' . $this->name() . '.twig'); }
    function through(Drawer $drawer) { $drawer->draw('interface'); }
    function relayed() { $this->relay(new Pen(), 'relayed'); }
    function relay(Drawer $drawer, string $name) { $drawer->draw($name); }
    function direct(Pen $pen) { $pen->draw('direct'); }
}
interface Drawer { function draw(string $name); }
class Pen extends \Symfony\Bundle\FrameworkBundle\Controller\AbstractController implements Drawer {
    function draw(string $name) { return $this->render("w/$name.twig"); }
}
class Quill extends Pen {
    function draw(string $name) { return $this->render("q/$name.twig"); }
}
"#,
    );
    fs::write(project.0.join("src/stock.php"), STOCK).unwrap();
    let evidence = analyze(&project);
    let short = |identity: &Identity| identity.name.replace("Demo\\", "");
    let all = |identities: &BTreeSet<Identity>| {
        let names: Vec<_> = identities.iter().map(short).collect();
        names.join(" ")
    };
    let names: BTreeSet<_> = evidence
        .template_names
        .iter()
        .map(|name| match &name.origin {
            NameOrigin::Place => pattern(name),
            NameOrigin::Symbol { source, callers } => format!(
                "{} in {}: called {}; run {}",
                pattern(name),
                short(source),
                all(&callers.called),
                all(&callers.run)
            ),
            NameOrigin::Route(_) => panic!("unexpected route"),
        })
        .collect();
    let expected = [
        "attribute.html.twig in Page::attribute: called Page::attribute; run ",
        "class.html.twig in Page: called Page; run ",
        "closure.html.twig in Page::closure: called Page::closure; run ",
        "constant.html.twig in Page: called Page; run ",
        "d/?.twig in Page::defaulted: called ; run Page::defaulted",
        "d/default.twig in Page::defaulted: called Page::omits; run ",
        "d/passed.twig in Page::defaulted: called Page::passes; run ",
        "file.html.twig",
        "g/?.twig in Page::getter: called ; run Page::getter",
        "g/got.twig in Page::getter: called ; run Page::getter",
        "given.html.twig in Page::given: called Page::given; run ",
        "given.html.twig in Page::inner: called Page::given; run ",
        "pages/?.html.twig in Page::show: called ; run Page::show",
        "q/?.twig in Quill::draw: called ; run Quill::draw",
        // Mago resolves none of these calls to the override.
        "q/direct.twig in Quill::draw: called ; run ",
        "q/interface.twig in Quill::draw: called ; run ",
        "q/relayed.twig in Quill::draw: called ; run ",
        "w/?.twig in Pen::draw: called ; run Pen::draw",
        "w/direct.twig in Pen::draw: called Page::direct; run ",
        "w/interface.twig in Pen::draw: called ; run ",
        "w/relayed.twig in Pen::draw: called ; run ",
        "pages/first.html.twig in Page::show: called Page::first; run ",
        "pages/second.html.twig in Page::show: called Page::second; run ",
    ];
    assert_eq!(names, expected.map(str::to_owned).into());
}
