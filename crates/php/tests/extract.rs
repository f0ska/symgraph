#[path = "extract/certain_errors.rs"]
mod certain_errors;
#[path = "extract/construction.rs"]
mod construction;
#[path = "extract/deprecations.rs"]
mod deprecations;
#[path = "extract/entity_nullability.rs"]
mod entity_nullability;
#[path = "extract/event_dispatcher.rs"]
mod event_dispatcher;
#[path = "extract/messenger.rs"]
mod messenger;
#[path = "extract/routes.rs"]
mod routes;
#[path = "extract/template_names.rs"]
mod template_names;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use symgraph_graph::{ConstructorSlot, ConstructorTarget, ConstructorWiring, ScalarKind};
use symgraph_graph::{Evidence, Locator, Relation, Resolution, Role, SourceFailure};
use symgraph_php::TargetVersion;

struct Project(PathBuf);

impl Project {
    fn new(source: &str) -> Self {
        static SEQUENCE: AtomicUsize = AtomicUsize::new(0);
        let root = std::env::temp_dir().join(format!(
            "symgraph-php-{}-{}",
            std::process::id(),
            SEQUENCE.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&root).unwrap();
        fs::create_dir(root.join("src")).unwrap();
        fs::write(root.join("src/app.php"), source).unwrap();
        Self(root)
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

/// Extracts for the default version.
fn extract_with_wiring(root: &Path, wiring: &ConstructorWiring) -> Result<Evidence, SourceFailure> {
    symgraph_php::extract(root, wiring, TargetVersion::default())
}

fn extract(root: &Path) -> Result<Evidence, SourceFailure> {
    extract_with_wiring(root, &Default::default())
}

#[test]
fn call_sites_distinguish_declarations_candidates_and_callable_creation() {
    let source = r#"<?php
namespace Demo;
interface Runner { public function run(?string $value = null, ?string $detail = null): void; }
class ParentRunner implements Runner {
    public function run(?string $value = null, ?string $detail = null): void {}
    public function __invoke(): void {}
    public static function staticRun(string ...$values): void {}
    private function hidden(): void {}
}
class ChildRunner extends ParentRunner {}
class GrandchildRunner extends ChildRunner {}
class SiblingRunner extends ParentRunner {}
class OverrideRunner extends ParentRunner { public function run(?string $value = null, ?string $detail = null): void {} }
class OtherRunner implements Runner { public function run(?string $value = null, ?string $detail = null): void {} }
function helper(string $value, ?string $detail = null): void {}
function useRunner(Runner $runner, ChildRunner|OtherRunner $union, string $selector, ParentRunner $open, ChildRunner|SiblingRunner $shared, ChildRunner|GrandchildRunner $merged): void {
    $runner->run($selector, "first\n");
    $runner->run(value: "named");
    $runner->run(...);
    $union->run();
    ChildRunner::staticRun("prefix", ...["unpacked"]);
    $runner->$selector();
    $known = "inferred";
    helper($known, detail: "named");
    strlen('stub');
    (new ParentRunner())->run();
    (new ParentRunner())?->run("");
    $open->run();
    $shared->run();
    $merged->run();
}
"#;
    let project = Project::new(source);
    let evidence = extract(&project.0).unwrap();
    let inherited: Vec<_> = evidence
        .inherited_methods
        .iter()
        .filter(|method| method.receiver.name.starts_with("Demo\\"))
        .map(|method| {
            (
                method.receiver.name.as_str(),
                method.declaration.name.as_str(),
            )
        })
        .collect();
    assert_eq!(
        inherited,
        [
            (
                "Demo\\ChildRunner::__invoke",
                "Demo\\ParentRunner::__invoke"
            ),
            ("Demo\\ChildRunner::run", "Demo\\ParentRunner::run"),
            (
                "Demo\\ChildRunner::staticRun",
                "Demo\\ParentRunner::staticRun"
            ),
            (
                "Demo\\GrandchildRunner::__invoke",
                "Demo\\ParentRunner::__invoke"
            ),
            ("Demo\\GrandchildRunner::run", "Demo\\ParentRunner::run"),
            (
                "Demo\\GrandchildRunner::staticRun",
                "Demo\\ParentRunner::staticRun"
            ),
            (
                "Demo\\OverrideRunner::__invoke",
                "Demo\\ParentRunner::__invoke"
            ),
            (
                "Demo\\OverrideRunner::staticRun",
                "Demo\\ParentRunner::staticRun"
            ),
            (
                "Demo\\SiblingRunner::__invoke",
                "Demo\\ParentRunner::__invoke"
            ),
            ("Demo\\SiblingRunner::run", "Demo\\ParentRunner::run"),
            (
                "Demo\\SiblingRunner::staticRun",
                "Demo\\ParentRunner::staticRun"
            ),
        ]
    );
    let calls: Vec<_> = evidence
        .occurrences
        .iter()
        .filter(|item| item.relation == Relation::Calls && item.source.name == "Demo\\useRunner")
        .collect();
    let snippets: Vec<_> = calls
        .iter()
        .map(|item| {
            let Locator::Php {
                path,
                start,
                end,
                line,
            } = &item.locator
            else {
                panic!("PHP locator required")
            };
            assert_eq!(path, "src/app.php");
            assert_eq!(
                *line as usize,
                1 + source.as_bytes()[..*start as usize]
                    .iter()
                    .filter(|&&byte| byte == b'\n')
                    .count()
            );
            &source[*start as usize..*end as usize]
        })
        .collect();
    assert_eq!(
        snippets,
        [
            r#"$runner->run($selector, "first\n")"#,
            r#"$runner->run(value: "named")"#,
            "$union->run()",
            r#"ChildRunner::staticRun("prefix", ...["unpacked"])"#,
            "$runner->$selector()",
            r#"helper($known, detail: "named")"#,
            "strlen('stub')",
            "(new ParentRunner())->run()",
            r#"(new ParentRunner())?->run("")"#,
            "$open->run()",
            "$shared->run()",
            "$merged->run()"
        ]
    );
    for (index, expected) in [
        (0, vec![None, Some("first\n")]),
        (1, vec![]),
        (3, vec![Some("prefix")]),
        (5, vec![Some("inferred")]),
        (8, vec![Some("")]),
    ] {
        assert_eq!(
            calls[index]
                .call_arguments
                .iter()
                .map(Option::as_deref)
                .collect::<Vec<_>>(),
            expected
        );
    }
    assert!(
        evidence
            .occurrences
            .iter()
            .filter(|occurrence| occurrence.relation != Relation::Calls)
            .all(|occurrence| occurrence.call_arguments.is_empty())
    );
    for occurrence in &calls[..2] {
        assert!(
            occurrence
                .targets
                .iter()
                .any(|target| target.identity.name == "Demo\\Runner::run"
                    && target.role == Some(Role::Declared))
        );
        assert!(
            occurrence
                .targets
                .iter()
                .any(|target| target.identity.name == "Demo\\OtherRunner::run"
                    && target.role == Some(Role::Candidate))
        );
    }
    assert_eq!(calls[2].targets.len(), 2);
    let shared_declaration = &calls[10].targets[0];
    assert_eq!(calls[10].targets.len(), 1);
    assert_eq!(shared_declaration.identity.name, "Demo\\ParentRunner::run");
    assert_eq!(shared_declaration.role, Some(Role::Declared));
    assert_eq!(shared_declaration.resolution, Resolution::Possible);
    // A union of a class and its child is the class.
    assert_eq!(calls[11].targets.len(), 1);
    assert_eq!(calls[11].targets[0].identity, shared_declaration.identity);
    assert_eq!(calls[11].targets[0].resolution, Resolution::Resolved);
    assert_eq!(
        calls[3].targets[0].identity.name,
        "Demo\\ParentRunner::staticRun"
    );
    assert!(calls[4].targets.is_empty());
    assert_eq!(calls[5].targets[0].identity.name, "Demo\\helper");
    assert_eq!(calls[6].targets[0].identity.name, "strlen");
    for call in &calls[7..9] {
        assert_eq!(call.targets.len(), 1);
        assert_eq!(call.targets[0].identity.name, "Demo\\ParentRunner::run");
        assert_eq!(call.targets[0].role, Some(Role::Declared));
    }
    assert!(
        calls[9]
            .targets
            .iter()
            .any(|target| target.identity.name == "Demo\\OverrideRunner::run"
                && target.role == Some(Role::Candidate)
                && target.resolution == Resolution::Possible)
    );
}

#[test]
fn calls_reach_methods_that_only_descendants_declare() {
    let source = r#"<?php
namespace Demo;
interface User { public function name(): string; }
abstract class Base implements User {
    public function name(): string { return ''; }
    abstract public function plan(): void;
    public function run(): void { $this->own(); }
}
class Real extends Base {
    public function plan(): void {}
    public function id(): int { return 1; }
    private function secret(): void {}
    protected function own(): void {}
}
final class Heir extends Real {}
class Magic { public function __call(string $name, array $arguments): mixed { return null; } }
class Known extends Magic { public function id(): int { return 1; } }
class Plain {}
class Rich extends Plain { public function id(): int { return 1; } public static function make(): void {} }
/** @method int id() */
interface Documented {}
class Implemented implements Documented { public function id(): int { return 1; } }
/** @method int documented() */
class Undeclared extends Plain {}
function calls(User $user, User|Real $union, Magic $magic, Plain|Real $mixed, Documented $documented, Plain $plain): void {
    $user->id();
    $user->ID();
    $union->id();
    $mixed->id();
    $user->secret();
    $user->missing();
    $magic->id();
    (new Plain())->id();
    $documented->id();
    $plain->documented();
    $plain::make();
    Plain::make();
    $plain->id(...);
    $plain::make(...);
}
class Order {
    public function run(): void {}
    public static function make(): void {}
    public static function create(): void { static::build(); static::make(); self::make(); }
}
class Paid extends Order {
    public function run(): void {}
    public static function make(): void {}
    protected static function build(): void {}
}
interface Member {}
interface HasId { public function id(): int; }
class Other implements Member { public function id(): int { return 2; } public function code(): int { return 2; } }
class Both implements Member, HasId { public function id(): int { return 3; } public function code(): int { return 3; } }
/** @param class-string<Order> $name */
function forms(Order|Paid $order, Member&HasId $both, Plain|Rich $rich, string $name): void {
    $order->run();
    $order->run(...);
    $order::make();
    $order::make(...);
    $name::make();
    $both->id();
    $both->code();
    $method = 'id';
    $rich->$method();
    $rich->{'id'}();
}
"#;
    let project = Project::new(source);
    let evidence = extract(&project.0).unwrap();
    let calls: Vec<Vec<_>> = evidence
        .occurrences
        .iter()
        .filter(|item| {
            let Locator::Php { start, end, .. } = item.locator else {
                panic!("PHP locator required")
            };
            item.relation == Relation::Calls
                || source[start as usize..end as usize].ends_with("(...)")
        })
        .map(|item| {
            item.targets
                .iter()
                .map(|target| {
                    (
                        target.identity.name.as_str(),
                        target.resolution,
                        target.role.unwrap(),
                    )
                })
                .collect()
        })
        .collect();
    let candidate = |name| (name, Resolution::Possible, Role::Candidate);
    let resolved = |name| (name, Resolution::Resolved, Role::Declared);
    let make = vec![resolved("Demo\\Order::make"), candidate("Demo\\Paid::make")];
    assert_eq!(
        calls,
        [
            vec![candidate("Demo\\Real::own")],
            vec![candidate("Demo\\Real::id")],
            vec![candidate("Demo\\Real::id")],
            vec![candidate("Demo\\Real::id")],
            vec![
                ("Demo\\Real::id", Resolution::Possible, Role::Declared),
                candidate("Demo\\Rich::id"),
            ],
            vec![],
            vec![],
            vec![candidate("Demo\\Known::id")],
            vec![],
            vec![candidate("Demo\\Implemented::id")],
            vec![],
            vec![candidate("Demo\\Rich::make")],
            vec![],
            vec![candidate("Demo\\Rich::id")],
            vec![candidate("Demo\\Rich::make")],
            vec![candidate("Demo\\Paid::build")],
            make.clone(),
            vec![resolved("Demo\\Order::make")],
            vec![resolved("Demo\\Order::run"), candidate("Demo\\Paid::run")],
            vec![resolved("Demo\\Order::run"), candidate("Demo\\Paid::run")],
            make.clone(),
            make.clone(),
            make,
            vec![candidate("Demo\\Both::id"), resolved("Demo\\HasId::id")],
            vec![candidate("Demo\\Both::code")],
            vec![candidate("Demo\\Rich::id")],
            vec![candidate("Demo\\Rich::id")],
        ]
    );
}

#[test]
fn composer_vendor_signatures_support_generic_application_receivers() {
    let project = Project::new(
        r#"<?php
namespace Demo;
use Pkg\Boxed;
function fromBox(Boxed $box): void {
    $box->first()->work();
}
"#,
    );
    fs::write(
        project.0.join("composer.json"),
        r#"{"config":{"vendor-dir":"deps"}}"#,
    )
    .unwrap();
    fs::create_dir_all(project.0.join("deps/composer")).unwrap();
    fs::create_dir_all(project.0.join("deps/demo/package/src")).unwrap();
    fs::write(project.0.join("deps/composer/installed.json"), r#"{"packages":[{"name":"demo/package","install-path":"../demo/package","autoload":{"psr-4":{"Pkg\\":"src/"}}}]}"#).unwrap();
    fs::write(
        project.0.join("deps/demo/package/src/library.php"),
        r#"<?php
namespace Pkg;
/** @template T */
class BaseBox { /** @return T */ public function first() {} }
/** @extends BaseBox<Worker> */
class Boxed extends BaseBox {}
class Worker { public function work(): void {} }
"#,
    )
    .unwrap();
    let evidence = extract(&project.0).unwrap();
    let calls: Vec<_> = evidence
        .occurrences
        .iter()
        .filter(|item| item.relation == Relation::Calls)
        .collect();
    assert_eq!(calls.len(), 2);
    for target in ["Pkg\\BaseBox::first", "Pkg\\Worker::work"] {
        assert!(
            calls
                .iter()
                .any(|call| call.targets.iter().any(|item| item.identity.name == target))
        );
    }
    let worker = evidence
        .declarations
        .iter()
        .find(|item| item.identity.name == "Pkg\\Worker::work")
        .unwrap();
    assert!(matches!(
        &worker.locator,
        Some(Locator::Php { path, line: 7, .. }) if path == "deps/demo/package/src/library.php"
    ));
    assert_eq!(evidence.coverage[0].counts["vendor_files"], 1);
    assert_eq!(
        evidence.application_files,
        ["src/app.php".to_owned()].into()
    );
    assert!(
        evidence
            .inherited_methods
            .iter()
            .any(|method| method.receiver.name == "Pkg\\Boxed::first"
                && method.declaration.name == "Pkg\\BaseBox::first")
    );
}

#[test]
fn composer_application_roots_select_body_occurrences_across_mapping_forms() {
    let project = Project::new("<?php namespace Ignored; function hidden() { strlen('src'); }");
    let files = [
        ("bundles/first/src/body.php", "First"),
        ("bundles/first/src/deep/body.inc", "FirstNested"),
        ("bundles/second/src/body.php", "Second"),
        ("legacy/body.php", "Legacy"),
        ("library/direct.inc", "Direct"),
        ("bootstrap", "Bootstrap"),
        ("manual/body.php", "Manual"),
        ("bundles/no-src/body.php", "Unmatched"),
        ("dev/body.php", "Dev"),
    ];
    for (path, namespace) in files {
        let path = project.0.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(
            path,
            format!("<?php namespace {namespace}; function run() {{ strlen('body'); }}"),
        )
        .unwrap();
    }
    fs::write(
        project.0.join("composer.json"),
        r#"{"autoload":{
            "psr-4":{"Unrelated":["bundles/first/src","manual"],"":"legacy"},
            "psr-0":{"Other":"legacy"},
            "classmap":["bundles/*/src","missing/*/src","library/direct.inc","../outside",42],
            "files":["bootstrap"],
            "exclude-from-classmap":["**"]
        },"autoload-dev":{"psr-4":{"":"dev"}}}"#,
    )
    .unwrap();
    let expected = [
        "bootstrap",
        "bundles/first/src",
        "bundles/second/src",
        "legacy",
        "library/direct.inc",
        "manual",
    ];
    for remove_src in [false, true] {
        if remove_src {
            fs::remove_dir_all(project.0.join("src")).unwrap();
        }
        let evidence = extract(&project.0).unwrap();
        let coverage = &evidence.coverage[0];
        assert_eq!(coverage.roots, expected);
        assert_eq!(coverage.counts["application_files"], 7);
        assert_eq!(
            coverage
                .gaps
                .iter()
                .filter(|gap| {
                    gap.reason == "composer_application_root_unavailable" && gap.locator.is_none()
                })
                .count(),
            3
        );
        assert!(
            !coverage
                .gaps
                .iter()
                .any(|gap| gap.reason == "missing_src_root")
        );
        let mut paths = call_paths(&evidence);
        paths.sort_unstable();
        let mut expected_files: Vec<_> = files[..7].iter().map(|(path, _)| *path).collect();
        expected_files.sort_unstable();
        assert_eq!(paths, expected_files);
    }
}

fn call_paths(evidence: &symgraph_graph::Evidence) -> Vec<&str> {
    evidence
        .occurrences
        .iter()
        .filter_map(|item| match &item.locator {
            Locator::Php { path, .. } if item.relation == Relation::Calls => Some(path.as_str()),
            _ => None,
        })
        .collect()
}

#[cfg(unix)]
#[test]
fn composer_broad_root_keeps_installed_packages_vendor_until_explicitly_mapped() {
    use std::os::unix::fs::symlink;

    let project = Project::new(
        "<?php namespace Demo; function run(\\Vendor\\Worker $worker) { $worker->work(); }",
    );
    for parent in [
        "deps/composer",
        "deps/vendor",
        "bundles/local/src",
        "bundles/local/extra",
    ] {
        fs::create_dir_all(project.0.join(parent)).unwrap();
    }
    symlink("../../bundles/local", project.0.join("deps/vendor/local")).unwrap();
    symlink("deps/vendor/local", project.0.join("package-alias")).unwrap();
    fs::write(
        project.0.join("deps/composer/installed.json"),
        r#"{"packages":[{"name":"vendor/local","autoload":{"psr-4":{"Vendor":["src","extra"]}}}]}"#,
    )
    .unwrap();
    fs::write(
        project.0.join("bundles/local/src/work.php"),
        r"<?php namespace Vendor; class Worker { function work() { strlen('work'); } }",
    )
    .unwrap();
    fs::write(
        project.0.join("bundles/local/extra/sibling.php"),
        r"<?php namespace Vendor; function sibling() { strlen('sibling'); }",
    )
    .unwrap();
    symlink("bundles/local/extra", project.0.join("local-alias")).unwrap();
    for explicit in [None, Some("bundles/local/src"), Some("bundles")] {
        let mut paths = vec![".", "deps/vendor/local/src", "package-alias/src", "missing"];
        if let Some(root) = explicit {
            paths.push(root);
        }
        let manifest =
            serde_json::json!({"config":{"vendor-dir":"deps"},"autoload":{"psr-4":{"":paths}}});
        fs::write(project.0.join("composer.json"), manifest.to_string()).unwrap();
        let evidence = extract(&project.0).unwrap();
        let coverage = &evidence.coverage[0];
        let mut expected_roots = vec!["."];
        let mut expected_paths = vec!["src/app.php"];
        if let Some(root) = explicit {
            expected_roots.push(root);
            expected_paths.insert(0, "bundles/local/src/work.php");
        }
        if explicit == Some("bundles") {
            expected_paths.insert(0, "bundles/local/extra/sibling.php");
        }
        let mut actual_paths = call_paths(&evidence);
        actual_paths.sort_unstable();
        assert_eq!(actual_paths, expected_paths);
        assert_eq!(coverage.roots, expected_roots);
        assert_eq!(coverage.counts["application_files"], expected_paths.len());
        assert_eq!(coverage.counts["vendor_files"], 3 - expected_paths.len());
        assert!(evidence.occurrences.iter().any(|item| {
            item.relation == Relation::Calls
                && item
                    .targets
                    .iter()
                    .any(|target| target.identity.name == "Vendor\\Worker::work")
        }));
    }
}

#[test]
fn composer_fallback_src_can_also_be_an_installed_package() {
    let project = Project::new("<?php function run() { strlen('src'); }");
    fs::write(project.0.join("composer.json"), "{}").unwrap();
    let composer = project.0.join("vendor/composer");
    fs::create_dir_all(&composer).unwrap();
    fs::write(
        composer.join("installed.json"),
        r#"[{"install-path":"../../src"}]"#,
    )
    .unwrap();
    let evidence = extract(&project.0).unwrap();
    let coverage = &evidence.coverage[0];
    assert_eq!(call_paths(&evidence), ["src/app.php"]);
    assert_eq!(coverage.roots, ["src"]);
    assert_eq!(coverage.counts["vendor_files"], 0);
    assert!(
        coverage
            .gaps
            .iter()
            .all(|gap| gap.reason != "missing_src_root")
    );
}

#[cfg(unix)]
#[test]
fn composer_mapped_directory_follows_bounded_descendant_links() {
    use std::os::unix::fs::symlink;

    let project = Project::new("<?php function unrelated() { strlen('src'); }");
    let outside = Project::new("<?php function external() { strlen('external'); }");
    for directory in ["mapped-file", "mapped-directory", "shared/nested", "vendor"] {
        fs::create_dir_all(project.0.join(directory)).unwrap();
    }
    fs::write(
        project.0.join("composer.json"),
        r#"{"autoload":{
            "psr-4":{"":["mapped-file","mapped-directory"]},
            "classmap":["mapped-directory","direct.inc"]
        }}"#,
    )
    .unwrap();
    for (path, function) in [
        ("shared/Worker.source", "worker"),
        ("shared/nested/Helper.php", "helper"),
        ("shared/Direct.source", "direct"),
        ("shared/Recursive.source", "recursive"),
        ("shared/Hidden.php", "hidden"),
        ("vendor/Dependency.php", "dependency"),
    ] {
        fs::write(
            project.0.join(path),
            format!("<?php function {function}() {{ strlen('call'); }}"),
        )
        .unwrap();
    }
    for (target, link) in [
        ("../shared/Worker.source", "mapped-file/Worker.php"),
        ("shared/Direct.source", "direct.inc"),
        (
            "../shared/Recursive.source",
            "mapped-directory/recursive.inc",
        ),
        ("../shared/Hidden.php", "mapped-directory/hidden.txt"),
        ("../shared/nested", "mapped-directory/nested"),
        ("../../mapped-directory", "shared/nested/back"),
        ("../vendor", "mapped-directory/vendor"),
        ("../absent", "mapped-directory/dangling"),
        ("loop", "mapped-directory/loop"),
    ] {
        symlink(target, project.0.join(link)).unwrap();
    }
    symlink(
        outside.0.join("src"),
        project.0.join("mapped-directory/external"),
    )
    .unwrap();

