use std::cell::Cell;
use std::fs;
use symgraph_graph::{
    ConstructorSlot, IncompleteSource, Kind, Locator, Producer, Relation, Resolution,
};
use symgraph_php::TargetVersion;

use super::{Project, constructor_target, extract, extract_with_wiring};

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
class Wide implements EventDispatcherInterface {
    public function dispatch(object $event, ?string $label = null, ?string $eventName = null): object { return $event; }
}
final class Inherited extends Wide {}
final class Exact implements EventDispatcherInterface {
    public function dispatch(object $event, ?string $eventName = null): object { return $event; }
}
class Unrelated { public function dispatch(object $event): void {} }
function emit(Exact $dispatcher, Changed $event, Unrelated $other, string $unknown, array $opaque, string $key): void {
    $dispatcher->dispatch($event);
    $dispatcher->dispatch(eventName: 'demo.changed', event: $event);
    $dispatcher->dispatch(eventName: Changed::NAME, event: $event);
    $dispatcher->dispatch($event, null);
    $dispatcher->dispatch($event, $event::class);
    $dispatcher->dispatch($event, $unknown);
    $dispatcher->dispatch(...[$event, Changed::NAME]);
    $dispatcher->dispatch(...['event' => $event, 'eventName' => 'changed']);
    $dispatcher->dispatch(...[$event]);
    $dispatcher->dispatch($event, ...[null]);
    $dispatcher->dispatch(...[$event], eventName: 'mixed');
    $dispatcher->dispatch(...[$event], ...[$unknown]);
    $dispatcher->dispatch(...[$event], ...['event' => $event]);
    $dispatcher->dispatch(...[$event, ...[]], eventName: 'nested');
    $dispatcher->dispatch($event, ...$opaque);
    $dispatcher->dispatch(...[$event, $key => 'unknown']);
    $other->dispatch($event);
}
final class DefaultEvent implements EventDispatcherInterface {
    public function dispatch(object $event = new Changed(), ?string $eventName = null): object { return $event; }
}
final class DefaultName implements EventDispatcherInterface {
    public function dispatch(object $event, ?string $eventName = 'default'): object { return $event; }
}
function defaults(DefaultEvent $optional, Exact $required, DefaultName $named, Changed $event): void {
    $optional->dispatch(eventName: 'ordinary');
    $optional->dispatch(...['eventName' => 'spread']);
    $required->dispatch(eventName: 'invalid');
    $required->dispatch(...['eventName' => 'invalid']);
    $named->dispatch(...[$event]);
    $named->dispatch(...[0 => 1 / 0, 0 => $event, 'unsafe']);
}
function renamed(Inherited $inherited, EventDispatcherInterface $polymorphic, Changed $event): void {
    $inherited->dispatch(...[$event, 'eventName' => 'third']);
    $polymorphic->dispatch(...[$event, 'eventName' => 'third']);
    $inherited->dispatch(...[$event, 'label' => 'bound']);
}
function inferred(Exact $dispatcher, Changed $event, object $unknownEvent, string $unknownName): void {
    $named = [$unknownEvent, 'inferred'];
    $omitted = [$event];
    $null = [$event, null];
    $unknown = [$event, $unknownName];
    $namedSlots = ['eventName' => 'named', 'event' => $event];
    $dispatcher->dispatch(...$named);
    $dispatcher->dispatch(...$omitted);
    $dispatcher->dispatch(...[...$null]);
    $dispatcher->dispatch(...$unknown);
    $dispatcher->dispatch(...$namedSlots);
    $dispatcher->dispatch(...['eventName' => 'invalid', $event]);
}
/**
 * @param list<Changed> $events
 * @param list<null> $many
 */
function counted(Exact $dispatcher, Changed $event, array $events, array $many): void {
    if (count($events) === 1) {
        $dispatcher->dispatch(...$events);
    }
    if (count($many) === 1025) {
        $dispatcher->dispatch($event, ...$many);
    }
}
function selected(Exact $dispatcher, Changed $event, bool $flag): void {
    $known = ['event' => $event, 'eventName' => 'changed'];
    $data = ['outer' => ['args' => $known]];
    $dispatcher->dispatch(...$data['outer']['args']);
    $dispatcher->dispatch(...($flag ? $known : $data['outer']['args']));
    $dispatcher->dispatch(...($data['outer']['args'] ?? $known));
    $dispatcher->dispatch(...(match ($flag) { true => $known, false => $data['outer']['args'] }));
    $index = 'outer';
    $dispatcher->dispatch(...$data[$index = 'outer']['args']);
}
"#,
    );
    let evidence = extract(&project.0).unwrap();
    let dispatches: Vec<_> = evidence
        .occurrences
        .iter()
        .filter(|item| item.relation == Relation::Dispatches)
        .collect();
    assert_eq!(dispatches.len(), 38);
    for (index, name) in [
        (0, "Demo\\Changed"),
        (1, "demo.changed"),
        (2, "Demo.Changed"),
        (3, "Demo\\Changed"),
        (4, "Demo\\Changed"),
        (6, "Demo.Changed"),
        (7, "changed"),
        (8, "Demo\\Changed"),
        (9, "Demo\\Changed"),
        (10, "mixed"),
        (13, "nested"),
    ] {
        let occurrence = dispatches[index];
        assert_eq!(occurrence.source.name, "Demo\\emit");
        assert_eq!(occurrence.targets.len(), 1, "dispatch of {name}");
        assert_eq!(occurrence.targets[0].identity.name, name);
        assert_eq!(occurrence.targets[0].identity.kind, Kind::Event);
        assert_eq!(occurrence.targets[0].resolution, Resolution::Possible);
    }
    assert!(dispatches[5].targets.is_empty());
    assert!(dispatches[11].targets.is_empty());
    let defaults: Vec<_> = dispatches[16..22]
        .iter()
        .map(|dispatch| {
            dispatch
                .targets
                .first()
                .map(|target| target.identity.name.as_str())
        })
        .collect();
    assert_eq!(
        defaults,
        [Some("ordinary"), Some("spread"), None, None, None, None]
    );
    for index in [12, 14, 15, 22, 23] {
        assert!(dispatches[index].targets.is_empty(), "dispatch {index}");
    }
    assert_eq!(dispatches[24].targets[0].identity.name, "bound");
    let inferred: Vec<_> = dispatches[25..]
        .iter()
        .map(|dispatch| {
            dispatch
                .targets
                .first()
                .map(|target| target.identity.name.as_str())
        })
        .collect();
    assert_eq!(
        inferred,
        [
            Some("inferred"),
            Some("Demo\\Changed"),
            Some("Demo\\Changed"),
            None,
            Some("named"),
            None,
            Some("Demo\\Changed"),
            None,
            Some("changed"),
            Some("changed"),
            Some("changed"),
            Some("changed"),
            None,
        ]
    );
    for index in [28, 30, 32, 37] {
        assert!(
            evidence
                .coverage
                .iter()
                .flat_map(|coverage| &coverage.gaps)
                .any(
                    |gap| gap.locator.as_ref() == Some(&dispatches[index].locator)
                        && gap.relation == Some(Relation::Dispatches)
                )
        );
    }
}

