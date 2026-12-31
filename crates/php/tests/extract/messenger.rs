use super::{Project, extract, extract_with_wiring};
use std::fs;
use symgraph_graph::{ConstructorSlot, ConstructorTarget, Kind, Locator, Relation, Resolution};

#[test]
fn messenger_dispatches_use_declared_parameters_and_confirmed_bus_ids() {
    use symgraph_graph::{ConstructorBinding, ConstructorWiring};

    let source = r#"<?php
namespace Symfony\Component\Messenger {
    /** @template-covariant TMessage of object = object */
    final class Envelope {
        public function __construct(object $message = new \stdClass()) {}
        public static function wrap(object $message): self {
            return $message instanceof self ? $message : new self($message);
        }
        public function with(object ...$stamps): static { return clone $this; }
        public function withoutAll(string $stampFqcn): self { return clone $this; }
        public function withoutStampsOfType(string $type): static { return clone $this; }
    }
    interface MessageBusInterface {
        public function dispatch(object $message, array $stamps = []): Envelope;
    }
    final class MessageBus implements MessageBusInterface {
        public function dispatch(object $message, array $stamps = []): Envelope { return new Envelope(); }
    }
}
namespace Demo {
    use Symfony\Component\Messenger\{Envelope, MessageBusInterface};
    interface Work {}
    interface Scheduled extends Work {}
    abstract class BaseJob implements Scheduled {}
    final class Job extends basejob {}
    final class OtherJob {}
    final class Renamed implements MessageBusInterface {
        public function dispatch(object $payload, array $stamps = []): Envelope { return new Envelope(); }
    }
    final class Unrelated {
        public function dispatch(object $message): void {}
    }
    final class Consumer {
        public function __construct(private readonly MessageBusInterface $bus) {}
        /**
         * @param Envelope<OtherJob> $generic
         * @param array{message: Envelope<Job>} $spread
         */
        public function send(object $opaque, array $arguments, Job|OtherJob $either, Job|Envelope $wrapped, Envelope $generic, array $spread): void {
            $this->bus->dispatch(new job());
            $this->bus?->dispatch(stamps: [new OtherJob()], message: new Job());
            $this->bus->dispatch(...['message' => new Job()]);
            $this->bus->dispatch($either);
            $this->bus->dispatch($wrapped);
            $this->bus->dispatch(new Envelope());
            $this->bus->dispatch($opaque);
            $this->bus->dispatch(...$arguments);
            (new Renamed())->dispatch(payload: new Job());
            $this->bus->dispatch(Envelope::wrap(Envelope::wrap(new Job()))->with(new OtherJob())->withoutAll('stamp')->withoutStampsOfType('type'));
            $this->bus->dispatch(new Envelope(message: new Envelope(new Job())));
            $this->bus->dispatch($generic);
            $this->bus->dispatch(...$spread);
            $this->bus->dispatch(new Envelope(new Envelope(Envelope::wrap(wrong: new Job()))));
            (new Unrelated())->dispatch(new Job());
            $this->bus->dispatch(...);
        }
    }
}
"#;
    let project = Project::new(source);
    let binding = |id: &str| ConstructorBinding {
        class: "Demo\\Consumer".into(),
        slots: Some(vec![ConstructorSlot::Service(ConstructorTarget {
            class: "Symfony\\Component\\Messenger\\MessageBus".into(),
            id: id.into(),
            ordinary: true,
        })]),
    };
    let expected_targets = [
        &["Demo\\Job"][..],
        &["Demo\\Job"],
        &["Demo\\Job"],
        &["Demo\\Job", "Demo\\OtherJob"],
        &["Demo\\Job"],
        &[],
        &[],
        &[],
        &["Demo\\Job"],
        &["Demo\\Job"],
        &["Symfony\\Component\\Messenger\\Envelope"],
        &["Demo\\OtherJob"],
        &["Demo\\Job"],
        &[],
    ];
    for (bindings, expected_bus) in [
        (
            vec![binding("command.bus"), binding("command.bus")],
            Some("command.bus"),
        ),
        (vec![binding("command.bus"), binding("query.bus")], None),
        (vec![binding("ineligible.bus")], None),
    ] {
        let evidence = extract_with_wiring(
            &project.0,
            &ConstructorWiring {
                bindings,
                messenger_buses: ["command.bus".into(), "query.bus".into()].into(),
                ..Default::default()
            },
        )
        .unwrap();
        let hierarchy = evidence
            .message_hierarchies
            .iter()
            .find(|item| item.name == r"Demo\Job")
            .unwrap();
        assert_eq!(
            hierarchy.ancestors,
            [r"Demo\BaseJob", r"Demo\Scheduled", r"Demo\Work"]
        );
        assert!(hierarchy.concrete && hierarchy.complete);
        let sites: Vec<_> = evidence
            .occurrences
            .iter()
            .filter(|site| site.relation == Relation::DispatchesMessage)
            .collect();
        assert_eq!(sites.len(), expected_targets.len());
        assert!(
            !evidence
                .occurrences
                .iter()
                .any(|site| site.relation == Relation::Dispatches)
        );
        for (index, (site, targets)) in sites.iter().zip(expected_targets).enumerate() {
            assert_eq!(
                site.targets
                    .iter()
                    .map(|target| {
                        assert_eq!(target.identity.kind, Kind::Message);
                        assert_eq!(target.resolution, Resolution::Possible);
                        target.identity.name.as_str()
                    })
                    .collect::<Vec<_>>(),
                targets,
                "{:?}",
                site.locator
            );
            assert_eq!(
                site.details.bus.as_deref(),
                if index != 8 { expected_bus } else { None }
            );
            assert!(
                evidence
                    .occurrences
                    .iter()
                    .any(|call| call.relation == Relation::Calls && call.locator == site.locator)
            );
            let gaps: Vec<_> = evidence.coverage[0]
                .gaps
                .iter()
                .filter(|gap| {
                    gap.relation == Some(Relation::DispatchesMessage)
                        && gap.locator.as_ref() == Some(&site.locator)
                })
                .collect();
            assert_eq!(
                gaps.len(),
                usize::from((4..8).contains(&index) || index == 13)
            );
            if let Some(gap) = gaps.first() {
                assert_eq!(gap.bus.as_deref(), expected_bus);
            }
        }
    }
}

