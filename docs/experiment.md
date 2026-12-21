# SymGraph CLI experiment

Continue with the CLI for occasional investigations. The fixture linked PHP calls, event dispatches, listener registrations and service wiring. In one development container, each fresh invocation took about 9–12 seconds, with up to about 1.31 GiB of sampled process-tree RSS. Graph lookup took at most 16 ms across both passes. Reusing a graph could cut latency during multi-query investigations. Measure repeated-query workflows and the expected memory cost of keeping a graph before committing to a long-lived process.

## Reproduce

Build for the target container's OS and architecture. Run the fixture checks from the repository root with a compatible PHP CLI and Composer.

```sh
cargo build --release --locked
cargo test --workspace --locked
composer --working-dir=tests/fixtures/symfony install --no-interaction
python3 tests/fixture_acceptance.py target/release/symgraph
```

On Linux, make the release binary and [measurement script](../scripts/measure.py) available in the existing dev container. Run from the application root with installed vendor dependencies and a bootable dev kernel. These subjects are public Symfony names. Substitute subjects present in the target application as needed.

```sh
symgraph --version
symgraph references 'Symfony\Component\HttpKernel\EventListener\RouterListener::onKernelRequest'
symgraph dependencies 'event:kernel.request'
symgraph callers 'Symfony\Component\HttpKernel\EventListener\RouterListener::onKernelRequest'
python3 /path/to/measure.py /path/to/symgraph dependencies 'event:kernel.request'
```

Repeat the measurement command for each query with fixed inputs. The script samples the sum of resident memory reported for the parent and its current descendants through Linux procfs. Samples are about 10 ms apart plus traversal and scheduling time. Brief peaks can fall between samples, and shared pages may be counted for multiple processes. The reported value is a sampled maximum of this sum. The script invokes SymGraph with `--diagnostics` and prints phase timings, stdout answer size, occurrence counts and source coverage aggregates.

## Controlled fixture

The independent [fixture answer key](../tests/fixtures/symfony/README.md) defines the sites and wiring. All seven executable acceptance methods passed against the release binary. The fixed-input query scenarios compare canonical JSON across three fresh processes. The fixture used Symfony 8.2.2 and PHP 8.5.4.

The scores below apply to the hand-checked queries and sites only. Precision divides matched occurrences by returned occurrences in the scored scope. Recall divides matched occurrences by keyed occurrences in that scope. Matching includes the site and the target identity or the expected unresolved state. Possible target inclusion is scored separately.

| Edge family | Scored scope | Precision | Recall | Unresolved occurrences |
| --- | --- | ---: | ---: | ---: |
| PHP calls | Two calls to the saved method and eight distinct calls in the type probe, including the nested getter and the dynamic selector | 10/10 | 10/10 | 1 |
| PHP named references | Class-like names in the type probe, including the two uses of the inherited class name | 6/6 | 6/6 | 0 |
| Inheritance | The inherited class declaration | 1/1 | 1/1 | 0 |
| Implementations | The two implementation declarations | 2/2 | 2/2 | 0 |
| Event dispatch | Literal event name and class inferred from the event object | 2/2 | 2/2 | 0 |
| Service class binding | Two hidden store definitions and one ordinary definition | 3/3 | 3/3 | 0 |
| Service aliases | One explicit hidden alias | 1/1 | 1/1 | 0 |
| Service injection | One nested reference with exact argument path and one scalar negative control | 1/1 | 1/1 | 0 |
| Event listeners | One keyed subscriber-method registration and one keyed closure registration | 2/2 | 2/2 | 1 |

The interface and union calls included all four keyed implementation candidates across two sites. Both keyed event names appeared as possible default-dispatcher targets. There were no missed occurrences in the scored fixture. The dynamic selector and the closure had no callable target. Subscriber origin was absent from the export. Factory wiring, late registrations and broader application accuracy were outside the scored key.

From the fixture root, use the following additional lookups to reproduce the scores for named references, inheritance, implementations and both kinds of event name. Check each PHP byte range against the fixture source and count each range once per relation. In `probe`, the reference ranges cover `Operation`, `Inherited` twice, `Alternate`, `Box` and `Listener`. The nested getter and the following `run` invocation occupy separate ranges.

```sh
symgraph dependencies 'Fixture\probe'
symgraph dependencies 'Fixture\Inherited'
symgraph dependencies 'Fixture\Base'
symgraph dependencies 'Fixture\Alternate'
symgraph dependencies 'Fixture\Processor::process'
symgraph dependencies 'Fixture\Processor::processByClass'
```

## Development container

All three queries completed using SymGraph 0.1.0 with Mago 1.68.0, PHP 8.3.37 and Symfony 7.4.27 on Linux x86-64 with glibc 2.39. The container reported 16 visible processors and unlimited cgroup CPU quota and memory maximum. The existing dev cache was present. Each run rebuilt the graph, and the OS page cache and Symfony cache were retained. The release executable ran from temporary storage with existing dependencies and configuration.

| Source | Scope | Observations | Gaps |
| --- | --- | --- | ---: |
| PHP | 4,000+ files under `src/`, 350,000+ lines | 20,000+ vendor files scanned from 20,000+ PHP files present, 144 stub files, 130,000+ declarations, 130,000+ occurrences | 2,500+ |
| Ordinary container | Dev service export | 5,000+ definitions, 250+ aliases, 12,000+ typed references | 1,000+ |
| Hidden container | Dot-prefixed dev service export | 6,500+ definitions, 650+ aliases, 8,000+ typed references | 4,500+ |
| Event dispatcher | Default dispatcher | 200+ event keys, 400+ registrations | 0 |

The PHP gap count includes unresolved targets and input or parser gaps. The answer exposes a capped gap sample, so the aggregate unresolved PHP target count is unavailable. Each sampled live query returned zero unresolved matches. Live precision, recall and candidate coverage have unavailable denominators because the selected application had no independent occurrence key.

| Query | Returned occurrences | Wall seconds | PHP seconds | Console seconds | Graph seconds | Lookup ms | Peak tree RSS MiB |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Listener references | 1 | 11.858 | 8.032 | 3.201 | 0.468 | 2.69 | 1,334 |
| Event dependencies | 20 | 9.202 | 5.412 | 3.196 | 0.431 | 13.97 | 1,334 |
| Listener callers | 0 | 9.384 | 5.548 | 3.229 | 0.419 | 2.60 | 1,334 |

A second pass returned the same counts. References, dependencies and callers took 8.990, 9.164 and 9.195 seconds wall time respectively. Their uncompressed JSON answers occupied 27,275, 37,660 and 26,723 bytes, including the trailing newline. Even the empty lookup carried coverage and gap samples.

Event dependencies found the configured listeners for the sampled event. References found the corresponding registration for the sampled listener. Callers returned an empty answer for the listener, consistent with framework-driven invocation through that registration. The fixture demonstrates the same distinction with a known answer. The observed container gaps and unresolved PHP sites limit conclusions about complete service wiring or exhaustive PHP uses.
