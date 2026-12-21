use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use symgraph_graph::{Kind, Locator, Relation, Resolution, Role};
use symgraph_php::extract;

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

#[test]
fn call_sites_distinguish_declarations_candidates_and_callable_creation() {
    let source = r#"<?php
namespace Demo;
interface Runner { public function run(): void; }
class ParentRunner implements Runner {
    public function run(): void {}
    public static function staticRun(): void {}
}
class ChildRunner extends ParentRunner {}
class OtherRunner implements Runner { public function run(): void {} }
function helper(): void {}
function useRunner(Runner $runner, ChildRunner|OtherRunner $union, string $selector): void {
    $runner->run();
    $runner->run();
    $runner->run(...);
    $union->run();
    ChildRunner::staticRun();
    $runner->$selector();
    helper();
    strlen('stub');
}
"#;
    let project = Project::new(source);
    let evidence = extract(&project.0).unwrap();
    let calls: Vec<_> = evidence
        .occurrences
        .iter()
        .filter(|item| item.relation == Relation::Calls && item.source.name == "Demo\\useRunner")
        .collect();
    let snippets: Vec<_> = calls
        .iter()
        .map(|item| {
            let Locator::Php { path, start, end } = &item.locator else {
                panic!("PHP locator required")
            };
            assert_eq!(path, "src/app.php");
            &source[*start as usize..*end as usize]
        })
        .collect();
    assert_eq!(
        snippets,
        [
            "$runner->run()",
            "$runner->run()",
            "$union->run()",
            "ChildRunner::staticRun()",
            "$runner->$selector()",
            "helper()",
            "strlen('stub')"
        ]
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
    assert_eq!(
        calls[3].targets[0].identity.name,
        "Demo\\ParentRunner::staticRun"
    );
    assert!(calls[4].targets.is_empty());
    assert_eq!(calls[5].targets[0].identity.name, "Demo\\helper");
    assert_eq!(calls[6].targets[0].identity.name, "strlen");
}

#[test]
fn dispatch_contract_resolves_event_candidates_and_ignores_unrelated_method_names() {
    let project = Project::new(
        r#"<?php
namespace Symfony\Contracts\EventDispatcher;
interface EventDispatcherInterface {
    public function dispatch(object $event, ?string $eventName = null): object;
}
namespace Demo;
use Symfony\Contracts\EventDispatcher\EventDispatcherInterface;
final class Changed {}
class Unrelated { public function dispatch(object $event): void {} }
function emit(EventDispatcherInterface $dispatcher, Changed $event, Unrelated $other): void {
    $dispatcher->dispatch($event);
    $dispatcher->dispatch(eventName: 'demo.changed', event: $event);
    $dispatcher->dispatch($event, $event::class);
    $other->dispatch($event);
}
"#,
    );
    let evidence = extract(&project.0).unwrap();
    let dispatches: Vec<_> = evidence
        .occurrences
        .iter()
        .filter(|item| item.relation == Relation::Dispatches)
        .collect();
    assert_eq!(dispatches.len(), 3);
    for (occurrence, name) in dispatches.iter().zip(["Demo\\Changed", "demo.changed"]) {
        assert_eq!(occurrence.source.name, "Demo\\emit");
        assert_eq!(occurrence.targets.len(), 1);
        assert_eq!(occurrence.targets[0].identity.name, name);
        assert_eq!(occurrence.targets[0].identity.kind, Kind::Event);
        assert_eq!(occurrence.targets[0].resolution, Resolution::Possible);
    }
    assert!(dispatches[2].targets.is_empty());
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
        r#"{"config":{"vendor-dir":"deps","platform":{"php":"8.3.0"}}}"#,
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
    assert_eq!(evidence.coverage[0].counts["vendor_files"], 1);
}