#[test]
fn messenger_wrapper_paths_bind_each_method_and_preserve_direct_evidence() {
    let source = r#"<?php
namespace Symfony\Component\Messenger {
    final class Envelope {
        public function __construct(object $message) {}
        public static function wrap(object $message): self {
            return $message instanceof self ? $message : new self($message);
        }
    }
    interface MessageBusInterface {
        public function dispatch(object $message, array $stamps = []): Envelope;
    }
}
namespace Demo {
    use Symfony\Component\Messenger\{MessageBusInterface, Envelope};
    final class Job {}
    final class OtherJob {}
    final class Text implements \Stringable {
        public function __toString(): string { return 'text'; }
    }
    interface Wrapper {
        public function forward(object $message): Envelope;
    }
    final class Publisher implements Wrapper {
        public function __construct(private MessageBusInterface $bus) {}
        public function forward(object $payload): Envelope {
            $copy = Envelope::wrap($payload);
            $result = $this->bus?->dispatch(...['message' => $copy]);
            return $this->bus->dispatch($payload);
        }
        public function fixed(): void {
            $message = new Envelope(new Job());
            $this->bus->dispatch($message);
            if (true) { $this->bus->dispatch(new OtherJob()); }
        }
        public function inline(): Envelope {
            return $this->bus->dispatch(new OtherJob());
        }
        public function invalidated(object $message): void {
            $this->bus->dispatch(stamps: [($message = new OtherJob())], message: $message);
            $this->bus->dispatch($message);
        }
        public function enveloped(Envelope $envelope): void {
            $this->bus->dispatch($envelope);
        }
        public function localEnvelope(): void {
            $copy = Envelope::wrap(new Job());
            $this->enveloped($copy);
        }
        public function coerced(Job|string $message): void {
            $this->bus->dispatch($message);
        }
        public function deferred(): iterable {
            $this->bus->dispatch(new OtherJob());
            yield 1;
        }
        public function twice(): void { $this->fixed(); }
    }
    final class Namesake {
        public function dispatch(object $message): void {}
        public function wrapper(): void { $this->dispatch(new OtherJob()); }
    }
}
"#;
    let project = Project::new(source);
    let invocations = r#"<?php
namespace Demo;
use Symfony\Component\Messenger\Envelope;
function invoke(Wrapper $possible, Publisher $publisher, Namesake $namesake, Job|OtherJob $choice): void {
    $possible->forward(...['payload' => $choice]);
    $possible->forward(message: new Job());
    $publisher->fixed();
    $publisher->inline();
    $publisher->invalidated(new Job());
    $publisher->enveloped(Envelope::wrap(new OtherJob()));
    $publisher->enveloped(new Job());
    $publisher->coerced(new Text());
    $publisher->deferred();
    $publisher->twice();
    $namesake->wrapper();
}
"#;
    fs::write(project.0.join("src/invocations.php"), invocations).unwrap();
    let evidence = extract(&project.0).unwrap();
    let message_sites: Vec<_> = evidence
        .occurrences
        .iter()
        .filter(|site| site.relation == Relation::DispatchesMessage)
        .collect();
    let derived: Vec<_> = message_sites
        .iter()
        .copied()
        .filter(|site| !site.details.dispatch_path.is_empty())
        .collect();
    let outer: Vec<_> = derived
        .iter()
        .copied()
        .filter(|site| site.source.name == "Demo\\invoke")
        .collect();
    assert_eq!(outer.len(), 4, "{outer:?}");
    let text = |locator: &Locator| match locator {
        Locator::Php {
            path, start, end, ..
        } => {
            let contents = match path.as_str() {
                "src/app.php" => source,
                "src/invocations.php" => invocations,
                _ => panic!("unexpected path: {path}"),
            };
            &contents[*start as usize..*end as usize]
        }
        _ => panic!("expected PHP locator"),
    };
    assert_eq!(
        outer
            .iter()
            .map(|site| text(&site.locator))
            .collect::<Vec<_>>(),
        [
            "$possible->forward(...['payload' => $choice])",
            "$publisher->fixed()",
            "$publisher->inline()",
            "$publisher->enveloped(Envelope::wrap(new OtherJob()))"
        ]
    );
    assert!(derived.iter().all(|site| site.details.bus.is_none()));
    let forwarded = outer
        .iter()
        .find(|site| site.details.dispatch_path.len() == 2)
        .unwrap();
    assert_eq!(
        forwarded
            .targets
            .iter()
            .map(|target| target.identity.name.as_str())
            .collect::<Vec<_>>(),
        ["Demo\\Job", "Demo\\OtherJob"]
    );
    assert!(
        forwarded
            .details
            .dispatch_path
            .iter()
            .all(|path| path.wrapper.name == "Demo\\Publisher::forward")
    );
    assert_eq!(
        forwarded
            .details
            .dispatch_path
            .iter()
            .map(|path| text(&path.dispatch))
            .collect::<Vec<_>>(),
        [
            "$this->bus?->dispatch(...['message' => $copy])",
            "$this->bus->dispatch($payload)"
        ]
    );
    assert!(message_sites.iter().any(|site| {
        site.source.name == "Demo\\Publisher::forward"
            && site.targets.is_empty()
            && site.details.dispatch_path.is_empty()
    }));
    assert!(outer.iter().any(|site| {
        text(&site.locator) == "$publisher->enveloped(Envelope::wrap(new OtherJob()))"
            && site
                .targets
                .iter()
                .map(|target| target.identity.name.as_str())
                .eq(["Demo\\OtherJob"])
    }));
    assert!(
        derived
            .iter()
            .any(|site| site.source.name == "Demo\\Publisher::twice")
    );
    assert!(derived.iter().any(|site| {
        site.source.name == "Demo\\Publisher::localEnvelope"
            && site
                .targets
                .iter()
                .map(|target| target.identity.name.as_str())
                .eq(["Demo\\Job"])
    }));
}