    let evidence = extract(&project.0).unwrap();
    let mut paths = call_paths(&evidence);
    paths.sort_unstable();
    assert_eq!(
        paths,
        [
            "shared/Direct.source",
            "shared/Recursive.source",
            "shared/Worker.source",
            "shared/nested/Helper.php",
        ]
    );
    assert_eq!(
        evidence.coverage[0].roots,
        ["mapped-directory", "mapped-file", "shared/Direct.source"]
    );
    assert_eq!(evidence.coverage[0].counts["application_files"], 4);
    assert!(
        !evidence.coverage[0]
            .gaps
            .iter()
            .any(|gap| gap.reason == "composer_application_root_unavailable")
    );
}

#[test]
fn unresolved_named_php_uses_scope_incoming_gaps() {
    use std::num::NonZeroUsize;
    use symgraph_graph::{Graph, Query};

    let project = Project::new(
        r#"<?php
namespace Demo;
class PresentType {}
function present(): void {}
function run(): void {
    \Demo\missing();
    new \Demo\MissingType();
}
"#,
    );
    fs::write(project.0.join("composer.json"), "{}").unwrap();
    let composer = project.0.join("vendor/composer");
    fs::create_dir_all(&composer).unwrap();
    fs::write(composer.join("installed.json"), "[]").unwrap();
    let graph = Graph::new([&extract(&project.0).unwrap()]);
    for subject in ["Demo\\present", "Demo\\PresentType"] {
        let answer = graph
            .answer(Query::Usages, subject, NonZeroUsize::MIN, 0, &[])
            .unwrap();
        assert_eq!(answer.incomplete_sources, [], "{subject}");
    }
}