#[test]
fn event_references_trace_cross_file_wrapper_calls() {
    use std::num::NonZeroUsize;
    use symgraph_graph::{ConstructorBinding, ConstructorWiring, Graph, Query};

    let callers = r#"<?php
namespace Demo;
function emit(Publisher $publisher, string $unknown, array $unknownArgs): void {
    $publisher->publish('changed', 'Item');
    $publisher->publish('changed', 'Item', 'required');
    $publisher->publish('removed', 'Item');
    $publisher->publish('changed', $unknown);
    $publisher->publish('changed', 'Item', $unknown);
    $publisher->publish('changed', 'Item', required: $unknown);
    $publisher->publish('changed', 'item');
    $publisher->unrelated('changed', 'Item');
    $publisher->literal();
    $publisher->constant();
    $publisher->spread();
    $publisher->mixed('removed');
    $publisher->forwardedDefault();
    $publisher->defaults();
    $publisher->parenthesized();
    $publisher->bare();
    $publisher->defaults(verb: 'override');
    $publisher->defaults($unknown);
    $publisher->defaults(null);
    $publisher->unknownConstructor($unknown);
    $publisher->nullConstructor();
    $publisher->unknownSpread($unknownArgs);
    $publisher->versioned(required: 'added');
    $publisher->defaults(...$unknownArgs);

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
class ConcreteDispatcher implements EventDispatcherInterface {
    public function dispatch(object $event, ?string $eventName = null): object { return $event; }
}
final class Publisher {
    private const CATEGORY = 'category';
    private const EXACT_ITEM = 'Item';
    private const VERB = 'added';
    private const EMPTY_KEY = null;
    public function __construct(
        private ConcreteDispatcher $dispatcher,
        private readonly EventDispatcherInterface $configured,
    ) {}
    public function configured(object $event): void {
        $this->configured->dispatch($event, 'configured');
    }
    public function unknown(object $event, string $name): void {
        $local = $this->configured;
        $local->dispatch($event, $name);
    }
    public function publish(string $verb, string $type, string $required, string $unused = ''): void {
        $notice = new Notice($type, $verb, $unused);
        $this->dispatcher->dispatch($notice, $notice->key());
        $this->dispatcher->dispatch(...['eventName' => $notice->key(), 'event' => $notice]);
    }
    public function literal(): void {
        $notice = new ExactNotice('Item', 'added');
        $this->dispatcher->dispatch($notice, $notice->key());
    }
    public function constant(): void {
        $notice = new ExactNotice(self::EXACT_ITEM, 'added');
        $this->dispatcher->dispatch($notice, $notice->key());
    }
    public function spread(): void {
        $notice = new ExactNotice(...[self::EXACT_ITEM, 'added']);
        $this->dispatcher->dispatch($notice, $notice->key());
    }
    public function mixed(string $action): void {
        $notice = new MixedNotice('Item', $action);
        $this->dispatcher->dispatch($notice, $notice->key());
    }
    public function forwardedDefault(string $category = 'Item'): void {
        $notice = new ExactNotice($category, 'added');
        $this->dispatcher->dispatch($notice, $notice->key());
    }
    public function defaults(string $verb = self::VERB): void {
        $notice = new DefaultNotice(action: $verb);
        $this->dispatcher->dispatch($notice, $notice->key());
    }
    public function parenthesized(): void {
        $notice = new DefaultNotice();
        $this->dispatcher->dispatch($notice, $notice->key());
    }
    public function bare(): void {
        $notice = new DefaultNotice;
        $this->dispatcher->dispatch($notice, $notice->key());
    }
    public function unknownConstructor(string $category): void {
        $notice = new DefaultNotice(category: $category);
        $this->dispatcher->dispatch($notice, $notice->key());
    }
    public function nullConstructor(): void {
        $notice = new DefaultNotice(action: null);
        $this->dispatcher->dispatch($notice, $notice->key());
    }
    public function unknownSpread(array $args): void {
        $notice = new DefaultNotice(...$args);
        $this->dispatcher->dispatch($notice, $notice->key());
    }
    public function versioned(string $verb = 'versioned', string $required): void {
        $notice = new VersionedNotice(action: $verb, required: $required);
        $this->dispatcher->dispatch($notice, $notice->key());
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
final class ExactNotice {
    private string $category;
    public function __construct(string $category, private string $action) {
        $this->category = $category;
    }
    public function __get(string $name): mixed { return null; }
    public function key(): string { return implode(':', ['demo', $this->category(), $this->action()]); }
    private function category(): string { return $this->category; }
    private function action(): string { return $this->action; }
}
final class MixedNotice {
    private bool $action;
    public function __construct(private string $category, string $action) {
        $this->action = $action;
    }
    public function key(): string { return implode(':', [$this->category(), $this->action()]); }
    private function category(): string { return $this->category; }
    private function action(): bool { return $this->action; }
}
final class VersionedNotice {
    public function __construct(
        private string $category = 'Item',
        private string $action = 'added',
        private string $required,
    ) {}
    public function key(): string { return $this->category . ':' . $this->action . ':' . $this->required; }
}
final class DefaultNotice {
    private const ITEM = 'Item';
    private string $category;
    public function __construct(
        string $category = self::ITEM,
        private ?string $action = 'added',
    ) {
        $this->category = $category;
    }
    public function key(): string { return implode(':', [$this->category(), $this->action()]); }
    private function category(): string { return $this->category; }
    private function action(): ?string { return $this->action; }
}

"#).unwrap();
    let wiring = ConstructorWiring {
        bindings: vec![ConstructorBinding {
            class: "Demo\\Publisher".to_owned(),
            slots: Some(vec![
                ConstructorSlot::Unknown,
                constructor_target("Demo\\ConcreteDispatcher"),
            ]),
        }],
        default_dispatcher: Some("default".to_owned()),
        messenger_buses: Default::default(),
        separate_dispatchers: ["Demo\\ConcreteDispatcher".to_owned()].into(),
    };
    let graph = Graph::new([&extract_with_wiring(&project.0, &wiring).unwrap()]);
    let limit = NonZeroUsize::new(50).unwrap();
    let mixed_total = graph
        .answer(Query::Usages, "event:Item:removed", limit, 0, &[])
        .map_or(0, |answer| answer.total);
    let exact_total = graph
        .answer(Query::Usages, "event:demo:Item:added", limit, 0, &[])
        .map_or(0, |answer| answer.total);
    assert_eq!((exact_total, mixed_total), (4, 0));
    let publisher = fs::read_to_string(project.0.join("src/publisher.php")).unwrap();
    // A key fixed inside the method belongs to its dispatch. A key that depends
    // on the method's parameters belongs to each call.
    for (event, methods, calls) in [
        (
            "demo:Item:added",
            &["constant", "literal", "spread"][..],
            &["forwardedDefault()"][..],
        ),
        (
            "Item:added",
            &["bare", "parenthesized"][..],
            &["defaults()"][..],
        ),
        (
            "Item:override",
            &[][..],
            &["defaults(verb: 'override')"][..],
        ),
    ] {
        let answer = graph
            .answer(Query::Usages, &format!("event:{event}"), limit, 0, &[])
            .unwrap();
        let locator = |path: &str, source: &str, from: usize, call: &str| {
            let start = from + source[from..].find(call).unwrap();
            Locator::Php {
                path: path.into(),
                start: start as u32,
                end: (start + call.len()) as u32,
                line: 1 + source.as_bytes()[..start]
                    .iter()
                    .filter(|&&byte| byte == b'\n')
                    .count() as u32,
            }
        };
        let expected: Vec<_> = methods
            .iter()
            .map(|method| {
                let from = publisher.find(&format!("function {method}(")).unwrap();
                let dispatch = "$this->dispatcher->dispatch($notice, $notice->key())";
                locator("src/publisher.php", &publisher, from, dispatch)
            })
            .chain(
                calls
                    .iter()
                    .map(|call| locator("src/app.php", callers, 0, &format!("$publisher->{call}"))),
            )
            .collect();
        assert_eq!(
            answer
                .occurrences
                .iter()
                .map(|row| row.locator.clone())
                .collect::<Vec<_>>(),
            expected,
            "{event}"
        );
    }
    let notices = project.0.join("src/notice.php");
    let notice_source = fs::read_to_string(&notices).unwrap();
    for changed in [
        notice_source.replace(
            "private function category(): string { return $this->category; }",
            "private function category(): bool { return $this->category; }",
        ),
        notice_source.replace(
            "private string $category;",
            "private string $category { get => strtoupper($this->category); }",
        ),
    ] {
        fs::write(&notices, changed).unwrap();
        let changed_graph = Graph::new([&extract_with_wiring(&project.0, &wiring).unwrap()]);
        for event in ["demo:Item:added", "Item:added", "Item:override"] {
            assert_eq!(
                changed_graph
                    .answer(Query::Usages, &format!("event:{event}"), limit, 0, &[])
                    .map_or(0, |answer| answer.total),
                0,
                "{event}",
            );
        }
    }
    fs::write(&notices, notice_source).unwrap();
    let configured = graph
        .answer(
            Query::Dependencies,
            "Demo\\Publisher::configured",
            limit,
            0,
            &[],
        )
        .unwrap();
    assert!(
        configured
            .occurrences
            .iter()
            .flat_map(|fact| &fact.targets)
            .any(|item| item.target.di_supported)
    );
    let unknown = graph
        .answer(
            Query::Dependencies,
            "Demo\\Publisher::unknown",
            limit,
            0,
            &[],
        )
        .unwrap();
    let dispatch = unknown
        .occurrences
        .iter()
        .find(|fact| fact.relation == Relation::Dispatches)
        .unwrap();
    assert!(dispatch.targets.is_empty());
    assert_eq!(
        dispatch.details.dispatcher.as_deref(),
        Some("Demo\\ConcreteDispatcher")
    );
    assert_eq!(
        unknown.incomplete_sources,
        [IncompleteSource {
            source: Producer::Php,
            relations: vec![],
            any_relation: true,
        }]
    );
    let answer = graph
        .answer(Query::Usages, "event:demo:Item:changed", limit, 0, &[])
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
            line: 1 + callers.as_bytes()[..start as usize]
                .iter()
                .filter(|&&byte| byte == b'\n')
                .count() as u32,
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
    let unpacked_dispatch =
        "$this->dispatcher->dispatch(...['eventName' => $notice->key(), 'event' => $notice])";
    let publisher_text = fs::read_to_string(project.0.join("src/publisher.php")).unwrap();
    let unpacked_start = publisher_text.find(unpacked_dispatch).unwrap() as u32;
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
        assert_eq!(
            json["details"]["dispatch_path"][1]["dispatch"]["start"],
            unpacked_start
        );
    }
    assert_eq!(answer.total, 4);
    assert_eq!(answer.incomplete_sources, unknown.incomplete_sources);
    let page = graph
        .answer(
            Query::Usages,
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
            .answer(Query::Usages, wrapper, limit, 0, &[])
            .unwrap()
            .total,
        7
    );

    let event_path = project.0.join("src/notice.php");
    let event_source = fs::read_to_string(&event_path).unwrap();
    let publisher_path = project.0.join("src/publisher.php");
    let publisher_source = fs::read_to_string(&publisher_path).unwrap();
    let target = Cell::new(TargetVersion::default());
    let current_graph = || {
        let evidence = symgraph_php::extract(&project.0, &Default::default(), target.get());
        Graph::new([&evidence.unwrap()])
    };
    let origin_total = || {
        current_graph()
            .answer(Query::Usages, "event:demo:Item:changed", limit, 0, &[])
            .unwrap()
            .total
    };
    let first_dispatch = "$this->dispatcher->dispatch($notice, $notice->key())";
    let saved_dispatch = "$this->dispatcher->dispatch($notice, $key)";
    let reference_dispatch = "$this->dispatcher->dispatch($notice, $key, $key)";
    let nullsafe_dispatch = "$this->dispatcher?->dispatch($notice, $notice->key())";
    let nullsafe_saved_dispatch = "$this->dispatcher?->dispatch($notice, $key)";
    let construction = "$notice = new Notice($type, $verb, $unused);";
    let saved_key = "$key = $notice->key();";
    fs::write(
        &event_path,
        event_source.replace(
            "final class Notice {",
            "final class Notice { public function mutate(): void { $this->Type = 'Other'; }",
        ),
    )
    .unwrap();
    for (prefix, statements, path) in [
        (
            "",
            format!("return {first_dispatch};"),
            vec![first_dispatch],
        ),
        (
            "",
            format!("$result = {first_dispatch};"),
            vec![first_dispatch],
        ),
        ("", format!("{nullsafe_dispatch};"), vec![nullsafe_dispatch]),
        (
            "",
            format!("{saved_key} {saved_dispatch};"),
            vec![saved_dispatch],
        ),
        (
            "$copy = $verb; $category = self::EXACT_ITEM; $ignored = 0;",
            format!("$notice = new Notice($category, $copy, $unused); {first_dispatch};"),
            vec![first_dispatch],
        ),
        (
            "",
            format!("{saved_key} $result = {saved_dispatch}; return {nullsafe_saved_dispatch};"),
            vec![saved_dispatch, nullsafe_saved_dispatch],
        ),
        (
            "",
            format!("{saved_key} $key = {saved_dispatch}; {nullsafe_saved_dispatch};"),
            vec![saved_dispatch],
        ),
        (
            "",
            format!("return {first_dispatch}; {nullsafe_dispatch};"),
            vec![first_dispatch],
        ),
        (
            "",
            format!("$notice = {first_dispatch}; {nullsafe_dispatch};"),
            vec![first_dispatch],
        ),
        (
            "",
            format!(
                "$other = new Notice('Other', $verb, $unused); $key = $other->key(); {saved_dispatch};"
            ),
            vec![],
        ),
        (
            "",
            format!("{saved_key} $key = 'changed'; {saved_dispatch};"),
            vec![],
        ),
        (
            "",
            format!("$ignored = $notice->mutate(); {first_dispatch};"),
            vec![],
        ),
        (
            "",
            format!("{saved_key} {reference_dispatch}; {nullsafe_saved_dispatch};"),
            vec![reference_dispatch],
        ),
        ("$verb = 'changed';", format!("{first_dispatch};"), vec![]),
        ("$copy = &$verb;", format!("{first_dispatch};"), vec![]),
        ("$copy = trim($verb);", format!("{first_dispatch};"), vec![]),
        (
            "",
            format!(
                "{saved_key} {saved_dispatch}; $this->dispatcher->dispatch($notice, $key, $key = 'changed'); {nullsafe_saved_dispatch};"
            ),
            vec![saved_dispatch],
        ),
    ] {
        let body = if statements.starts_with("$notice = new Notice(") {
            format!("{prefix} {statements}")
        } else {
            format!("{prefix} {construction} {statements}")
        };
        let modified = publisher_source
            .replace(
                "public function dispatch(object $event, ?string $eventName = null): object { return $event; }",
                "public function dispatch(object $event, ?string $eventName = null, ?string &$copy = null): object { $copy = 'changed'; return $event; }",
            )
            .replace(
                ": void {\n        $notice = new Notice($type, $verb, $unused);",
                ": mixed {\n        $notice = new Notice($type, $verb, $unused);",
            )
            .replace(
                &format!("{construction}\n        {first_dispatch};\n        {unpacked_dispatch};"),
                &body,
            );
        fs::write(&publisher_path, &modified).unwrap();
        let graph = Graph::new([&extract(&project.0).unwrap()]);
        let answer = graph
            .answer(Query::Usages, "event:demo:Item:changed", limit, 0, &[])
            .unwrap();
        let origins: Vec<_> = answer
            .occurrences
            .iter()
            .filter(|item| item.source.name == "Demo\\emit")
            .collect();
        let sites: Vec<_> = if path.is_empty() {
            Vec::new()
        } else {
            expected.clone()
        };
        assert_eq!(
            origins
                .iter()
                .map(|item| item.locator.clone())
                .collect::<Vec<_>>(),
            sites,
            "{body}"
        );
        for item in origins {
            let json = serde_json::to_value(item).unwrap();
            let actual = json["details"]["dispatch_path"].as_array().unwrap();
            assert_eq!(actual.len(), path.len(), "{body}");
            for (entry, needle) in actual.iter().zip(&path) {
                let start = modified.find(needle).unwrap() as u32;
                assert_eq!(entry["wrapper"]["name"], "Demo\\Publisher::publish");
                assert_eq!(entry["dispatch"]["path"], "src/publisher.php");
                assert_eq!(entry["dispatch"]["start"], start, "{body}");
                assert_eq!(
                    entry["dispatch"]["end"],
                    start + needle.len() as u32,
                    "{body}"
                );
            }
        }
    }
    // Constructor arguments can become aliases or acquire an object before
    // dispatch, while the by-value string parameter can safely become the event.
    let original_body =
        format!("{construction}\n        {first_dispatch};\n        {unpacked_dispatch};");
    let mut path_counts = Vec::new();
    for (constructor, body, mutates_saved_key) in [
        (
            event_source.clone(),
            "$verb = new Notice($type, $verb, $unused); $this->dispatcher->dispatch($verb, $verb->key());".to_owned(),
            false,
        ),
        (
            event_source
                .replace("final class Notice {", "final class Notice { public static mixed $captured;")
                .replace("string $unused) {", "mixed &$unused) {")
                .replace("$this->extra($unused);", "self::$captured =& $unused;"),
            format!("$notice = new Notice($type, $verb, $key); {saved_key} {saved_dispatch}; {nullsafe_saved_dispatch};"),
            true,
        ),
        (
            event_source
                .replace("final class Notice {", "class Cleanup { public function __construct(private Notice $notice) {} public function __destruct() { $this->notice->mutate(); } } final class Notice { public function mutate(): void { $this->Type = 'Other'; }")
                .replace("string $unused) {", "mixed &$unused) {")
                .replace("$this->extra($unused);", "$unused = new Cleanup($this);"),
            format!("$notice = new Notice($type, $verb, $result); $result = {first_dispatch}; {nullsafe_dispatch};"),
            false,
        ),
    ] {
        fs::write(&event_path, constructor).unwrap();
        let mut modified = publisher_source.replace(&original_body, &body);
        if mutates_saved_key {
            modified = modified.replace("return $event; }", "Notice::$captured = 'changed'; return $event; }");
        }
        fs::write(&publisher_path, modified).unwrap();
        let graph = Graph::new([&extract(&project.0).unwrap()]);
        let answer = graph
            .answer(Query::Usages, "event:demo:Item:changed", limit, 0, &[])
            .unwrap();
        path_counts.push(
            answer.occurrences.iter()
                .filter(|item| item.source.name == "Demo\\emit")
                .map(|item| {
                    let json = serde_json::to_value(item).unwrap();
                    json["details"]["dispatch_path"].as_array().unwrap().len()
                })
                .collect::<Vec<_>>(),
        );
    }
    assert_eq!(path_counts, [vec![1; 3], vec![], vec![1; 3]]);
    fs::write(&event_path, &event_source).unwrap();
    for binding in [
        "$notice, ...func_get_args()",
        "...[0 => ($notice = new Notice('Other', $verb, $unused)), 0 => $notice, $notice->key()]",
        "...[($notice = new Notice('Other', $verb, $unused)) ? 0 : 1 => $notice, 1 => $notice->key()]",
    ] {
        fs::write(
            &publisher_path,
            publisher_source.replace(
                first_dispatch,
                &format!("$this->dispatcher->dispatch({binding})"),
            ),
        )
        .unwrap();
        assert_eq!(origin_total(), 1, "{binding}");
    }
    for receiver in ["ConcreteDispatcher", "EventDispatcherInterface"] {
        fs::write(
            &publisher_path,
            publisher_source
                .replace("private ConcreteDispatcher $dispatcher", &format!("private {receiver} $dispatcher"))
                .replace(
                    "public function dispatch(object $event, ?string $eventName = null): object { return $event; }",
                    "public function dispatch(object $event, ?string $label = null, ?string $eventName = null): object { return $event; }",
                )
                .replace(first_dispatch, "$this->dispatcher->dispatch(...[$notice, 'eventName' => $notice->key()])"),
        ).unwrap();
        assert_eq!(origin_total(), 1, "{receiver}");
    }
    fs::write(&publisher_path, &publisher_source).unwrap();
    let caller_path = project.0.join("src/app.php");
    let original_key = "implode(':', ['demo', $this->category(), $this->action()])";
    let with_key = |key: &str| event_source.replace(original_key, key);
    let original_construction = "$notice = new Notice($type, $verb, $unused);";
    for (doc, default, construction, dispatch, total) in [
        (
            "list{string}",
            "['']",
            "$notice = new Notice(...[$type, $verb, ...$tail]);",
            "$notice, $notice->key()",
            4,
        ),
        (
            "list{string}",
            "['']",
            "$notice = new Notice(...['Item', $verb, ...$tail]);",
            "$notice, $notice->key()",
            4,
        ),
        (
            "array{category: 'Item', unused: string}",
            "['category' => 'Item', 'unused' => '']",
            "$notice = new Notice(...['action' => $verb, ...$tail]);",
            "...[$notice, $notice->key(...[]), ...self::EMPTY_ARGS]",
            4,
        ),
        (
            "list{Notice, string}",
            "[]",
            original_construction,
            "...$tail",
            1,
        ),
    ] {
        fs::write(
            &publisher_path,
            publisher_source
                .replace("    public function publish(", &format!("    private const EMPTY_ARGS = [];\n    /** @param {doc} $tail */\n    public function publish("))
                .replace("string $unused = ''):", &format!("string $unused = '', array $tail = {default}):"))
                .replace(original_construction, construction)
                .replace(first_dispatch, &format!("$this->dispatcher->dispatch({dispatch})")),
        )
        .unwrap();
        assert_eq!(origin_total(), total, "{construction} / {dispatch}");
    }
    fs::write(&publisher_path, &publisher_source).unwrap();
    for (arguments, key, expected) in [
        (
            "...[0 => 1 / 0, 0 => $type, $verb, $unused]",
            original_key,
            1,
        ),
        (
            r"...[0 => false ? throw new \RuntimeException() : 'old', 0 => $type, $verb, $unused]",
            original_key,
            4,
        ),
        ("...[self::ITEM, $verb, $unused]", original_key, 4),
        (
            "$type, $verb, $unused",
            "sprintf(...[self::FORMAT, $this->category(), $this->action()])",
            4,
        ),
        (
            "$type, $verb, $unused",
            "join(':', ['demo', $this->category(...self::EMPTY), $this->action()])",
            4,
        ),
        (
            "$type, $verb, $unused",
            "join(...self::GLUE, ...[[...self::PREFIX, $this->category(...self::EMPTY), $this->action()]])",
            4,
        ),
        (
            r"...['unused' => \extract($source), 'category' => $type, 'action' => $verb, 'unused' => '']",
            original_key,
            1,
        ),
    ] {
        fs::write(
            &publisher_path,
            publisher_source
                .replace(
                    "public function publish(",
                    "private const ITEM = 'Item'; public function publish(",
                )
                .replace(
                    "string $unused = ''):",
                    "string $unused = '', array $source = ['verb' => 'other']):",
                )
                .replace(
                    original_construction,
                    &format!("$notice = new Notice({arguments});"),
                ),
        )
        .unwrap();
        fs::write(&event_path, with_key(key).replace("final class Notice {", "final class Notice { private const FORMAT = 'demo:%s:%s'; private const EMPTY = []; private const GLUE = [':']; private const PREFIX = ['demo'];")).unwrap();
        assert_eq!(origin_total(), expected, "{arguments} / {key}");
    }
    fs::write(&publisher_path, &publisher_source).unwrap();
    fs::write(&event_path, &event_source).unwrap();
    fs::write(
        &event_path,
        event_source
            .replace("string $unused)", "mixed $unused)")
            .replace("        $this->extra($unused);\n", ""),
    )
    .unwrap();
    for arguments in [
        r"...[$type, $verb, static fn () => throw new \RuntimeException()]",
        r"...[$type, $verb, static function () { throw new \RuntimeException(); }]",
    ] {
        fs::write(
            &publisher_path,
            publisher_source.replace(
                original_construction,
                &format!("$notice = new Notice({arguments});"),
            ),
        )
        .unwrap();
        assert_eq!(origin_total(), 4, "{arguments}");
    }
    fs::write(&publisher_path, &publisher_source).unwrap();
    fs::write(&event_path, &event_source).unwrap();
    let extension_totals = [
        ("$notice, $notice->key(), 'ctx'", "$event, 'extended', 'ctx'"),
        ("$notice, $notice->key(), context: 'ctx'", "$event, 'extended', context: 'ctx'"),
        ("...[$notice, $notice->key(), 'ctx']", "...[$event, 'extended', 'ctx']"),
        ("...[$notice, $notice->key(), 'context' => 'ctx']", "...[$event, 'extended', 'context' => 'ctx']"),
        ("...[$notice, $notice->key(), 1 / 0]", "...[$event, 'extended', 1 / 0]"),
        ("...[$notice, $notice->key(), 'context' => 1 / 0]", "...[$event, 'extended', 'context' => 1 / 0]"),
    ].map(|(wrapper_args, direct_args)| {
        fs::write(&publisher_path, publisher_source
            .replace("?string $eventName = null): object {", "?string $eventName = null, string $context = ''): object {")
            .replace(first_dispatch, &format!("$this->dispatcher->dispatch({wrapper_args})"))
            .replace("$this->dispatcher->dispatch($event, 'demo:Item:changed');", &format!("$this->dispatcher->dispatch($event, 'demo:Item:changed'); $this->dispatcher->dispatch({direct_args});")),
        ).unwrap();
        let direct = Graph::new([&extract(&project.0).unwrap()])
            .answer(Query::Usages, "event:extended", limit, 0, &[])
            .map_or(0, |answer| answer.total);
        (origin_total(), direct)
    });
    fs::write(&publisher_path, &publisher_source).unwrap();
    let stringify = |source: String| {
        source.replace(
        "final class Notice {",
        "final class Notice { public function __toString(): string { $this->Type = 'Other'; return ''; }",
    )
    };
    fs::write(
        &event_path,
        stringify(with_key(
            "sprintf(...[0 => (string) $this, 0 => 'demo:%s:%s', $this->Type, $this->verb])",
        )),
    )
    .unwrap();
    let overwritten_format = origin_total();
    let throwing_keys = [
        "sprintf(...[0 => 1 / 0, 0 => 'demo:%s:%s', $this->Type, $this->verb])",
        "implode(...[0 => 1 / 0, 0 => ':', ['demo', $this->category(), $this->action()]])",
        "join(...[0 => 1 / 0, 0 => ':', ['demo', $this->category(), $this->action()]])",
    ]
    .map(|key| {
        fs::write(&event_path, with_key(key)).unwrap();
        origin_total()
    });
    fs::write(&event_path, stringify(event_source.clone())).unwrap();
    fs::write(
        &publisher_path,
        publisher_source.replace(
            first_dispatch,
            "$this->dispatcher->dispatch(...[0 => (string) $notice, 0 => $notice, $notice->key()])",
        ),
    )
    .unwrap();
    let overwritten_event = origin_total();
    fs::write(&publisher_path, &publisher_source).unwrap();
    fs::write(&event_path, &event_source).unwrap();
    assert_eq!(
        (
            extension_totals,
            overwritten_format,
            overwritten_event,
            throwing_keys
        ),
        (
            [(4, 1), (4, 1), (4, 1), (4, 1), (1, 0), (1, 0)],
            1,
            1,
            [1; 3]
        )
    );
    for key in [
        "'demo:' . ($this->Type . ':') . $this->action()",
        r#""demo:{$this->Type}:{$this->action()}""#,
        r#""demo:$this->Type:$this->verb""#,
        "join(':', ['demo', $this->category(), $this->action()])",
        "implode(['demo:', $this->Type, ':', $this->verb])",
        "sprintf('demo:%s:%s', $this->Type, $this->action())",
        "sprintf('demo:%2$s:%1$s', $this->verb, $this->category())",
        "sprintf('%3$s:%s:%s', $this->Type, $this->verb, 'demo')",
        "sprintf('demo:%2$s:%3$s', 'unused', $this->Type, $this->verb)",
        "implode(':', ['first' => 'old', $this->category(...[]), ...['first' => 'demo', $this->action()]])",
        "sprintf(...[...self::KEY_ARGS[0], $this->Type, $this->verb])",
    ] {
        let source = with_key(key).replace(
            "final class Notice {",
            "final class Notice { private const KEY_ARGS = [['demo:%s:%s']];",
        );
        fs::write(&event_path, source).unwrap();
        assert_eq!(origin_total(), 4, "{key}");
    }
    for (key, event) in [
        (
            "sprintf(...['formatted:%2$s:%1$s', ...[$this->verb]], ...[$this->category()])",
            "formatted:Item:changed",
        ),
        (
            "implode(...['array' => ['combined', $this->category(), $this->action()], 'separator' => ':'])",
            "combined:Item:changed",
        ),
        (
            "join(...[['joined:', $this->Type, ':', $this->verb]])",
            "joined:Item:changed",
        ),
        (
            "implode(...self::SEPARATOR, ...[['parts', ...self::PIECES, $this->action()]])",
            "parts:Item:changed",
        ),
    ] {
        let source = with_key(key).replace(
            "final class Notice {",
            "final class Notice { private const JOIN_ARGS = [':', ['whole', 'array']]; private const SEPARATOR = [':']; private const PIECES = ['Item'];",
        );
        fs::write(&event_path, source).unwrap();
        let graph = Graph::new([&extract(&project.0).unwrap()]);
        let answer = graph
            .answer(Query::Usages, &format!("event:{event}"), limit, 0, &[])
            .unwrap();
        assert_eq!(answer.total, 3, "{key}");
        for occurrence in answer.occurrences {
            let json = serde_json::to_value(occurrence).unwrap();
            assert_eq!(
                json["details"]["dispatch_path"].as_array().unwrap().len(),
                2,
                "{key}"
            );
            assert_eq!(
                json["details"]["dispatch_path"][1]["dispatch"]["start"], unpacked_start,
                "{key}"
            );
        }
    }
    fs::write(
        &event_path,
        with_key("join(...self::JOIN_ARGS)").replace(
            "final class Notice {",
            "final class Notice { private const JOIN_ARGS = [':', ['whole', 'array']];",
        ),
    )
    .unwrap();
    let graph = Graph::new([&extract(&project.0).unwrap()]);
    let fixed = graph
        .answer(Query::Usages, "event:whole:array", limit, 0, &[])
        .unwrap();
    assert_eq!(
        fixed
            .occurrences
            .iter()
            .map(|item| (item.source.name.as_str(), item.details.dispatch_path.len()))
            .collect::<Vec<_>>(),
        [("Demo\\Publisher::publish", 0); 2]
    );
    for key in [
        "join(':', [...self::UNORDERED, $this->action()])",
        "implode(':', ['first' => 1 / 0, $this->category(), ...['first' => 'demo', $this->action()]])",
        "sprintf(...[...self::MISSING[9], 'demo:%s:%s', $this->Type, $this->verb])",
    ] {
        let source = with_key(key).replace(
            "final class Notice {",
            "final class Notice { private const UNORDERED = ['prefix' => 'demo', 'type' => 'Item']; private const MISSING = [[]];",
        );
        fs::write(&event_path, source).unwrap();
        assert_eq!(origin_total(), 1, "{key}");
    }
    fs::write(
        &event_path,
        with_key("sprintf('demo:%%%s:%2$s:%1$s:%s', $this->Type, $this->action())"),
    )
    .unwrap();
    assert_eq!(
        current_graph()
            .answer(
                Query::Usages,
                "event:demo:%Item:changed:Item:changed",
                limit,
                0,
                &[]
            )
            .unwrap()
            .total,
        3
    );
    fs::write(
        &caller_path,
        callers
            .replace("'removed', 'Item'", "'removed', 'Item', 'required'")
            .replace("'Item'", "'demo:Item:changed'"),
    )
    .unwrap();
    for key in ["$this->Type", "$this->category()"] {
        fs::write(&event_path, with_key(key)).unwrap();
        assert_eq!(origin_total(), 5, "{key}");
        fs::write(
            &event_path,
            with_key(key).replace("$this->type = $value;", "$this->Type = $value;"),
        )
        .unwrap();
        assert_eq!(origin_total(), 1, "{key}");
    }
    let direct_key = with_key("$this->Type");
    fs::write(&event_path, direct_key.replace("public function key()", "public function __call(string $method, array $args): string { return 'actual.' . getenv('MODE'); } private function key()")).unwrap();
    let inaccessible = origin_total();
    fs::write(&event_path, direct_key).unwrap();
    fs::write(
        &publisher_path,
        publisher_source.replace("string $type,", "bool $type,"),
    )
    .unwrap();
    let converted = origin_total();
    fs::write(&publisher_path, &publisher_source).unwrap();
    fs::write(&caller_path, callers).unwrap();
    assert_eq!((inaccessible, converted), (1, 1));
    for source in [
        with_key("sprintf('demo:%s:%s', $this->Type, $this->verb)").replace(
            "namespace Demo;",
            "namespace Demo; function sprintf($format, ...$args) { return 'other'; }",
        ),
        with_key("sprintf('demo:%s:%s', $this->Type, $this->verb)")
            .replace("$this->type = $value;", "$this->Type = $value;"),
        with_key("sprintf('demo:%s:%s', $this->Type, $this->verb, $this->unused)").replace(
            "private string $Type;",
            "private string $Type; private string $unused;",
        ),
        with_key("sprintf(...['demo:%s:%s', $this->Type, $this->verb, $this->unused])"),
        with_key(
            "sprintf(...[0 => ($this->verb = 'removed'), 0 => 'demo:%s:%s', $this->Type, $this->verb])",
        ),
        with_key("sprintf(...[...'unknown', 'demo:%s:%s', $this->Type, $this->verb])"),
        with_key(
            "implode(...['separator' => ':', 'array' => ['demo', $this->Type, $this->verb]], separator: ':')",
        ),
        with_key("join(...['separator' => ':', 'pieces' => ['demo', $this->Type, $this->verb]])"),
        with_key("sprintf('demo:%s:%s%', $this->Type, $this->verb)"),
        with_key("sprintf('demo:%s:%s%3$s', $this->Type, $this->verb)"),
        with_key("sprintf('demo:%s:%s%d', $this->Type, $this->verb, '1')"),
        with_key("join(':', ['demo', $this->Type, $this->verb])").replace(
            "namespace Demo;",
            "namespace Demo; function join($separator, $parts) { return 'other'; }",
        ),
        with_key("'demo:' . $this->Type . ':' . $this->action()")
            .replace("function action(): string", "function action(): bool"),
    ] {
        fs::write(&event_path, &source).unwrap();
        assert_eq!(origin_total(), 1, "{source}");
    }
    fs::write(&event_path, &event_source).unwrap();
    let promoted = |modifiers: &str| {
        event_source
            .replace("    private string $Type;\n", "")
            .replace("string $category,", &format!("{modifiers} string $Type,"))
            .replace("        $this->Type = $category;\n", "")
    };
    for visibility in ["private", "protected", "public"] {
        for suffix in ["", " readonly"] {
            let modifiers = format!("{visibility}{suffix}");
            fs::write(&event_path, promoted(&modifiers)).unwrap();
            assert_eq!(origin_total(), 4, "{modifiers}");
        }
    }
    for (writes, expected) in [
        ("$this->Type = $Type;", 4),
        ("$this->Type = $action; $this->Type = $Type;", 1),
    ] {
        let source = promoted("private").replace(
            "$this->verb = $action;",
            &format!("{writes} $this->verb = $action;"),
        );
        fs::write(&event_path, &source).unwrap();
        assert_eq!(origin_total(), expected, "{writes}");
    }
    let mutable = promoted("public");
    let direct = event_source.replace("$this->category()", "$this->Type");
    let alias_write = direct.replace(
        "$this->verb = $action;",
        "$this->verb = $action; $this->alias = $category;",
    );
    for source in [
        direct.clone(),
        promoted("private readonly")
            .replace("$this->category()", "$this->Type")
            .replace("$this->action()", "$this->verb"),
        direct.replace(
            "final class Notice {\n    private string $Type;",
            "class Base { protected string $Type; } final class Notice extends Base {",
        ),
    ] {
        fs::write(&event_path, &source).unwrap();
        assert_eq!(origin_total(), 4, "{source}");
    }
    for source in [
        direct.replace("$this->type = $value;", "$this->Type = $value;"),
        direct.replace("private string $Type;", "private bool $Type;"),
        direct.replace("string $category,", "bool $category,"),
        direct.replace(
            "private string $Type;",
            "private string $Type { get => strtoupper($this->Type); }",
        ),
        alias_write.replace(
            "final class Notice {",
            "final class Notice { public function __set(string $key, mixed $value): void { $this->Type = strtoupper($value); }",
        ),
        alias_write.replace(
            "final class Notice {",
            "class Base { public string $alias { set { $this->rename($value); } } } final class Notice extends Base { public function rename(string $value): void { $this->Type = strtoupper($value); }",
        ),
        direct.replace(
            "final class Notice {\n    private string $Type;",
            "class Base { protected string $Type; protected function normalize(): void { $this->Type = strtoupper($this->Type); } } final class Notice extends Base {",
        ).replace("$this->extra($unused);", "$this->normalize();"),
        direct.replace("function action(): string", "function action(): bool"),
    ] {
        fs::write(&event_path, &source).unwrap();
        assert_eq!(origin_total(), 1, "{source}");
    }
    fs::write(&caller_path, callers.replace("'Item'", "'42'")).unwrap();
    fs::write(
        &event_path,
        event_source
            .replace("string $category,", "int $category,")
            .replace("private string $Type;", "private int $Type;"),
    )
    .unwrap();
    let numeric_getter = current_graph()
        .answer(Query::Usages, "event:demo:42:changed", limit, 0, &[])
        .map(|answer| answer.total);
    fs::write(&caller_path, callers).unwrap();
    assert_eq!(numeric_getter.unwrap(), 3);
    let setter = mutable.replace(
        "string $unused)",
        "public string $unused { set { $this->Type = 'Other'; $this->unused = $value; } })",
    );
    let coerced = mutable
        .replace("public string $Type,", "public bool $Type,")
        .replace("function category(): string", "function category(): bool");
    let getter = mutable
        .replace(
            "string $unused)",
            "public string $unused { get { $this->Type = 'Other'; return $this->unused; } })",
        )
        .replace("$this->extra($unused)", "$this->extra($this->unused)");
    let explicit_setter = mutable.replace(
        "private string $verb;",
        "private string $verb { set { $this->Type = 'Other'; $this->verb = $value; } }",
    );
    let changed_keys = [setter, coerced, getter, explicit_setter].map(|source| {
        fs::write(&event_path, source).unwrap();
        origin_total()
    });
    assert_eq!(changed_keys, [1, 1, 1, 1]);
    for changed in [
        mutable.replace(
            "$this->verb = $action;",
            "$this->Type = $unused; $this->verb = $action;",
        ),
        mutable.replace("$this->type = $value;", "$this->Type = $value;"),
        mutable.replace("public string $Type,", "public string &$Type,"),
        mutable.replace(
            "public string $Type,",
            "public string $Type { get => strtoupper($this->Type); },",
        ),
    ] {
        fs::write(&event_path, changed).unwrap();
        assert_eq!(origin_total(), 1);
    }
    fs::write(&event_path, &event_source).unwrap();
    let constructor = |arguments: &str| {
        fs::write(
            &publisher_path,
            publisher_source.replace(
                "new Notice($type, $verb, $unused)",
                &format!("new Notice({arguments})"),
            ),
        )
        .unwrap();
    };
    constructor("$type, $verb, ...[], unused: $unused");
    let unpacked = origin_total();
    constructor("unused: ($type = 'Other'), category: $type, action: $verb");
    let reassigned = origin_total();
    constructor("category: $type, action: $verb");
    fs::write(
        &event_path,
        event_source.replace(
            "string $category, string $action, string $unused",
            "string $unused = '', string $category, string $action",
        ),
    )
    .unwrap();
    let set_target = |version: &str| target.set(version.parse().unwrap());
    let versioned_totals = ["8.0.0", "8.1.0"].map(|version| {
        set_target(version);
        current_graph()
            .answer(Query::Usages, "event:Item:versioned:added", limit, 0, &[])
            .map_or(0, |answer| answer.total)
    });
    assert_eq!(versioned_totals, [1, 0]);
    let named_after_spread = "$this->dispatcher->dispatch(...[$notice], eventName: $notice->key())";
    let second_dispatch =
        "$this->dispatcher->dispatch(...['eventName' => $notice->key(), 'event' => $notice])";
    let versioned_source = publisher_source
        .replace(first_dispatch, named_after_spread)
        .replace(second_dispatch, "");
    let constructor_source = fs::read_to_string(&event_path).unwrap();
    let constructor_publisher = fs::read_to_string(&publisher_path).unwrap();
    fs::write(&publisher_path, versioned_source).unwrap();
    fs::write(&event_path, with_key("implode(...[...['separator' => ':', 'array' => ['demo', $this->category(), $this->action()]]])")).unwrap();
    let spread_totals = ["8.0.0", "8.1.0"].map(|version| {
        set_target(version);
        origin_total()
    });
    assert_eq!(spread_totals, [1, 4]);
    fs::write(&event_path, constructor_source).unwrap();
    fs::write(&publisher_path, constructor_publisher).unwrap();
    let versioned_calls = ["8.0.0", "8.1.0"].map(|version| {
        set_target(version);
        origin_total()
    });
    assert_eq!((unpacked, reassigned, versioned_calls), (4, 1, [4, 1]));
    constructor("$unused . 'suffix', $type, $verb");
    let concatenated = origin_total();
    fs::write(&event_path, &event_source).unwrap();
    constructor("$type, $verb, $unused");
    fs::write(
        &caller_path,
        r#"<?php
namespace Demo;
function emit(Publisher $publisher): void {
    $publisher->publish(...['verb' => 'other', 'required' => 'ok'], verb: 'changed', type: 'Item');
}
"#,
    )
    .unwrap();
    assert_eq!((concatenated, origin_total()), (4, 1));
    fs::write(&caller_path, callers).unwrap();
    fs::write(
        project.0.join("src/renamer.php"),
        r#"<?php
namespace Demo;
class Renamer {
    public string $label = 'ok';
    public function __construct(string &$value) { $value = 'Other'; }
}
"#,
    )
    .unwrap();
    let spread_and_mutation = [
        "...['unused' => 'old', 'unused' => 'ok'], category: $type, action: $verb",
        "...[0 => 'Other'], category: $type, action: $verb, unused: $unused",
        "unused: (new class($type) extends Renamer {})->label, category: $type, action: $verb",
        r"...[0 => throw new \RuntimeException(), 0 => $type, $verb, $unused]",
    ]
    .map(|arguments| {
        constructor(arguments);
        origin_total()
    });
    assert_eq!(spread_and_mutation, [4, 1, 1, 1]);
    constructor("...[$type, $verb, ($type = 'Other')]");
    let captured_before_write = origin_total();
    constructor("...['unused' => ($type = 'Other'), 'category' => $type, 'action' => $verb]");
    let captured_after_write = origin_total();
    constructor("$type, $verb, $unused");
    fs::write(
        &caller_path,
        r#"<?php
namespace Demo;
function emit(Publisher $publisher, string $key): void {
    $publisher->publish('changed', 'Item', ...['unused' => 'ok', $key => 'ignored', 5 => 'z']);
}
"#,
    )
    .unwrap();
    assert_eq!(
        (captured_before_write, captured_after_write, origin_total()),
        (4, 1, 1)
    );
    fs::write(&caller_path, callers).unwrap();
    let nested_totals = ["8.0.0", "8.1.0"].map(|version| {
        set_target(version);
        constructor("...[...[$type, $verb], $unused]");
        let positional = origin_total();
        constructor("...[...['category' => $type, 'action' => $verb], 'unused' => $unused]");
        (positional, origin_total())
    });
    assert_eq!(nested_totals, [(4, 1), (4, 4)]);
    fs::write(
        &event_path,
        event_source.replace("string $unused)", "string $unused, string ...$extra)"),
    )
    .unwrap();
    constructor(
        "...[...['category' => $type, 'action' => $verb, 'unused' => $unused, null => 'old'], '' => 'new']",
    );
    assert_eq!(origin_total(), 4);
    constructor(
        "...['category' => $type, 'action' => $verb, 'unused' => $unused, self::EMPTY_KEY => 'old', '' => 'new']",
    );
    let null_key = origin_total();
    fs::write(&event_path, &event_source).unwrap();
    constructor("$type, $verb, $unused");
    fs::write(
        &caller_path,
        r#"<?php
namespace Demo;
function emit(Publisher $publisher): void {
    $flag = true;
    $offset = 1.0;
    $publisher->publish(...['changed', 'Other', $flag => 'Item', 'ok']);
    $publisher->publish(...['changed', 'Other', $offset => 'Item', 'ok']);
}
"#,
    )
    .unwrap();
    assert_eq!((null_key, origin_total()), (4, 3));
    let variable_calls = r#"<?php
namespace Demo;
function emit(Publisher $publisher, string $unknown, array $extra): void {
    $args = ['changed', 'Item', $unknown];
    $publisher->publish(...$args);
    $args = ['required' => $unknown, 'type' => 'Item', 'verb' => 'changed'];
    $publisher->publish(...$args);
    $tail = ['type' => 'Item'];
    $publisher->publish('changed', ...$tail, required: 'ok');
    $args = ['changed', $unknown, 'ok'];
    $publisher->publish(...$args);
    $args = ['changed', 'Item'];
    $publisher->publish(...$args);
    $publisher->publish(...$extra);
    $args = [7 => 'Item', 2 => 'changed', 9 => 'ok'];
    $publisher->publish(...$args);
    $args = ['type' => 'Item', 'verb' => 'changed', 'required' => 'ok'];
    $publisher->publish(...$args, type: 'Other');
    $head = ['changed', 'Item'];
    $empty = [];
    $publisher->publish(...$head, ...$empty);
    $publisher->publish(...$empty, ...$head, required: 'ok');
    $publisher->publish(...[...$head, 'ok']);
    $publisher->publish(...[...$args]);
    $publisher->publish(...['type' => 'Other', ...$args]);
    $publisher->publish(...[...$args, 'type' => 'Other']);
    $publisher->publish(...array(...[...$head], ...$empty, 'ok'));
    $publisher->publish(...[...$head, 1 => 'Other', 'ok']);
    $publisher->publish(...[...$head, ...$extra, 'ok']);
    $publisher->publish(...[...$args, 'ok']);
    $old = ['type' => 'Other'];
    $publisher->publish(...['changed', ...$old, 'type' => 'Item', 'required' => 'ok']);
}
"#;
    fs::write(&caller_path, variable_calls).unwrap();
    let event_sites = |source: &str| {
        let graph = current_graph();
        let answer = graph
            .answer(Query::Usages, "event:demo:Item:changed", limit, 0, &[])
            .unwrap();
        let lines: Vec<_> = answer
            .occurrences
            .iter()
            .filter(|o| o.source.name == "Demo\\emit")
            .map(|o| {
                let Locator::Php { start, .. } = o.locator else {
                    panic!("expected PHP call")
                };
                source[..*start as usize].lines().count()
            })
            .collect();
        (answer.total, lines)
    };
    let (_, lines) = event_sites(variable_calls);
    assert_eq!(lines, [5, 7, 9, 22, 23, 24, 25, 27, 32]);
    set_target("8.0.0");
    let (_, lines) = event_sites(variable_calls);
    assert_eq!(lines, [5, 7, 23, 27]);
    set_target("8.1.0");
    let returned_arrays = r#"<?php
namespace Demo;
final class Arguments {
    /** @return array{type: 'Item', verb: 'changed', required: string} */
    public function named(): array { return ['type' => 'Item', 'verb' => 'changed', 'required' => 'ok']; }
    /** @return list{'changed', 'Item', 'ok'} */
    public static function ordered(): array { return ['changed', 'Item', 'ok']; }
    /** @var array{type: 'Item', verb: 'changed', required: string} */
    public array $named = ['type' => 'Item', 'verb' => 'changed', 'required' => 'ok'];
    /** @var list{'changed', 'Item', 'ok'} */
    public static array $ordered = ['changed', 'Item', 'ok'];
    public array $unknown = ['changed', 'Item', 'ok'];
}
/** @return array{type: 'Item', verb: 'changed', required: 'ok'} */
function namedArgs(): array { return ['type' => 'Item', 'verb' => 'changed', 'required' => 'ok']; }
function unknownArgs(): array { return ['changed', 'Item', 'ok']; }
function emit(Publisher $publisher, Arguments $args): void {
    $publisher->publish(...$args->named());
    $publisher->publish(...namedArgs());
    $publisher->publish(...[...namedArgs(), 'required' => 'other']);
    $publisher->publish(...Arguments::ordered());
    $publisher->publish(...unknownArgs());
    $publisher->publish(...namedArgs(), verb: 'other');
    $publisher->publish(...[...$args->named(), 'type' => 'Other']);
    $publisher->publish(...openArgs());
    $publisher->publish(...optionalArgs());
    $ordered = Arguments::ordered();
    $publisher->publish(...$ordered);
    $publisher->publish(...$args->named);
    $publisher->publish(...Arguments::$ordered);
    $publisher->publish(...[...$args->named, 'required' => 'other']);
    $publisher->publish(...[...Arguments::$ordered, 1 => 'Other']);
    $publisher->publish(...$args->unknown);
    $publisher->publish(...$args->named, type: 'Other');
    $publisher->publish(...Defaults::NAMED);
    $publisher->publish(...Defaults::ORDERED);
    $publisher->publish(...[...Defaults::NAMED, 'required' => 'other']);
    $publisher->publish(...[...Defaults::ORDERED, 1 => 'Other']);
    $publisher->publish(...Defaults::NAMED, type: 'Item');
}
final class Defaults {
    public const NAMED = ['type' => 'Item', 'verb' => 'changed', 'required' => 'ok'];
    public const ORDERED = ['changed', 'Item', 'ok'];
}
/** @return list{'changed', 'Item', 'ok', ...<string>} */
function openArgs(): array { return ['changed', 'Item', 'ok']; }
/** @return array{type: 'Item', verb: 'changed', required?: string} */
function optionalArgs(): array { return ['type' => 'Item', 'verb' => 'changed']; }
"#;
    fs::write(&caller_path, returned_arrays).unwrap();
    let (_, lines) = event_sites(returned_arrays);
    assert_eq!(lines, [18, 19, 20, 21, 28, 29, 30, 31, 35, 36, 37]);
    let expression_calls = r#"<?php
namespace { const GLOBAL_ARGS = ['changed', 'Item', 'ok']; }
namespace Demo {
const ARGS = ['verb' => 'changed', 'type' => 'Item', 'required' => 'ok'];
function emit(Publisher $publisher, bool $flag, ?array $maybe): void {
    $known = ['verb' => 'changed', 'type' => 'Item', 'required' => 'ok'];
    $data = ['args' => $known];
    $key = 'known';
    $publisher->publish(...ARGS);
    $publisher->publish(...\GLOBAL_ARGS);
    $publisher->publish(...$data['args']);
    $publisher->publish(...($flag ? $known : ARGS));
    $publisher->publish(...($data['args'] ?? ARGS));
    $publisher->publish(...(match ($flag) { true => $known, false => ARGS }));
    $publisher->publish(...($copy = ARGS));
    $publisher->publish(...($known + []));
    $publisher->publish(...((array) $known));
    $publisher->publish(...(@$known));
    $publisher->publish(...($$key));
    $publisher->publish(...[...$data['args'], 'required' => 'other']);
    $publisher->publish(...[...ARGS, 'type' => 'Other']);
    $publisher->publish(...($maybe ?? ARGS));
    $publisher->publish(...($flag ? $known : ['verb' => 'other', 'type' => 'Item', 'required' => 'ok']));
}
}
"#;
    fs::write(&caller_path, expression_calls).unwrap();
    let (_, lines) = event_sites(expression_calls);
    assert_eq!(lines, (9..=20).collect::<Vec<_>>());
    let named_calls = r#"<?php
namespace Demo;
function emit(Publisher $publisher, string $unknown, array $extra): void {
    $known = 'Item';
    $key = 'type';
    $index = 1;
    $publisher->publish(required: $unknown, type: $known, verb: 'changed');
    $publisher->publish('changed', required: $unknown, type: 'Item');
    $publisher->publish('changed', 'Item', ...[], required: 'ok');
    $publisher->publish(...['changed', 'Item', $unknown]);
    $publisher->publish(...['type' => $known, 'required' => $unknown, 'verb' => 'changed']);
    $publisher->publish('changed', ...array('type' => 'old', 'type' => 'Item'), required: 'ok');
    $publisher->publish(...[7 => 'old', 2 => 'Item', '7' => 'changed'], ...['ok']);
    $publisher->publish(...['verb' => 'changed'], ...['Item', 'ok']);
    $publisher->publish(...['type' => 'Item'], ...['ok'], verb: 'changed');
    $publisher->publish(...[0.0 => 'changed', 1 => 'Item', 2 => 'ok']);
    $publisher->publish(...[...array(...[9 => 'changed', 4 => 'Item']), 'ok']);
    $publisher->publish(...['verb' => 'old', ...['type' => 'Item', 'verb' => 'changed'], 'required' => 'ok']);
    $publisher->publish(...[...['changed', 'Other'], 1 => 'Item', ...['ok']]);
    $publisher->publish(...[$key => 'Item', 'verb' => 'changed', 'required' => $unknown]);
    $publisher->publish(...['changed', 'Other', $index => 'Item', 'ok']);
    $publisher->publish(...['changed', ...[('ty' . 'pe') => 'Item', 'required' => 'ok']]);
    $publisher->publish(...['changed', 'Item', 'ok', ($unknown ? 'type' : 'unused') => 'Other']);
    $publisher->publish(...['changed', 'Item', 'ok', $key => 'Other']);
    $publisher->publish(...[...['verb' => 'changed', 'type' => 'Item'], 'verb' => 'other', 'required' => 'ok']);
    $publisher->publish(...['verb' => 'changed', ...['Item', 'ok']]);
    $publisher->publish(...['changed', 'Item', ...$extra]);
    $publisher->publish(...['verb' => 'old', $unknown => 'value'], verb: 'changed', type: 'Item', required: 'ok');
    $publisher->publish(...$extra, ...['other'], verb: 'changed', type: 'Item', required: 'ok', unused: '');
    $publisher->publish(...['changed', 'Item', 1 => 'Other', 'ok']);
    $publisher->publish(...['verb' => 'changed', 'Item', 'required' => 'ok']);
    $publisher->publish(...['changed', 'Item', $unknown => 'Other', 'ok']);
    $publisher->publish(...getArgs(), ...['changed', 'Item', 'ok']);
    $publisher->publish(type: 'Item', verb: 'changed');
    $publisher->publish(required: 'ok', type: $unknown, verb: 'changed');
    $publisher->publish('changed', 'Item', required: 'ok', typo: 'bad');
    $publisher->publish('changed', type: 'Item', verb: 'other', required: 'ok');
}
"#;
    fs::write(&caller_path, named_calls).unwrap();
    for (arguments, total) in [
        ("$type, $verb, $unused", 17),
        ("unused: $unused, action: $verb, category: $type", 17),
        ("$type, unused: $unused, action: $verb", 17),
        ("...[$type, $verb, $unused]", 17),
        (
            "...[...[self::CATEGORY => $type, ('act' . 'ion') => $verb], 'unused' => $unused]",
            17,
        ),
        (
            "...['category' => $type, 'action' => $verb, 'unused' => $unused, self::CATEGORY => $unused]",
            1,
        ),
        ("...[...[$type, ...[$verb]], $unused]", 17),
        (
            "...['category' => $unused, ...['category' => $type, 'action' => $verb], 'unused' => $unused]",
            17,
        ),
        ("...[...[$type, $verb, ($type = 'Other')]]", 17),
        (
            "...[...['unused' => ($type = 'Other'), 'category' => $type, 'action' => $verb]]",
            1,
        ),
        (
            "...['action' => $verb, 'category' => $type, 'unused' => $unused]",
            17,
        ),
        ("$type, ...array($verb), unused: $unused", 17),
        ("...[$type, $verb, 'unused' => $unused]", 17),
        (
            "...['category' => $type, 'action' => $verb, 'category' => $unused, 'unused' => $unused]",
            1,
        ),
        ("category: $type, action: $verb", 1),
        ("category: $type, Action: $verb, unused: $unused", 1),
    ] {
        constructor(arguments);
        let (actual, lines) = event_sites(named_calls);
        assert_eq!(
            lines,
            if total == 17 {
                (7..=22).collect::<Vec<_>>()
            } else {
                vec![]
            },
            "{arguments}"
        );
        assert_eq!(actual, total, "{arguments}");
    }
    fs::write(&caller_path, callers).unwrap();
    fs::write(&publisher_path, &publisher_source).unwrap();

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
    let wiring = ConstructorWiring {
        bindings: vec![ConstructorBinding {
            class: "Demo\\Publisher".to_owned(),
            slots: Some(vec![
                ConstructorSlot::Unknown,
                constructor_target("Demo\\ConcreteDispatcher"),
            ]),
        }],
        ..Default::default()
    };
    let graph = Graph::new([&extract_with_wiring(&project.0, &wiring).unwrap()]);
    let answer = graph
        .answer(Query::Usages, "event:demo:Item:changed", limit, 0, &[])
        .unwrap();
    assert_eq!(answer.total, 1);
}

#[test]
fn direct_dispatches_resolve_keys_of_locally_constructed_events() {
    let source = r#"<?php
namespace Symfony\Contracts\EventDispatcher;
interface EventDispatcherInterface {
    public function dispatch(object $event, ?string $eventName = null): object;
}
namespace Demo;
use Symfony\Contracts\EventDispatcher\EventDispatcherInterface;
final class OrderEvent {
    public const PAID = 'paid';
    private string $action;
    private string $entity;
    private object $subject;
    public function __construct(string $action, string $entity, object $subject, array $context = []) {
        $this->action = $action;
        $this->entity = $entity;
        $this->assign($subject);
    }
    public function key(): string { return implode('.', ['app', $this->entity(), $this->action()]); }
    public function rename(): void { $this->action = 'renamed'; }
    private function entity(): string { return $this->entity; }
    private function action(): string { return $this->action; }
    private function assign(object $subject): void { $this->subject = $subject; }
}
final class FixedEvent {
    private object $subject;
    public function __construct(object $subject) { $this->subject = $subject; }
    public function key(): string { return 'app.fixed'; }
}
final class Publisher {
    public function __construct(private EventDispatcherInterface $bus, private object $order) {}
    public function sites(object $order, array $context, string $action, bool $flag): void {
        $order->touch();
        $event = new OrderEvent('created', 'order', $this->order);
        $this->bus->dispatch($event, $event->key());
        $order->touch();
        $event = new OrderEvent(OrderEvent::PAID, 'order', $order, $this->context($context));
        $this->bus->dispatch($event, $event->key());
        if ($flag) {
            $nested = new OrderEvent('nested', 'order', $order);
            $this->bus->dispatch($nested, $nested->key());
        }
        try {
            $fixed = new FixedEvent($order);
            $this->bus->dispatch($fixed, $fixed->key());
        } finally {
            $order->touch();
        }
        array_map(function (object $item): void {
            $inner = new OrderEvent('closure', 'order', $item);
            $this->bus->dispatch($inner, $inner->key());
        }, $context);
        $unknown = new OrderEvent($action, 'order', $order);
        $this->bus->dispatch($unknown, $unknown->key());
        $changed = new OrderEvent('changed', 'order', $order);
        $changed->rename();
        $this->bus->dispatch($changed, $changed->key());
        $other = new OrderEvent('other', 'order', $order);
        $this->bus->dispatch($other, $event->key());
    }
    public function fixed(object $order): void {
        $event = new OrderEvent('leading', 'order', $order);
        $this->bus->dispatch($event, $event->key());
    }
    public function calls(object $order): void { $this->fixed($order); }
    private function context(array $context): array { return $context; }
}
"#;
    let project = Project::new(source);
    let evidence = extract(&project.0).unwrap();
    let actual: Vec<_> = evidence
        .occurrences
        .iter()
        .filter(|item| item.relation == Relation::Dispatches)
        .map(|item| {
            assert!(item.details.dispatch_path.is_empty());
            let Locator::Php { start, end, .. } = item.locator else {
                panic!("expected a PHP locator");
            };
            let names: Vec<_> = item
                .targets
                .iter()
                .map(|target| {
                    assert_eq!(target.resolution, Resolution::Possible);
                    target.identity.name.as_str()
                })
                .collect();
            (
                item.source.name.as_str(),
                &source[start as usize..end as usize],
                names,
            )
        })
        .collect();
    let sites = "Demo\\Publisher::sites";
    let expected = [
        (sites, "$event, $event", vec!["app.order.created"]),
        (sites, "$event, $event", vec!["app.order.paid"]),
        (sites, "$nested, $nested", vec!["app.order.nested"]),
        (sites, "$fixed, $fixed", vec!["app.fixed"]),
        (sites, "$inner, $inner", vec!["app.order.closure"]),
        (sites, "$unknown, $unknown", vec![]),
        (sites, "$changed, $changed", vec![]),
        (sites, "$other, $event", vec![]),
        (
            "Demo\\Publisher::fixed",
            "$event, $event",
            vec!["app.order.leading"],
        ),
    ]
    .map(|(source, arguments, names)| {
        (
            source,
            format!("$this->bus->dispatch({arguments}->key())"),
            names,
        )
    });
    assert_eq!(
        actual
            .iter()
            .map(|(source, call, names)| (*source, (*call).to_owned(), names.clone()))
            .collect::<Vec<_>>(),
        expected
    );
    let unresolved: Vec<_> = evidence.coverage[0]
        .gaps
        .iter()
        .filter(|gap| gap.relation == Some(Relation::Dispatches))
        .map(|gap| match gap.locator.as_ref().unwrap() {
            Locator::Php { start, end, .. } => &source[*start as usize..*end as usize],
            _ => panic!("expected a PHP locator"),
        })
        .collect();
    assert_eq!(
        unresolved,
        [
            "$this->bus->dispatch($unknown, $unknown->key())",
            "$this->bus->dispatch($changed, $changed->key())",
            "$this->bus->dispatch($other, $event->key())",
        ]
    );
}

#[test]
fn an_event_can_be_an_instance_of_a_concrete_descendant() {
    let project = Project::new(
        r#"<?php
namespace Symfony\Contracts\EventDispatcher;
interface EventDispatcherInterface {
    public function dispatch(object $event, ?string $eventName = null): object;
}
namespace Demo;
use Symfony\Contracts\EventDispatcher\EventDispatcherInterface;
interface Placed {}
class Order implements Placed {}
abstract class Reviewed extends Order {}
final class Paid extends Reviewed {}
final class Other {}
interface Flagged {}
class Sale {}
final class PlainSale extends Sale {}
final class FlaggedSale extends Sale implements Flagged {}
function flagged(EventDispatcherInterface $dispatcher, Sale&Flagged $sale): void { $dispatcher->dispatch($sale); }
function emit(EventDispatcherInterface $dispatcher, bool $paid, Order|Paid $union, Order $order, Placed $placed, Other $other): void {
    $event = $paid ? new Paid() : new Order();
    $dispatcher->dispatch($event);
    $dispatcher->dispatch($union);
    $dispatcher->dispatch($order);
    $dispatcher->dispatch(...[$order]);
    $dispatcher->dispatch($placed);
    $dispatcher->dispatch($other);
    $dispatcher->dispatch(new Order());
    $dispatcher->dispatch($order, 'named');
    new class extends Order {};
    if ($paid) { $late = new Paid(); } elseif ($order === $union) { $late = new Order(); }
    $dispatcher->dispatch($late);
}
"#,
    );
    let evidence = extract(&project.0).unwrap();
    let events: Vec<Vec<_>> = evidence
        .occurrences
        .iter()
        .filter(|item| item.relation == Relation::Dispatches)
        .map(|item| {
            assert!(
                item.targets
                    .iter()
                    .all(|target| target.resolution == Resolution::Possible)
            );
            item.targets
                .iter()
                .map(|target| target.identity.name.as_str())
                .collect()
        })
        .collect();
    let both = vec!["Demo\\Order", "Demo\\Paid"];
    assert_eq!(
        events,
        [
            vec!["Demo\\Flagged", "Demo\\FlaggedSale", "Demo\\Sale"],
            both.clone(),
            both.clone(),
            both.clone(),
            both.clone(),
            vec!["Demo\\Order", "Demo\\Paid", "Demo\\Placed"],
            vec!["Demo\\Other"],
            vec!["Demo\\Order"],
            vec!["named"],
            both,
        ]
    );
}