#[test]
fn messenger_envelope_modifiers_and_escaping_locals() {
    let source = r#"<?php
namespace Symfony\Component\Messenger {
    interface StampInterface {}
}
namespace Symfony\Component\Messenger\Stamp {
    final class ReceivedStamp implements \Symfony\Component\Messenger\StampInterface {
        public function __construct(string $transportName) {}
    }
    final class TransportNamesStamp implements \Symfony\Component\Messenger\StampInterface {
        public function __construct(array|string $transportNames) {}
    }
}
namespace Symfony\Component\Messenger {
    final class Envelope {
        public function __construct(private object $message, array $stamps = []) {}
        public function with(StampInterface ...$stamps): static { return clone $this; }
        public function withoutAll(string $stampFqcn): self { return clone $this; }
        public function withoutStampsOfType(string $type): self { return clone $this; }
    }
    interface MessageBusInterface {
        public function dispatch(object $message, array $stamps = []): Envelope;
    }
}
namespace Demo {
    use Symfony\Component\Messenger\{Envelope, MessageBusInterface, StampInterface};
    use Symfony\Component\Messenger\Stamp\{ReceivedStamp as Receipt, TransportNamesStamp};
    final class Job {}
    final class OtherJob {}
    final class Mutator {
        public function __construct(Envelope $message) {
            $message->__construct(new OtherJob());
        }
    }
    final class StampedJob {
        public function __construct(int $id) {}
    }
    final class StampMutator {
        public function __construct(Receipt $stamp) {
            $stamp->__construct('changed');
        }
    }
    final class Publisher {
        public function __construct(private MessageBusInterface $bus) {}
        public function modifiers(StampInterface ...$stamps): void {
            $this->bus->dispatch((new Envelope(new Job()))->with(...$stamps));
            $this->bus->dispatch((new Envelope(new Job()))?->with(...$stamps));
            $this->bus->dispatch((new Envelope(new Job()))?->withoutAll('stamp'));
            $this->bus->dispatch((new Envelope(new Job()))?->withoutStampsOfType('stamp'));
        }
        public function stamped(StampInterface $extra, array $unknown, string $transport, int $id): void {
            $this->bus->dispatch(new StampedJob($id), [new TransportNamesStamp('direct')]);
            $this->bus->dispatch(
                (new Envelope(new Job(), [new Receipt('initial')]))->with(last: new Receipt('with')),
                stamps: [new Receipt(transportName: 'dispatch'), new TransportNamesStamp(['a', 'b'])],
            );
            $this->bus->dispatch((new Envelope(new Job(), [new Receipt('initial')]))->withoutAll(Receipt::class));
            $this->bus->dispatch((new Envelope(new Job(), [new Receipt('initial')]))->withoutStampsOfType(StampInterface::class));
            $this->bus->dispatch(new Envelope(new Envelope(new Job(), [new Receipt('initial')])));
            $this->bus->dispatch(new Envelope(new Job(), [new Receipt('initial')]), $unknown);
            $this->bus->dispatch(new Job(), [new Receipt($transport), new TransportNamesStamp([])]);
            $this->bus->dispatch((new Envelope(new Job()))->with(...['first' => new Receipt('first')], last: new Receipt('last')));
            $stamp = new Receipt('before');
            $envelope = new Envelope(new Job(), [$stamp]);
            $mutator = new StampMutator($stamp);
            $this->bus->dispatch($envelope);
        }
        public function stampedArrayEscape(): void {
            $stamp = new Receipt('before');
            $copies = [$stamp];
            $envelope = new Envelope(new Job(), [$stamp]);
            $mutator = new StampMutator($copies[0]);
            $this->bus->dispatch($envelope);
        }
        public function stampedWrapper(Envelope $message, Receipt $stamp, array $stamps): void {
            $stampCopy = $stamp;
            $stampsCopy = $stamps;
            $copy = $message->with($stampCopy);
            $this->bus->dispatch($copy, $stampsCopy);
        }
        public function stampedScalars(int $id, string $transport, array $names): void {
            $receipt = new Receipt($transport);
            $stamps = ['receipt' => $receipt, new TransportNamesStamp($names)];
            $this->bus->dispatch(new Envelope(new StampedJob($id), $stamps));
        }
        public function stampedInline(int $id, string $transport): void {
            $this->bus->dispatch(new StampedJob($id), [new Receipt($transport), new TransportNamesStamp('inline')]);
        }
        public function constructorEscape(): void {
            $message = new Envelope(new Job());
            $mutator = new Mutator($message);
            $this->bus->dispatch($message);
        }
        public function dispatchEscape(): void {
            $message = new Envelope(new Job());
            $unrelated = new Envelope(new OtherJob());
            $this->bus->dispatch($message);
            $this->bus->dispatch($message);
            $this->bus->dispatch($unrelated);
        }
    }
    function invoke(Publisher $publisher): void {
        $publisher->constructorEscape();
        $publisher->dispatchEscape();
        $publisher->stampedWrapper(new Envelope(new Job(), [new Receipt('outer')]), new Receipt('inner'), [new TransportNamesStamp('override')]);
        $publisher->stampedScalars(2, 'received', ['first', 'second']);
        $publisher->stampedInline(3, 'inline-receipt');
        $publisher->stampedInline(4, 42);
    }
}
"#;
    let project = Project::new(source);
    let evidence = extract(&project.0).unwrap();
    let direct: Vec<_> = evidence
        .occurrences
        .iter()
        .filter(|site| {
            site.relation == Relation::DispatchesMessage
                && site.details.dispatch_path.is_empty()
                && !site.source.name.contains("::stamped")
        })
        .map(|site| {
            (
                site.source.name.as_str(),
                site.targets
                    .iter()
                    .map(|target| target.identity.name.as_str())
                    .collect::<Vec<_>>(),
            )
        })
        .collect();
    let outer: Vec<_> = evidence
        .occurrences
        .iter()
        .filter(|site| {
            site.relation == Relation::DispatchesMessage && site.source.name == "Demo\\invoke"
        })
        .map(|site| {
            site.targets
                .iter()
                .map(|target| target.identity.name.as_str())
                .collect::<Vec<_>>()
        })
        .collect();
    assert_eq!(
        (direct, outer),
        (
            vec![
                ("Demo\\Publisher::modifiers", vec!["Demo\\Job"]),
                ("Demo\\Publisher::modifiers", vec!["Demo\\Job"]),
                ("Demo\\Publisher::modifiers", vec!["Demo\\Job"]),
                ("Demo\\Publisher::modifiers", vec!["Demo\\Job"]),
                ("Demo\\Publisher::constructorEscape", vec![]),
                ("Demo\\Publisher::dispatchEscape", vec!["Demo\\Job"]),
                ("Demo\\Publisher::dispatchEscape", vec![]),
                ("Demo\\Publisher::dispatchEscape", vec!["Demo\\OtherJob"]),
            ],
            vec![
                vec!["Demo\\Job"],
                vec!["Demo\\OtherJob"],
                vec!["Demo\\Job"],
                vec!["Demo\\StampedJob"],
                vec!["Demo\\StampedJob"],
                vec!["Demo\\StampedJob"],
            ],
        )
    );
    use symgraph_graph::StampEvidence::{Absent, Possible, Present};
    let stamped: Vec<_> = evidence
        .occurrences
        .iter()
        .filter(|site| {
            site.relation == Relation::DispatchesMessage
                && site.source.name == "Demo\\Publisher::stamped"
        })
        .map(|site| {
            (
                &site.details.stamps.received,
                &site.details.stamps.transport_names,
            )
        })
        .collect();
    assert_eq!(
        stamped,
        [
            (&Absent, &Present(Some(vec!["direct".into()]))),
            (
                &Present(Some("dispatch".into())),
                &Present(Some(vec!["a".into(), "b".into()]))
            ),
            (&Absent, &Absent),
            (&Absent, &Absent),
            (&Absent, &Absent),
            (&Present(None), &Possible),
            (&Present(None), &Present(Some(vec![]))),
            (&Present(Some("last".into())), &Absent),
            (&Possible, &Possible),
        ]
    );
    let array_escape = evidence
        .occurrences
        .iter()
        .find(|site| {
            site.relation == Relation::DispatchesMessage
                && site.source.name == "Demo\\Publisher::stampedArrayEscape"
        })
        .unwrap();
    assert_eq!(array_escape.targets[0].identity.name, "Demo\\Job");
    assert_eq!(array_escape.details.stamps.received, Possible);
    let scalar_paths: Vec<_> = evidence
        .occurrences
        .iter()
        .filter(|site| site.source.name == "Demo\\invoke")
        .flat_map(|site| &site.details.dispatch_path)
        .filter(|path| {
            path.wrapper.name.ends_with("::stampedScalars")
                || path.wrapper.name.ends_with("::stampedInline")
        })
        .map(|path| (&path.stamps.received, &path.stamps.transport_names))
        .collect();
    assert_eq!(
        scalar_paths,
        [
            (
                &Present(Some("received".into())),
                &Present(Some(vec!["first".into(), "second".into()]))
            ),
            (
                &Present(Some("inline-receipt".into())),
                &Present(Some(vec!["inline".into()]))
            ),
            (&Present(None), &Present(Some(vec!["inline".into()]))),
        ]
    );
    assert!(evidence.occurrences.iter().any(|site| {
        site.source.name == "Demo\\invoke"
            && site.details.dispatch_path.iter().any(|path| {
                path.wrapper.name == "Demo\\Publisher::stampedWrapper"
                    && path.stamps.received == Present(Some("inner".into()))
                    && path.stamps.transport_names == Present(Some(vec!["override".into()]))
            })
    }));
}