#[test]
fn constructor_wiring_marks_only_supported_receiver_provenance() {
    use symgraph_graph::ConstructorBinding;

    let source = r#"<?php
namespace Demo;
interface Operation { public function run(): void; public function next(): Operation; }
class Configured implements Operation {
    public function run(): void {}
    public function next(): Operation { return $this; }
}
class Inherited extends Configured {}
class OverrideOperation extends Configured { public function run(): void {} }
class Competing implements Operation {
    public function run(): void {}
    public function next(): Operation { return $this; }
}
readonly class Consumer {
    public function __construct(private Operation $operation, private Configured $concrete) {}
    public function ordinaryClone(): self {
        $callable = \clone(...);
        $copy = \clone($this);
        return clone($copy);
    }
    public function direct(): void { $this->operation->run(); }
    public function local(): void { $local = $this->operation; $local->run(); }
    public function nullsafe(): void { ($this->operation)?->run(); }
    public function chained(): void { $this->operation->next()->run(); }
    public function concrete(): void { $this->concrete->run(); }
    public function dynamic(string $selector): void { $this->operation->$selector(); }
    public function reassigned(): void {
        $local = $this->operation;
        $local = new Competing();
        $local->run();
    }
    public function callable(): void { $callable = $this->operation->run(...); }
}
readonly class ExplicitConsumer {
    private Operation $service, $copy;
    public function __construct(Operation $input) {
        $this->service = $input;
        $local = $input;
        $this->copy = $local;
    }
    public function direct(): void { $this->service->run(); }
    public function local(): void { $local = $this->copy; $local->run(); }
}
final class MixedConsumer {
    private const DEFAULT_LIMIT = 10;
    public int $counter;
    private string $description;
    private bool $enabled = false;
    private ?Operation $label = null;
    private readonly Operation $service;
    public function __construct(?Operation $input, private Configured $other, int $limit = self::DEFAULT_LIMIT, string $description = 'default') {
        $this->description = $description;
        if ($input === null) { throw new \InvalidArgumentException(); } else { $valid = $input; }
        if (!$other): throw new \InvalidArgumentException(); endif;
        $this->counter = 1;
        if ($other) { $this->enabled = true; }
        $label = $other;
        $this->label = $label;
        $this->other = $other;
        if ($other) { $copy = $valid; } else { $copy = $input; }
        { $this->service = $copy; }
    }
    public function direct(): void { $this->service->run(); }
}
class CopiedConsumer {
    private readonly Operation $service;
    public function __construct(private readonly Operation $input) { $this->service = $this->input; }
    public function direct(): void { $this->service->run(); }
}
class UnknownConsumer {
    private readonly Operation $service;
    public function __construct(Operation $input) {
        if ($undefined) {}
        $this->service = $input;
    }
    public function run(): void { $this->service->run(); }
}
class CustomRejection extends \RuntimeException {}
class ThrowingConsumer {
    private readonly Operation $service;
    public function __construct(Operation $input, bool $reject) {
        if ($reject) { throw new CustomRejection(); }
        $this->service = $input;
    }
    public function run(): void { $this->service->run(); }
}
class NullableConsumer {
    private readonly ?Operation $service;
    public function __construct(Operation $input) { $this->service = $input; }
    public function direct(): void {
        if ($this->service !== null) { $this->service->run(); }
    }
}
class CoercingConsumer {
    private readonly Operation $service;
    public function __construct(Operation $input, bool $reject) {
        if ($reject) { throw new \LogicException("fail", 1.5); }
        $this->service = $input;
    }
    public function run(): void { $this->service->run(); }
}
class ScalarConsumer {
    private readonly Operation $service;
    public function __construct(Operation $input, int $count) { $this->service = $input; }
    public function run(): void { $this->service->run(); }
}
class IntegerConsumer {
    private readonly Operation $service;
    public function __construct(Operation $input, int $count) { $this->service = $input; }
    public function run(): void { $this->service->run(); }
}
class FractionConsumer {
    private readonly Operation $service;
    public function __construct(Operation $input, int $count) { $this->service = $input; }
    public function run(): void { $this->service->run(); }
}
class UnknownStringConsumer {
    private readonly Operation $service;
    public function __construct(Operation $input, string $label) { $this->service = $input; }
    public function run(): void { $this->service->run(); }
}
class StringArgumentConsumer {
    private readonly Operation $service;
    public function __construct(Operation $input, string $label) { $this->service = $input; }
    public function run(): void { $this->service->run(); }
}
class NullableScalarConsumer {
    private readonly Operation $service;
    public function __construct(Operation $input, ?string $label) { $this->service = $input; }
    public function run(): void { $this->service->run(); }
}
class UnionConsumer {
    private readonly Operation $service;
    public function __construct(Operation $input, float|string|bool|null $value) { $this->service = $input; }
    public function run(): void { $this->service->run(); }
}
class BooleanUnionConsumer {
    private readonly Operation $service;
    public function __construct(Operation $input, float|string|bool|null $value) { $this->service = $input; }
    public function run(): void { $this->service->run(); }
}
class LiteralUnionConsumer {
    private readonly Operation $service;
    public function __construct(Operation $input, string|true $value) { $this->service = $input; }
    public function run(): void { $this->service->run(); }
}
class VariadicConsumer {
    private readonly Operation $service;
    public function __construct(Operation $input, int|string ...$labels) { $this->service = $input; }
    public function run(): void { $this->service->run(); }
}
class VariadicMismatchConsumer {
    private readonly Operation $service;
    public function __construct(Operation $input, int|string ...$labels) { $this->service = $input; }
    public function run(): void { $this->service->run(); }
}
class MixedBindingsConsumer {
    private readonly Operation $service;
    public function __construct(Operation $input, int $count) { $this->service = $input; }
    public function run(): void { $this->service->run(); }
}
class MixedBindingsChild extends MixedBindingsConsumer {}
class CoercedDefaultConsumer {
    private const LIMIT = 1.5;
    private readonly Operation $service;
    public function __construct(Operation $input, int $limit = self::LIMIT) {
        $this->service = $input;
    }
    public function run(): void { $this->service->run(); }
}
class ExternalConsumer {
    private readonly Operation $service;
    public function __construct(Operation $input, bool $flag = ExternalDefaults::FLAG) {
        $this->service = $input;
    }
    public function run(): void { $this->service->run(); }
}
class DefaultConsumer {
    private readonly Operation $service;
    public function __construct(Operation $input, Initializer $initializer = new Initializer()) {
        $this->service = $input;
    }
    public function fallback(): void {
        $this->service = new Competing();
        $this->run();
    }
    private function run(): void { $this->service->run(); }
}
class Initializer {
    public function __construct() {
        debug_backtrace(DEBUG_BACKTRACE_PROVIDE_OBJECT)[1]['object']->fallback();
    }
}
class ReleaseConsumer {
    private readonly Operation $service;
    public function __construct(Operation $input, Release $release) {
        $release = null;
        $this->service = $input;
    }
    public function fallback(): void {
        $this->service = new Competing();
        $this->run();
    }
    private function run(): void { $this->service->run(); }
}
class Release {
    public function __destruct() {
        debug_backtrace(DEBUG_BACKTRACE_PROVIDE_OBJECT)[1]['object']->fallback();
    }
}
class HookConsumer {
    private readonly Operation $service;
    public function __construct(Operation $input, private Operation $other {
        set {
            $this->other = $value;
            $this->service = $value;
            $this->run();
        }
    }) { $this->service = $input; }
    private function run(): void { $this->service->run(); }
}
class StringConsumer {
    private string $label;
    private readonly Operation $service;
    public function __construct(Operation $input) {
        $this->label = $this;
        $this->service = $input;
    }
    public function __toString(): string {
        $this->service = new Competing();
        $this->run();
        throw new \InvalidArgumentException();
    }
    private function run(): void { $this->service->run(); }
}
class RejectingConsumer {
    private readonly Operation $service;
    public function __construct(Operation $input, Operation $fallback, bool $reject) {
        if ($reject) { throw $this->rejection($fallback); }
        $this->service = $input;
    }
    private function rejection(Operation $fallback): \InvalidArgumentException {
        $this->service = $fallback;
        $this->service->run();
        return new \InvalidArgumentException();
    }
}
class ReferenceConsumer {
    private readonly Operation $service;
    public function __construct(Operation $input, Operation $other, Operation &$a, Operation &$b) {
        $a = $input;
        $b = $other;
        $this->service = $a;
    }
    public function run(): void { $this->service->run(); }
}
class GlobalConsumer {
    private readonly Operation $service;
    public function __construct(Operation $input) {
        $_GET = $input;
        $this->service = $_GET;
    }
    public function run(): void { $this->service->run(); }
}
class UnsafeConsumer {
    private Operation $mutable;
    private readonly Operation $changed;
    private readonly Operation $conditional;
    private readonly Operation $replaced;
    public function __construct(Operation $input, Configured $other, Operation $unwired) {
        $this->mutable = $input;
        $temp = $input;
        $temp = $unwired;
        $this->changed = $temp;
        if ($input instanceof Competing) { $this->conditional = $input; }
        if ($other) { $input = $unwired; }
        $this->replaced = $input;
    }
    public function run(): void {
        $this->mutable->run();
        $this->changed->run();
        $this->conditional->run();
        $this->replaced->run();
    }
}
readonly class ClonedConsumer {
    public function __clone(): void {
        $this->replace();
        $this->operation->run();
        $this->local();
    }
    public function __construct(private Operation $operation) {}
    private function replace(): void { $this->operation = new Competing(); }
    private function local(): void { $local = $this->operation; $local->run(); }
}
readonly class InheritedClone extends ClonedConsumer {}
readonly class OverriddenClone {
    public function __construct(private Operation $operation) {}
    public function invoke(): void {
        $copy = clone($this, ['operation' => new Competing()]);
        $copy->run();
    }
    private function run(): void { $this->operation->run(); }
}
readonly class PublicConsumer {
    public function __construct(public Operation $operation) {}
    public function run(): void { $this->operation->run(); }
}
readonly class ProtectedConsumer {
    public function __construct(protected Operation $operation) {}
    public function run(): void { $this->operation->run(); }
}
readonly class TraitConsumer {
    use OuterCloneTrait;
    public function __construct(private Operation $operation) {}
    public function run(): void { $this->operation->run(); }
}
trait CloneHook {
    public function __CLONE(): void {}
}
readonly class CloneChild extends Consumer {
    use CloneHook;
}
readonly class InheritedCloneChild extends CloneChild {}
readonly class Child extends Consumer {
    public function __construct(Operation $operation, Configured $concrete) {
        parent::__construct(new Competing(), $concrete);
    }
}
"#;
    let project = Project::new(source);
    fs::write(project.0.join("composer.json"), "{}").unwrap();
    fs::write(
        project.0.join("src/traits.php"),
        r#"<?php
namespace Demo;
trait OuterCloneTrait { use InnerCloneTrait; }
trait InnerCloneTrait {
    public static function copy(array $arguments): object {
        return (static fn () => \clone(...$arguments))();
    }
}
"#,
    )
    .unwrap();
    let mut baseline = extract(&project.0).unwrap();
    baseline.occurrences.sort();
    for (child, expected) in [
        (
            None,
            vec![
                ("Demo\\Consumer::direct", "Demo\\Configured::run"),
                ("Demo\\Consumer::local", "Demo\\Configured::run"),
                ("Demo\\Consumer::nullsafe", "Demo\\Configured::run"),
                ("Demo\\Consumer::chained", "Demo\\Configured::next"),
            ],
        ),
        (Some("Demo\\Child"), vec![]),
        (Some("Demo\\CloneChild"), vec![]),
        (Some("Demo\\InheritedCloneChild"), vec![]),
    ] {
        let slots = || {
            Some(vec![
                constructor_target("demo\\INHERITED"),
                constructor_target("Demo\\Configured"),
            ])
        };
        let mut bindings: Vec<_> = [
            "\\DEMO\\Consumer",
            "Demo\\ExplicitConsumer",
            "Demo\\MixedConsumer",
            "Demo\\CopiedConsumer",
            "Demo\\UnknownConsumer",
            "Demo\\ThrowingConsumer",
            "Demo\\CoercingConsumer",
            "Demo\\ScalarConsumer",
            "Demo\\CoercedDefaultConsumer",
            "Demo\\ExternalConsumer",
            "Demo\\DefaultConsumer",
            "Demo\\NullableConsumer",
            "Demo\\ReleaseConsumer",
            "Demo\\HookConsumer",
            "Demo\\StringConsumer",
            "Demo\\RejectingConsumer",
            "Demo\\ReferenceConsumer",
            "Demo\\GlobalConsumer",
            "Demo\\UnsafeConsumer",
            "Demo\\ClonedConsumer",
            "Demo\\InheritedClone",
            "Demo\\OverriddenClone",
            "Demo\\PublicConsumer",
            "Demo\\ProtectedConsumer",
            "Demo\\TraitConsumer",
        ]
        .into_iter()
        .chain(child)
        .map(|class| ConstructorBinding {
            class: class.to_owned(),
            slots: if matches!(class, "Demo\\ReleaseConsumer" | "Demo\\ScalarConsumer") {
                Some(vec![
                    constructor_target("Demo\\Inherited"),
                    ConstructorSlot::Unknown,
                ])
            } else if matches!(
                class,
                "Demo\\DefaultConsumer" | "Demo\\ExternalConsumer" | "Demo\\CoercedDefaultConsumer"
            ) {
                Some(vec![constructor_target("Demo\\Inherited")])
            } else {
                slots()
            },
        })
        .collect();
        use ConstructorSlot::{Scalar, Unknown};
        use ScalarKind::{Boolean, Float, Integer, Null, String as StringKind};
        for (class, arguments) in [
            ("Demo\\IntegerConsumer", vec![Scalar(Integer)]),
            ("Demo\\FractionConsumer", vec![Scalar(Float)]),
            ("Demo\\UnknownStringConsumer", vec![Unknown]),
            ("Demo\\StringArgumentConsumer", vec![Scalar(StringKind)]),
            ("Demo\\NullableScalarConsumer", vec![Scalar(Null)]),
            ("Demo\\UnionConsumer", vec![Scalar(Integer)]),
            ("Demo\\BooleanUnionConsumer", vec![Scalar(Boolean)]),
            ("Demo\\LiteralUnionConsumer", vec![Scalar(Boolean)]),
            (
                "Demo\\VariadicConsumer",
                vec![Scalar(Integer), Scalar(StringKind)],
            ),
            (
                "Demo\\VariadicMismatchConsumer",
                vec![Scalar(StringKind), Scalar(Float)],
            ),
            ("Demo\\MixedBindingsConsumer", vec![Scalar(Integer)]),
            (r"Demo\MixedBindingsChild", vec![Scalar(Float)]),
        ] {
            let mut slots = vec![constructor_target(r"Demo\Configured")];
            slots.extend(arguments);
            bindings.push(ConstructorBinding {
                class: class.to_owned(),
                slots: Some(slots),
            });
        }
        let mut actual = extract_with_wiring(
            &project.0,
            &ConstructorWiring {
                bindings,
                ..Default::default()
            },
        )
        .unwrap();
        let mut marked = Vec::new();
        for occurrence in &mut actual.occurrences {
            for target in &mut occurrence.targets {
                if target.di_supported {
                    marked.push((
                        occurrence.source.name.as_str(),
                        target.identity.name.as_str(),
                    ));
                    target.di_supported = false;
                }
            }
        }
        let mut expected = expected;
        expected.extend([
            ("Demo\\ExplicitConsumer::direct", "Demo\\Configured::run"),
            ("Demo\\NullableConsumer::direct", "Demo\\Configured::run"),
            ("Demo\\CopiedConsumer::direct", "Demo\\Configured::run"),
            ("Demo\\ExplicitConsumer::local", "Demo\\Configured::run"),
            ("Demo\\MixedConsumer::direct", "Demo\\Configured::run"),
            ("Demo\\IntegerConsumer::run", "Demo\\Configured::run"),
            ("Demo\\StringArgumentConsumer::run", "Demo\\Configured::run"),
            ("Demo\\NullableScalarConsumer::run", "Demo\\Configured::run"),
            ("Demo\\UnionConsumer::run", "Demo\\Configured::run"),
            ("Demo\\BooleanUnionConsumer::run", "Demo\\Configured::run"),
            ("Demo\\VariadicConsumer::run", "Demo\\Configured::run"),
        ]);
        marked.sort();
        expected.sort();
        assert_eq!(marked, expected);
        actual.occurrences.sort();
        assert_eq!(actual.occurrences, baseline.occurrences);
        assert_eq!(actual.coverage.len(), baseline.coverage.len());
        for (actual, original) in actual.coverage.iter().zip(&baseline.coverage) {
            assert_eq!(actual.gaps, original.gaps);
        }
    }
}

