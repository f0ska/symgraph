use super::{Project, extract};
use std::collections::BTreeSet;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use symgraph_graph::{Evidence, Locator, MagoIssue};

fn write(project: &Project, path: &str, source: &str) {
    let path = project.0.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, source).unwrap();
}

/// A project whose Composer inputs can all be read, with the package `demo/package`.
fn project(source: &str) -> Project {
    let project = Project::new(source);
    manifest(&project, "{}");
    installed(
        &project,
        r#"{"name":"demo/package","install-path":"../demo/package","autoload":{"psr-4":{"Package\\":"src/"}}}"#,
    );
    write(&project, "vendor/demo/package/src/Empty.php", "<?php");
    project
}

fn manifest(project: &Project, development: &str) {
    let manifest =
        format!(r#"{{"autoload":{{"psr-4":{{"":"src/"}}}},"autoload-dev":{development}}}"#);
    write(project, "composer.json", &manifest);
}

fn installed(project: &Project, packages: &str) {
    let installed = format!(r#"{{"packages":[{packages}]}}"#);
    write(project, "vendor/composer/installed.json", &installed);
}

fn analyzed(project: &Project) -> Evidence {
    extract(&project.0).unwrap()
}

fn line(locator: &Locator) -> usize {
    let Locator::Php { path, line, .. } = locator else {
        panic!("PHP locator required")
    };
    assert_eq!(path, "src/app.php");
    *line as usize
}

/// Asserts that the findings are on the lines that end with `// throws`, and nowhere else.
fn assert_marked(source: &str, evidence: &Evidence) {
    assert_eq!(evidence.undecided_errors, [].into());
    let found: BTreeSet<_> = evidence
        .certain_errors
        .iter()
        .map(|issue| line(&issue.locator))
        .collect();
    let lines: Vec<_> = source.lines().collect();
    let text = |lines_found: BTreeSet<usize>| {
        lines_found
            .into_iter()
            .map(|line| lines[line - 1].trim())
            .collect::<Vec<_>>()
    };
    let marked = (1..=lines.len())
        .filter(|line| lines[line - 1].ends_with("// throws"))
        .collect();
    assert_eq!(text(found), text(marked));
}

#[test]
fn issues_keep_the_code_message_and_symbol_of_mago() {
    let source = r"<?php
namespace Demo;
use Gone\Status;
class Api {
    public function send(int $id, string $to): void {}
    public function run(Api $api, bool $mode, ?Api $item): mixed {
        $api->send(1);
        $api->send(1, null);
        // @mago-ignore analysis:too-few-arguments
        $api->send(2);
        if ($item === null) { $item->run(); }
        return $mode ? Status::OPEN : null;
    }
}
";
    let project = project(source);
    let evidence = analyzed(&project);
    let found: Vec<_> = evidence
        .certain_errors
        .iter()
        .map(
            |MagoIssue {
                 locator,
                 code,
                 message,
                 source: symbol,
             }| {
                let Locator::Php { start, end, .. } = locator else {
                    panic!("PHP locator required")
                };
                assert_eq!(symbol.name, r"Demo\Api::run");
                assert!(!message.is_empty());
                (*code, &source[*start as usize..*end as usize])
            },
        )
        .collect();
    assert_eq!(
        found,
        [
            ("too-few-arguments", "(1)"),
            ("null-argument", "null"),
            ("method-access-on-null", "$item"),
            ("non-existent-class-like", "Status"),
        ]
    );
    assert_eq!(
        evidence.certain_errors.last().unwrap().message,
        r"Class, interface, enum, or trait `Gone\Status` not found."
    );
}

/// The caller can rule out the missing case.
#[test]
fn an_incomplete_match_is_no_finding() {
    let source = r"<?php
namespace Demo;
enum Mode { case On; case Off; }
class Api {
    public function label(Mode $mode): string { return match ($mode) { Mode::On => 'on' }; }
    public function number(string $name): int { return match ($name) { 'one' => 1 }; }
}
";
    assert_marked(source, &analyzed(&project(source)));
}

#[test]
fn only_constants_of_a_missing_class_throw() {
    let source = r#"<?php
namespace Demo;
use Gone\{Guarded, Interfaced, Named, Status};
#[\Attribute] class Marker { public function __construct(mixed $value = null) {} }
trait Shared { public function run(): mixed { return Status::OPEN; } }
#[Marker(Status::OPEN)]
class Api {
    public const COPY = Status::OPEN; // throws
    /** @param \Gone\Documented $value */
    public function run($value, Status $typed): mixed {
        if (class_exists(Guarded::class)) { echo Guarded::OPEN; }
        if (\interface_exists('\Gone\Interfaced')) { echo Interfaced::OPEN; }
        if (enum_exists(enum: "Gone\\Named")) { echo Named::OPEN; }
        echo Status::class;
        if ($value instanceof Status) { return 1; }
        Status::create();
        new Status();
        echo Status::$open;
        echo self::MISSING, static::MISSING;
        return Status::OPEN ?? null; // throws
    }
}
"#;
    assert_marked(source, &analyzed(&project(source)));
}

#[test]
fn receivers_of_rejected_calls_have_a_certain_native_class() {
    let source = r"<?php
namespace Demo;
interface Runner { public function run(int $id): void; }
class Base {
    protected Api $typed;
    /** @var Api */
    protected $documented;
    /** @var Special */
    protected Api $narrowed;
    protected ?Api $nullable;
    private Api $hidden;
    public function up(int $id): void {}
    private function own(int $id): void {}
}
class Child extends Base {}
class Api extends Base implements Runner {
    public function run(int $id): void {}
    public function two(int $id, string $to = 'x', int ...$more): void {}
    public function skipped(int $optional = 1, int $id): void {}
    public static function make(int $id): static { return new static(); }
    private function local(int $id): void {}
    public function calls(Api $api, ?Api $maybe, Runner $runner, Api|Special $either, Runner&Base $both, $untyped): void {
        $this->run(); // throws
        $this?->run(); // throws
        $this->up(); // throws
        $this->local(); // throws
        self::make(); // throws
        Api::make(); // throws
        parent::up(); // throws
        static::make();
        (new Api())->run(); // throws
        (new static())->run();
        $this->typed->run(); // throws
        $this->documented->run();
        $this->narrowed->run();
        $this->nullable->run(); // throws
        $this->nullable?->run();
        $this->hidden->run();
        $api->run(); // throws
        $api?->run(); // throws
        $maybe->run(); // throws
        $maybe?->run();
        $runner->run(); // throws
        $either->run(); // throws
        $both->run(); // throws
        $untyped->run();
        $api->two(to: 'x'); // throws
        $api->two(id: 1);
        $api->skipped(1); // throws
        $api->skipped(id: 1);
        $api->run(...[]);
        $api->run(...);
        $made = Api::make(1); $made->run();
        foreach ([$api] as $each) { $each->run(); }
        $closure = function () { $this->run(); self::make(); };
        $arrow = fn(Api $own) => $own->run(); // throws
        $class = new class extends Api { public function go(): void { $this->run(); } }; // throws
        helper();
        new Needs();
    }
    /** @param Special $special */
    public function documented(Api $special): void { $special->run(); }
}
class Special extends Api {}
class Needs { public function __construct(int $id) {} }
function helper(int $id): void {}
trait Shared { public function call(Api $api): void { $api->run(); } }
/** @method void magic(int $id) */
class Magic { public function __call(string $name, array $arguments): mixed { return null; } private function secret(int $id): void {} }
function magic(Magic $magic): void { $magic->magic(); $magic->secret(); }
";
    assert_marked(source, &analyzed(&project(source)));
}

#[test]
fn a_parameter_that_can_change_is_no_certain_receiver() {
    let source = r"<?php
namespace Demo;
class Api { public function run(int $id): void {} public function other(mixed $by, mixed &$reference): void {} }
function fill(mixed &$value): void {}
function read(mixed $value): void {}
function kept(Api $a, Api $b, Api $c, Api $d): void {
    read($a); $a->other($b, $d); $c->field = 1; new \ArrayObject([$c]); $copy = $c;
    $inner = function () use ($a) { $a = null; };
    $a->run(); // throws
    $b->run(); // throws
    $c->run(); // throws
    $d->run();
}
function assigned(Api $a): void { $a->run(); $a = null; }
function destructured(Api $a): void { $a->run(); [$b, [$a]] = [1, [2]]; }
function iterated(Api $a): void { $a->run(); foreach ([1] as $a) {} }
function filled(Api $a): void { $a->run(); fill($a); }
function named(Api $a): void { $a->run(); fill(value: $a); }
function unresolved(Api $a, $unknown): void { $a->run(); $unknown->take($a); }
function referenced(Api $a): void { $b = &$a; $a->run(); }
function captured(Api $a): void { $b = function () use (&$a) {}; $a->run(); }
function reference(Api &$a): void { $a->run(); }
function variadic(Api ...$a): void { $a->run(); }
function extracted(Api $a, array $values): void { extract($values); $a->run(); }
function included(Api $a): void { include 'other.php'; $a->run(); }
function nested(Api $a, string $name): void { $$name = 1; $a->run(); }
";
    assert_marked(source, &analyzed(&project(source)));
}

#[test]
fn null_is_rejected_by_native_types_of_application_methods() {
    let source = r"<?php
namespace Demo;
class Api {
    public function int(int $id): void {}
    /** @param int $id */
    public function documented($id): void {}
    public function nullable(?int $id, int|null $other = 1): void {}
    public function rest(int $id, string ...$more): void {}
    public function call(Api $api, Seek $seek, \ArrayIterator $vendor): void {
        $api->int(null); // throws
        $api->int(id: (null)); // throws
        $null = null; $api->int($null);
        $api->documented(null);
        $api->nullable(null, null);
        $api->rest(1, 'x', null); // throws
        $seek->seek(null);
        $vendor->seek(null);
    }
}
interface Seek { public function seek(int $offset): void; }
class Items extends \ArrayIterator implements Seek {}
";
    assert_marked(source, &analyzed(&project(source)));
}

#[test]
fn every_override_that_can_run_must_reject_the_call() {
    let source = r"<?php
namespace Demo;
abstract class Open { public function run(int $id): void {} final public function last(int $id): void {} }
abstract class Closed { public function run(int $id): void {} }
final class Sealed { public function run(int $id): void {} }
class Accepts extends Open { public function run(int $id = 1): void {} }
class Rejects extends Closed { public function run(int $renamed, int $more = 1): void {} }
function call(Open $open, Closed $closed, Sealed $sealed): void {
    $open->run();
    $open->last(); // throws
    $closed->run(); // throws
    $sealed->run(); // throws
}
class Shadow {
    private function run(int $id = 1): void {}
    public function call(ShadowChild $child): void { $child->run(); }
}
class ShadowChild extends Shadow { public function run(int $id): void {} }
";
    let project = project(source);
    assert_marked(source, &analyzed(&project));

    // Mago keeps one declaration of a class that a condition declares twice.
    let accepting = "class Double extends Closed { public function run(int $id = 1): void {} }";
    let doubles = [accepting, "class Double {}"];
    for [first, second] in [doubles, [doubles[1], doubles[0]]] {
        let vendor = format!("<?php namespace Demo; if (X) {{ {first} }} else {{ {second} }}");
        write(&project, "vendor/demo/package/src/Double.php", &vendor);
        let lines: Vec<_> = analyzed(&project)
            .certain_errors
            .iter()
            .map(|issue| line(&issue.locator))
            .collect();
        assert_eq!(lines, [10, 12]);
    }
}

#[test]
fn a_condition_in_the_function_proves_an_empty_receiver() {
    let source = r"<?php
namespace Demo;
class Item { public ?Item $next = null; public function name(): string { return ''; } public function count(): int { return 0; } }
function find(): ?Item { return null; }
function change(?Item &$item): void {}
class Filter { public function run(int $id): void {} }
class Finder extends Filter { public function run(int $id, ?Item &$found = null): void { $found = new Item(); } }
class Reader { public function run(int $id): void {} }
class Api {
    private ?Item $item = null;
    public function after(): void {
        $x = find(); if ($x) { return; } echo 1; $x->name(); // throws
    }
    public function thrown(?Item $x): void {
        if ($x !== null) throw new \Exception(); if (find()) { $x->name(); } // throws
    }
    public function otherwise(?Item $x, bool $y): void {
        if ($x) { $x = null; } elseif ($y) { $x = new Item(); } else { $x->name(); } // throws
    }
    public function negated(?Item $x): void { if (!$x) { $x->name(); } } // throws
    public function emptied(?Item $x): void { if (empty($x)) { try { $x->name(); } finally {} } } // throws
    public function identical(?Item $x): void { if ($x === null) { $x->count(); } } // throws
    public function skipped(array $items): void {
        foreach ($items as $item) { $x = find(); if ($x) { continue; } $x->name(); } // throws
    }
    public function closure(): void {
        $run = function (?Item $x) { if (!$x) { $x->name(); } }; // throws
    }
    public function falsyObject(?Item $x): void { if (!$x) { $x->count(); } }
    public function nullsafe(?Item $x): void { if (!$x) { $x?->name(); } }
    public function property(): void { if (!$this->item) { $this->item->name(); } }
    public function instance(?Item $x): void { if (!$x instanceof Item) { $x->name(); } }
    public function reversed(?Item $x): void { if (null === $x) { $x->name(); } }
    public function combined(?Item $x, bool $y): void { if (!$x && $y) { $x->name(); } }
    public function assigned(): void { $x = null; $x->name(); }
    public function notLeft(?Item $x): void { if ($x) { echo 1; } if (!$x) {} $x?->name(); }
    public function inElseif(?Item $x, bool $y): void { if ($y) {} elseif (!$x) { $x->name(); } }
    public function rebound(?Item $x): void { if (!$x) { $x = null; $x->name(); } }
    public function reboundInElseif(?Item $x): void { if ($x) {} elseif ($x = find()) {} else { $x->name(); } }
    public function reboundInLoop(?Item $x, array $items): void {
        if ($x) { return; }
        foreach ($items as $item) { if ($item) { $x->name(); } $x = find(); if ($x) { $x = null; } }
    }
    public function referenced(?Item $x): void { $y = &$x; if (!$x) { $x->name(); } }
    public function changed(?Item $x): void { if (!$x) { change($x); $x = null; if (!$x) { $x->name(); } } }
    public function filled(Filter|Finder $filter, ?Item $x): void { if (!$x) { $filter->run(1, $x); $x->name(); } }
    public function kept(Reader $reader, ?Item $x): void { if (!$x) { $reader->run(1, $x); $x->name(); } } // throws
    public function captured(?Item $x): void { $run = function () use (&$x) { if (!$x) { $x->name(); } }; }
    public function shared(): void { static $x; if (!$x) { $x->name(); } }
    public function globally(): void { global $x; if ($x === null) { $x->name(); } }
}
";
    assert_marked(source, &analyzed(&project(source)));
}

const EVERY_RULE: &str = r"<?php
namespace Demo;
use Gone\Status;
class Api { public function run(int $id): void {} }
final class Sealed { public function run(int $id): void {} public function own(): string { return ''; } }
function missing(): mixed { return Status::OPEN; }
function open(Api $api): void { $api->run(); }
function sealed(Sealed $sealed): void { $sealed->run(); }
function named(): void { (new Api())->run(); }
function falsy(?Sealed $x): void { if (!$x) { $x->own(); } }
function null(?Sealed $x): void { if ($x === null) { $x->own(); } }
";

/// The lines of the findings and of the undecided candidates.
fn decided(project: &Project) -> (Vec<usize>, Vec<usize>) {
    let evidence = analyzed(project);
    let undecided = evidence.undecided_errors.iter().map(|entry| {
        assert_eq!(entry.reason, "class_declaration_unread");
        assert!(entry.source.is_some());
        line(entry.locator.as_ref().unwrap())
    });
    (
        evidence
            .certain_errors
            .iter()
            .map(|issue| line(&issue.locator))
            .collect(),
        undecided.collect(),
    )
}

#[test]
fn unread_php_leaves_candidates_that_depend_on_a_class_undecided() {
    let every = (vec![6, 7, 8, 9, 10, 11], vec![]);
    let unread = (vec![8, 9, 11], vec![6, 7, 10]);
    let package = r#"{"name":"demo/package","install-path":"../demo/package","autoload":{"psr-4":{"Package\\":"src/"}}}"#;

    let project = project(EVERY_RULE);
    assert_eq!(decided(&project), every);

    for (other, expected) in [
        (
            r#"{"name":"demo/meta","type":"metapackage","install-path":null}"#,
            &every,
        ),
        (r#"{"name":"demo/gone","type":"library"}"#, &unread),
        (
            r#"{"name":"demo/other","install-path":"../demo/package","autoload":{"classmap":["missing/"]}}"#,
            &every,
        ),
        (
            r#"{"name":"demo/other","install-path":"../demo/package","autoload":{"classmap":["../../../src/"]}}"#,
            &unread,
        ),
    ] {
        installed(&project, &format!("{package},{other}"));
        assert_eq!(decided(&project), *expected, "{other}");
    }
    installed(&project, package);

    for (development, expected) in [
        (
            r#"{"psr-4":{"Tests\\":["missing/","vendor/missing/"]}}"#,
            &every,
        ),
        (r#"{"files":["src"]}"#, &unread),
        (
            r#"{"psr-4":{"Tests\\":"vendor/demo/package/src/Empty.php"}}"#,
            &unread,
        ),
    ] {
        manifest(&project, development);
        assert_eq!(decided(&project), *expected, "{development}");
    }

    // The mode of a file or directory in the tests and among the helpers of a dependency.
    write(&project, "tests/Some.php", "<?php");
    write(
        &project,
        "vendor/demo/package/tests/closed/Some.php",
        "<?php",
    );
    let paths = r#"{"psr-4":{"Tests\\":["tests/","vendor/demo/package/tests/"]}}"#;
    manifest(&project, paths);
    assert_eq!(decided(&project), every);
    for (path, open) in [
        ("tests/Some.php", 0o600),
        ("vendor/demo/package/tests/closed", 0o700),
        ("vendor/demo/package/tests/closed/Some.php", 0o600),
    ] {
        let mode = |mode| {
            fs::set_permissions(project.0.join(path), fs::Permissions::from_mode(mode)).unwrap();
        };
        mode(0o000);
        let found = decided(&project);
        mode(open);
        assert_eq!(found, unread, "{path}");
    }

    // Extraction follows no link in a package.
    let link = project.0.join("vendor/demo/package/src/Link.php");
    symlink(project.0.join("src/app.php"), &link).unwrap();
    assert_eq!(decided(&project), every);
    fs::remove_file(&link).unwrap();
    write(&project, "vendor/demo/package/other/Unread.php", "<?php");
    symlink(project.0.join("vendor/demo/package/other"), &link).unwrap();
    assert_eq!(decided(&project), unread);
    fs::remove_file(&link).unwrap();
    assert_eq!(decided(&project), every);
}

#[test]
fn a_file_with_a_parse_error_hides_only_the_classes_that_it_names() {
    let project = project(EVERY_RULE);
    manifest(
        &project,
        r#"{"psr-4":{"Tests\\":["tests/","vendor/demo/package/tests/"]}}"#,
    );
    for path in [
        "src/Broken.php",
        "tests/Broken.php",
        "vendor/demo/package/src/Broken.php",
        "vendor/demo/package/tests/Broken.php",
    ] {
        for (source, expected) in [
            ("class ApiDouble extends ApiBase { STATUSES", vec![]),
            ("class Other extends \\Demo\\aPI {", vec![7]),
            ("class STATUS {", vec![6]),
            ("class Other extends \\SimpleXMLElement {", vec![10]),
        ] {
            write(&project, path, &format!("<?php {source}"));
            assert_eq!(decided(&project).1, expected, "{path} {source}");
        }
        fs::remove_file(project.0.join(path)).unwrap();
    }
}

#[test]
fn development_php_and_dependency_helpers_only_remove_candidates() {
    let project = project(EVERY_RULE);
    let every: Vec<_> = vec![6, 7, 8, 9, 10, 11];
    write(&project, "tests/Some.php", "<?php");
    write(&project, "vendor/demo/package/tests/Some.php", "<?php");
    for (path, development) in [
        ("tests/Double.php", r#"{"psr-4":{"Tests\\":"tests/"}}"#),
        // No `autoload-dev` file of the project itself.
        (
            "vendor/demo/package/tests/Double.php",
            r#"{"classmap":["vendor/*/package/tests"]}"#,
        ),
    ] {
        manifest(&project, development);
        for (source, removed) in [
            ("namespace Gone; enum Status { case OPEN; }", 6),
            ("class_alias(\\Demo\\Api::class, 'Gone\\Status');", 6),
            (
                "class Double extends \\Demo\\Api { public function run(int $id = 1): void {} }",
                7,
            ),
            (
                "class Xml extends \\SimpleXMLElement { public function own(): string { return ''; } }",
                10,
            ),
            (
                "class Xml extends \\SimpleXMLElement { public function __call($a, $b) { return ''; } }",
                10,
            ),
        ] {
            write(&project, path, &format!("<?php {source}"));
            let expected: Vec<_> = every
                .iter()
                .copied()
                .filter(|&line| line != removed)
                .collect();
            assert_eq!(decided(&project), (expected, vec![]), "{path} {source}");
        }
        fs::remove_file(project.0.join(path)).unwrap();
    }

    // Helpers change no other check and are not counted.
    write(
        &project,
        "vendor/demo/package/tests/Double.php",
        "<?php class Double { /** @deprecated */ function old() { $this->old(); } }",
    );
    write(
        &project,
        "vendor/demo/package/tests/Broken.php",
        "<?php class {",
    );
    write(
        &project,
        "tests/Uses.php",
        "<?php function uses(Double $a) { $a->old(); \\Gone\\Status::OPEN; }",
    );
    manifest(
        &project,
        r#"{"psr-4":{"Tests\\":["tests/","vendor/demo/package/tests/"]}}"#,
    );
    let evidence = analyzed(&project);
    assert!(evidence.deprecations.is_empty());
    assert!(evidence.development_gaps.is_empty());
    assert_eq!(evidence.development_files, 2);
    assert_eq!(evidence.certain_errors.len(), every.len());
}

#[test]
fn a_union_of_a_class_and_its_descendant_is_one_receiver() {
    let source = r"<?php
namespace Demo;
class Api { final public function run(string $value): void {} }
class Middle extends Api {}
class Special extends Middle {}
interface Marked {}
class Other { final public function run(string $value): void {} }
class Between extends Other {}
if (rand()) { class Twice extends Between {} } else { class Twice { public function run(): void {} } }
function merged(Api|Special $api): void { $api->run(); } // throws
function intersection(Api|(Special&Marked) $api): void { $api->run(); } // throws
function repeated(Other|Twice $api): void { $api->run(); }
class Open { public function run(string $value): void {} }
if (rand()) { trait Compat {} } else { trait Compat { public function run(string $value = ''): void {} } }
class Composed extends Open { use Compat; }
function composed(Open|Composed $api): void { $api->run(); }
";
    assert_marked(source, &analyzed(&project(source)));
}
