use super::{Project, extract};
use std::fs;
use symgraph_graph::{Identity, Kind};

#[test]
fn listener_checks_get_first_parameter_classes_and_constructed_classes() {
    let source = r#"<?php
namespace Demo;
use Acme\VendorEvent;
interface Shipped {}
class Created {}
class Cancelled {}
class CancelledLate extends Cancelled {}
class ArchivedLate extends Archived {}
abstract class ArchivedPartly extends Archived {}
class Refunded {}
class RefundedLate extends Refunded {}
class RefundedLater extends Refunded {}
class Archived {}
class Imported {}
class Renamed {
    public static function self(): self { return new self(); }
}
class Moved {
    public static function late(): static { return new static(); }
}
class MovedFar extends Moved {}
class Listener {
    public function named(Created $event, int $other): void {}
    public function nullable(?Created $event): void {}
    public function nullUnion(null|Created $event): void {}
    public function vendor(VendorEvent $event): void {}
    public function missing(\Demo\Absent $event): void {}
    public function scalar(int $event): void {}
    public function untyped($event): void {}
    /** @param Created $event */
    public function documented($event): void {}
    public function anyObject(object $event): void {}
    public function union(Created|Cancelled $event): void {}
    public function intersection(Created&Shipped $event): void {}
    public function none(): void {}
}
function handle(Shipped $event): void {}
/** @param class-string<Archived> $known */
function build(string $dynamic, string $known, bool $flag): void {
    $name = Cancelled::class;
    new $name();
    new $known();
    $either = $flag ? Refunded::class : RefundedLate::class;
    new $either();
    new $dynamic();
    Imported::class;
    new class($flag) implements Shipped { public function __construct(bool $flag) {} };
    $later = static fn(): object => new \Acme\VendorEvent();
}
"#;
    let project = Project::new(source);
    fs::create_dir_all(project.0.join("vendor/acme/lib")).unwrap();
    fs::write(
        project.0.join("vendor/acme/lib/event.php"),
        "<?php namespace Acme;
class VendorEvent {}
class VendorListener { public function on(VendorEvent $event): void { new \\Demo\\Created(); } }",
    )
    .unwrap();
    let evidence = extract(&project.0).unwrap();
    let parameters: Vec<_> = evidence
        .first_parameter_classes
        .iter()
        .map(|(callable, class)| (callable.name.as_str(), class.name.as_str()))
        .collect();
    assert_eq!(
        parameters,
        [
            ("Demo\\Listener::missing", "Demo\\Absent"),
            ("Demo\\Listener::named", "Demo\\Created"),
            ("Demo\\Listener::nullUnion", "Demo\\Created"),
            ("Demo\\Listener::nullable", "Demo\\Created"),
            ("Demo\\Listener::vendor", "Acme\\VendorEvent"),
            ("Demo\\handle", "Demo\\Shipped"),
        ]
    );

    let (anonymous, named): (Vec<_>, Vec<_>) = evidence
        .constructed_classes
        .iter()
        .partition(|class| class.name.starts_with('{'));
    assert_eq!(
        named,
        [
            "Acme\\VendorEvent",
            "Demo\\Archived",
            "Demo\\ArchivedLate",
            "Demo\\Cancelled",
            "Demo\\Moved",
            "Demo\\Refunded",
            "Demo\\RefundedLate",
            "Demo\\Renamed",
        ]
        .map(|name| Identity::new(Kind::Class, name))
        .iter()
        .collect::<Vec<_>>()
    );
    let [anonymous] = anonymous.as_slice() else {
        panic!("one anonymous class expected: {anonymous:?}")
    };
    let hierarchy = evidence
        .message_hierarchies
        .iter()
        .find(|hierarchy| hierarchy.name == anonymous.name)
        .unwrap();
    assert_eq!(hierarchy.ancestors, ["Demo\\Shipped"]);
}