#[test]
fn constructor_wiring_preserves_outer_scope_at_anonymous_construction() {
    use symgraph_graph::ConstructorBinding;

    let source = r#"<?php
namespace Demo;
interface Operation { public function run(): int; }
class Configured implements Operation { public function run(): int { return 1; } }
class Competing implements Operation { public function run(): int { return 2; } }
class Consumer {
    public function __construct(private readonly Operation $operation) {}
    public function invoke(): int {
        $other = new class(new Competing(), $this->operation->run()) {
            public function __construct(private Operation $operation, int $value) {}
            public int $result { get { return $this->operation->run(); } }
        };
        $this->operation->run();
        return $other->result;
    }
}
"#;
    let project = Project::new(source);
    let wiring = ConstructorWiring {
        bindings: vec![ConstructorBinding {
            class: "Demo\\Consumer".to_owned(),
            slots: Some(vec![constructor_target("Demo\\Configured")]),
        }],
        ..Default::default()
    };
    let actual = extract_with_wiring(&project.0, &wiring).unwrap();
    let marked: Vec<_> = actual
        .occurrences
        .iter()
        .filter(|occurrence| occurrence.targets.iter().any(|target| target.di_supported))
        .map(|occurrence| match occurrence.locator {
            Locator::Php { start, .. } => start as usize,
            _ => unreachable!(),
        })
        .collect();
    let calls: Vec<_> = source.match_indices("$this->operation->run()").collect();
    assert_eq!(marked, [calls[0].0, calls[2].0]);
}