#[test]
fn messenger_wrapper_stops_at_invalid_dispatch_binding() {
    let project = Project::new(
        r#"<?php
namespace Symfony\Component\Messenger {
    final class Envelope {}
    interface MessageBusInterface {
        public function dispatch(object $message): Envelope;
    }
}
namespace Demo {
    use Symfony\Component\Messenger\MessageBusInterface;
    final class Job {}
    final class OtherJob {}
    final class Publisher {
        public function __construct(private MessageBusInterface $bus) {}
        public function publish(): void {
            $this->bus->dispatch(new Job());
            $this->bus->dispatch(unknown: new Job());
            $this->bus->dispatch(new OtherJob());
        }
    }
    function invoke(Publisher $publisher): void { $publisher->publish(); }
}
"#,
    );
    let evidence = extract(&project.0).unwrap();
    let targets: Vec<_> = evidence
        .occurrences
        .iter()
        .filter(|site| {
            site.relation == Relation::DispatchesMessage && site.source.name == "Demo\\invoke"
        })
        .flat_map(|site| {
            site.targets
                .iter()
                .map(|target| target.identity.name.as_str())
        })
        .collect();
    assert_eq!(targets, ["Demo\\Job"]);
}

#[test]
fn messenger_wrapper_respects_private_method_binding() {
    let project = Project::new(
        r#"<?php
namespace Symfony\Component\Messenger {
    final class Envelope {}
    interface MessageBusInterface {
        public function dispatch(object $message): Envelope;
    }
}
namespace Demo {
    use Symfony\Component\Messenger\MessageBusInterface;
    final class Job {}
    final class OtherJob {}
    class Base {
        public function __construct(protected MessageBusInterface $bus) {}
        public function run(): void { $this->send(); }
        private function send(): void { $this->bus->dispatch(new Job()); }
    }
    class Child extends Base {
        private function send(): void { $this->bus->dispatch(new OtherJob()); }
    }
}
"#,
    );
    let evidence = extract(&project.0).unwrap();
    let targets: Vec<_> = evidence
        .occurrences
        .iter()
        .filter(|site| {
            site.relation == Relation::DispatchesMessage && site.source.name == "Demo\\Base::run"
        })
        .flat_map(|site| {
            site.targets
                .iter()
                .map(|target| target.identity.name.as_str())
        })
        .collect();
    assert_eq!(targets, ["Demo\\Job"]);
}

