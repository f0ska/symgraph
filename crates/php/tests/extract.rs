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
interface Runner { public function run(?string $value = null, ?string $detail = null): void; }
class ParentRunner implements Runner {
    public function run(?string $value = null, ?string $detail = null): void {}
    public function __invoke(): void {}
    public static function staticRun(string ...$values): void {}
    private function hidden(): void {}
}
class ChildRunner extends ParentRunner {}
class GrandchildRunner extends ChildRunner {}
class OverrideRunner extends ParentRunner { public function run(?string $value = null, ?string $detail = null): void {} }
class OtherRunner implements Runner { public function run(?string $value = null, ?string $detail = null): void {} }
function helper(string $value): void {}
function useRunner(Runner $runner, ChildRunner|OtherRunner $union, string $selector, ParentRunner $open): void {
    $runner->run($selector, "first\n");
    $runner->run(value: "named");
    $runner->run(...);
    $union->run();
    ChildRunner::staticRun("prefix", ...["unpacked"]);
    $runner->$selector();
    $known = "inferred";
    helper($known);
    strlen('stub');
    (new ParentRunner())->run();
    (new ParentRunner())?->run("");
    $open->run();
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
            r#"$runner->run($selector, "first\n")"#,
            r#"$runner->run(value: "named")"#,
            "$union->run()",
            r#"ChildRunner::staticRun("prefix", ...["unpacked"])"#,
            "$runner->$selector()",
            "helper($known)",
            "strlen('stub')",
            "(new ParentRunner())->run()",
            r#"(new ParentRunner())?->run("")"#,
            "$open->run()"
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
fn dispatch_contract_resolves_event_candidates_and_ignores_unrelated_method_names() {
    let project = Project::new(
        r#"<?php
namespace Symfony\Contracts\EventDispatcher;
interface EventDispatcherInterface {
    public function dispatch(object $event, ?string $eventName = null): object;
}
namespace Demo;
use Symfony\Contracts\EventDispatcher\EventDispatcherInterface;
final class Changed { public const NAME = 'Demo.Changed'; }
class Unrelated { public function dispatch(object $event): void {} }
function emit(EventDispatcherInterface $dispatcher, Changed $event, Unrelated $other, string $unknown): void {
    $dispatcher->dispatch($event);
    $dispatcher->dispatch(eventName: 'demo.changed', event: $event);
    $dispatcher->dispatch(eventName: Changed::NAME, event: $event);
    $dispatcher->dispatch($event, null);
    $dispatcher->dispatch($event, $event::class);
    $dispatcher->dispatch($event, $unknown);
    $dispatcher->dispatch(...[$event, Changed::NAME]);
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
    assert_eq!(dispatches.len(), 7);
    for (occurrence, name) in dispatches.iter().zip([
        "Demo\\Changed",
        "demo.changed",
        "Demo.Changed",
        "Demo\\Changed",
        "Demo\\Changed",
    ]) {
        assert_eq!(occurrence.source.name, "Demo\\emit");
        assert_eq!(occurrence.targets.len(), 1, "dispatch of {name}");
        assert_eq!(occurrence.targets[0].identity.name, name);
        assert_eq!(occurrence.targets[0].identity.kind, Kind::Event);
        assert_eq!(occurrence.targets[0].resolution, Resolution::Possible);
    }
    assert!(dispatches[5].targets.is_empty());
    assert!(dispatches[6].targets.is_empty());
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
    assert!(
        evidence
            .inherited_methods
            .iter()
            .any(|method| method.receiver.name == "Pkg\\Boxed::first"
                && method.declaration.name == "Pkg\\BaseBox::first")
    );
}

#[test]
fn unresolved_named_php_uses_scope_incoming_gaps() {
    use std::num::NonZeroUsize;
    use symgraph_graph::{Graph, Producer, Query};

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
    let graph = Graph::new([extract(&project.0).unwrap()]);
    for (query, subject) in [
        (Query::Callers, "Demo\\present"),
        (Query::References, "Demo\\present"),
        (Query::References, "Demo\\PresentType"),
    ] {
        let answer = graph
            .answer(query, subject, NonZeroUsize::MIN, 0, &[])
            .unwrap();
        assert!(
            !answer.incomplete_sources.contains(&Producer::Php),
            "{query:?} {subject}"
        );
    }
}

#[test]
fn event_references_trace_cross_file_wrapper_calls() {
    use std::num::NonZeroUsize;
    use symgraph_graph::{Graph, Query};

    let callers = r#"<?php
namespace Demo;
function emit(Publisher $publisher, string $unknown): void {
    $publisher->publish('changed', 'Item');
    $publisher->publish('changed', 'Item', 'required');
    $publisher->publish('removed', 'Item');
    $publisher->publish('changed', $unknown);
    $publisher->publish('changed', 'Item', $unknown);
    $publisher->publish('changed', 'Item', required: $unknown);
    $publisher->publish('changed', 'item');
    $publisher->unrelated('changed', 'Item');
}
"#;
    let project = Project::new(callers);
    fs::write(
        project.0.join("src/publisher.php"),
        r#"<?php
namespace Symfony\Contracts\EventDispatcher;
interface EventDispatcherInterface {
    public function dispatch(object $event, ?string $eventName = null): object;
}
namespace Demo;
use Symfony\Contracts\EventDispatcher\EventDispatcherInterface;
final class Publisher {
    public function __construct(private EventDispatcherInterface $dispatcher) {}
    public function publish(string $verb, string $type, string $required, string $unused = ''): void {
        $notice = new Notice($type, $verb, $unused);
        $this->dispatcher->dispatch($notice, $notice->key());
        $this->dispatcher->dispatch(eventName: $notice->key(), event: $notice);
    }
    public function unrelated(string $a, string $b): void {}
    public function direct(object $event): void {
        $this->dispatcher->dispatch($event, 'demo:Item:changed');
    }
}
"#,
    )
    .unwrap();
    fs::write(project.0.join("src/notice.php"), r#"<?php
namespace Demo;
final class Notice {
    private string $Type;
    private string $verb;
    private string $type;
    public function __construct(string $category, string $action, string $unused) {
        $this->Type = $category;
        $this->verb = $action;
        $this->extra($unused);
    }
    public function key(): string { return implode(':', ['demo', $this->category(), $this->action()]); }
    private function category(): string { return $this->Type; }
    private function action(): string { return $this->verb; }
    private function extra(string $value): void { $this->type = $value; }
}
"#).unwrap();
    let graph = Graph::new([extract(&project.0).unwrap()]);
    let limit = NonZeroUsize::new(50).unwrap();
    let answer = graph
        .answer(Query::References, "event:demo:Item:changed", limit, 0, &[])
        .unwrap();
    let indirect: Vec<_> = answer
        .occurrences
        .iter()
        .filter(|item| item.source.name == "Demo\\emit")
        .collect();
    let expected: Vec<_> = [
        "$publisher->publish('changed', 'Item', 'required')",
        "$publisher->publish('changed', 'Item', $unknown)",
        "$publisher->publish('changed', 'Item', required: $unknown)",
    ]
    .into_iter()
    .map(|call| {
        let start = callers.find(call).unwrap() as u32;
        Locator::Php {
            path: "src/app.php".into(),
            start,
            end: start + call.len() as u32,
        }
    })
    .collect();
    assert_eq!(
        indirect
            .iter()
            .map(|item| item.locator.clone())
            .collect::<Vec<_>>(),
        expected
    );
    for item in indirect {
        assert_eq!(item.resolution, "possible");
        let json = serde_json::to_value(item).unwrap();
        assert_eq!(
            json["details"]["dispatch_path"].as_array().unwrap().len(),
            2
        );
        assert_eq!(
            json["details"]["dispatch_path"][0]["wrapper"]["name"],
            "Demo\\Publisher::publish"
        );
        assert_eq!(
            json["details"]["dispatch_path"][0]["dispatch"]["path"],
            "src/publisher.php"
        );
    }
    assert_eq!(answer.total, 4);
    assert_eq!(answer.incomplete_sources, [symgraph_graph::Producer::Php]);
    let page = graph
        .answer(
            Query::References,
            "event:demo:Item:changed",
            NonZeroUsize::MIN,
            1,
            &[],
        )
        .unwrap();
    assert_eq!(page.total, 4);
    assert!(page.truncated);
    assert_eq!(page.occurrences[0].locator, &expected[0]);

    let wrapper = "Demo\\Publisher::publish";
    let deps = graph
        .answer(Query::Dependencies, wrapper, limit, 0, &[])
        .unwrap();
    assert_eq!(deps.unresolved_count, 2);
    assert!(
        deps.occurrences
            .iter()
            .any(|item| item.relation == Relation::Dispatches && item.targets.is_empty())
    );
    assert_eq!(
        graph
            .answer(Query::Callers, wrapper, limit, 0, &[])
            .unwrap()
            .total,
        7
    );
    assert_eq!(
        graph
            .answer(Query::References, wrapper, limit, 0, &[])
            .unwrap()
            .total,
        7
    );

    let event_path = project.0.join("src/notice.php");
    let event_source = fs::read_to_string(&event_path).unwrap();
    let publisher_path = project.0.join("src/publisher.php");
    let publisher_source = fs::read_to_string(&publisher_path).unwrap();
    let origin_total = || {
        Graph::new([extract(&project.0).unwrap()])
            .answer(Query::References, "event:demo:Item:changed", limit, 0, &[])
            .unwrap()
            .total
    };
    fs::write(
        &event_path,
        event_source.replace(
            "$this->extra($unused);",
            "$alias = $this; $alias->Type = $unused;",
        ),
    )
    .unwrap();
    let aliased_constructor_total = origin_total();
    fs::write(&event_path, &event_source).unwrap();

    fs::write(
        &publisher_path,
        publisher_source
            .replace(
                "$notice = new Notice($type, $verb, $unused);",
                "$notice = new Notice($type, $verb, $unused); $this->helper($notice, $notice->key());",
            )
            .replace(
                "    public function unrelated",
                "    private function helper(Notice $notice, string $key): void {}
    public function unrelated",
            ),
    )
    .unwrap();
    let intervening_helper_total = origin_total();
    fs::write(&publisher_path, &publisher_source).unwrap();
    assert_eq!(
        (aliased_constructor_total, intervening_helper_total),
        (1, 1)
    );

    fs::write(
        &event_path,
        event_source.replace("$this->type = $value", "$this->Type = $value"),
    )
    .unwrap();
    let graph = Graph::new([extract(&project.0).unwrap()]);
    let answer = graph
        .answer(Query::References, "event:demo:Item:changed", limit, 0, &[])
        .unwrap();
    assert_eq!(answer.total, 1);
}