#[test]
fn constructor_wiring_checks_conflicts_through_class_aliases() {
    use symgraph_graph::ConstructorBinding;

    let project = Project::new(
        r#"<?php
namespace Demo;
interface Operation { public function run(): void; }
class Configured implements Operation { public function run(): void {} }
class Competing implements Operation { public function run(): void {} }
class Consumer {
    public function __construct(private readonly Operation $operation) {}
    public function invoke(): void { $this->operation->run(); }
}
class Child extends Consumer {}
class_alias(Consumer::class, 'Demo\ConsumerAlias');
class_alias(Child::class, 'Demo\ChildAlias');
"#,
    );
    let binding = |class: &str, implementation: &str| ConstructorBinding {
        class: class.to_owned(),
        slots: Some(vec![ConstructorSlot::Service(ConstructorTarget {
            id: class.to_owned(),
            ..target(implementation)
        })]),
    };
    for (alias, implementation, supported) in [
        ("Demo\\ConsumerAlias", "Demo\\Configured", true),
        ("Demo\\ConsumerAlias", "Demo\\Competing", false),
        ("Demo\\ChildAlias", "Demo\\Competing", false),
    ] {
        let wiring = ConstructorWiring {
            bindings: vec![
                binding("\\DEMO\\Consumer", "Demo\\Configured"),
                binding(alias, implementation),
            ],
            ..Default::default()
        };
        let actual = extract_with_wiring(&project.0, &wiring).unwrap();
        let marked = actual
            .occurrences
            .iter()
            .flat_map(|occurrence| &occurrence.targets)
            .any(|target| target.di_supported);
        assert_eq!(marked, supported, "{alias} wired to {implementation}");
    }
}

fn constructor_target(class: &str) -> ConstructorSlot {
    ConstructorSlot::Service(target(class))
}

fn target(class: &str) -> ConstructorTarget {
    ConstructorTarget {
        id: class.to_owned(),
        class: class.to_owned(),
        ordinary: true,
    }
}