#[test]
fn messenger_wrapper_checks_constructed_message_entry_arguments() {
    let project = Project::new(
        r#"<?php
namespace Symfony\Component\Messenger {
    final class Envelope {}
    interface MessageBusInterface {
        public function dispatch(object $message): Envelope;
    }
}
namespace Demo {
    use Symfony\Component\Messenger\MessageBusInterface;
    final class Job {}
    final class Unrelated {}
    final class Guard {}
    final class Publisher {
        public function __construct(private MessageBusInterface $bus) {}
        public function publish(Guard $guard): void { $this->bus->dispatch(new Job()); }
    }
    function invalid(Publisher $publisher): void { $publisher->publish(new Unrelated()); }
    function valid(Publisher $publisher): void { $publisher->publish(new Guard()); }
    function possible(Publisher $publisher, object $guard): void { $publisher->publish($guard); }
}
"#,
    );
    let evidence = extract(&project.0).unwrap();
    let mut sources: Vec<_> = evidence
        .occurrences
        .iter()
        .filter(|site| {
            site.relation == Relation::DispatchesMessage && !site.details.dispatch_path.is_empty()
        })
        .map(|site| site.source.name.as_str())
        .collect();
    sources.sort_unstable();
    assert_eq!(sources, ["Demo\\possible", "Demo\\valid"]);
}

#[test]
fn a_message_can_be_an_instance_of_a_concrete_descendant() {
    let project = Project::new(
        r#"<?php
namespace Symfony\Component\Messenger {
    /** @template-covariant TMessage of object = object */
    final class Envelope {
        public function __construct(object $message) {}
        public static function wrap(object $message): self { return new self($message); }
    }
    interface MessageBusInterface {
        public function dispatch(object $message, array $stamps = []): Envelope;
    }
}
namespace Demo {
    use Symfony\Component\Messenger\{Envelope, MessageBusInterface};
    class Job {}
    abstract class Reviewed extends Job {}
    final class Paid extends Reviewed {}
    final class Sender {
        public function __construct(private readonly MessageBusInterface $bus) {}
        public function direct(bool $paid, Job|Paid $union, Job $job): void {
            $message = $paid ? new Paid() : new Job();
            $this->bus->dispatch($message);
            $this->bus->dispatch($union);
            $this->bus->dispatch($job);
            $this->bus->dispatch(new Envelope($job));
            $this->bus->dispatch(new Job());
            $this->bus->dispatch(Envelope::wrap(new Job()));
        }
        private function send(object $message): void { $this->bus->dispatch($message); }
        public function wrapped(Job $job): void {
            $this->send($job);
            $this->send(new Job());
        }
    }
}
"#,
    );
    let evidence = extract(&project.0).unwrap();
    let messages = |source: &str| -> Vec<Vec<_>> {
        evidence
            .occurrences
            .iter()
            .filter(|item| {
                item.relation == Relation::DispatchesMessage && item.source.name == source
            })
            .map(|item| {
                item.targets
                    .iter()
                    .map(|target| target.identity.name.clone())
                    .collect()
            })
            .collect()
    };
    let both = ["Demo\\Job", "Demo\\Paid"].map(String::from).to_vec();
    let one = vec!["Demo\\Job".to_owned()];
    assert_eq!(
        messages("Demo\\Sender::direct"),
        [
            both.clone(),
            both.clone(),
            both.clone(),
            both.clone(),
            one.clone(),
            one.clone(),
        ]
    );
    assert_eq!(messages("Demo\\Sender::wrapped"), [both, one]);
}
