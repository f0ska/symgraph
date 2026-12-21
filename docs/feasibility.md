# SymGraph feasibility study

**Decision — proceed with a CLI experiment.** PHP symbol analysis and Symfony's effective configuration can be joined deterministically for a fixed application snapshot. The open questions are coverage, cold build cost and whether agents make better decisions with the results. The [prototype specification](prototype.md) defines the narrower first experiment. The service design below remains a hypothesis.

SymGraph serves coding agents investigating large Symfony applications before changing code. It should answer questions such as “which configured listener could react to this dispatch, and where is the evidence?” A language model participates only as a consumer. Parsing, linking and queries use deterministic code.

**Evidence boundary.** Source observations below use Mago 1.68.0, Symfony 8.1 and 8.2, Twig 3.x and the linked analyzer versions. Branch links can move. Public APIs and source inspection establish candidate integration points. No integrated build, large-project benchmark, recall study or agent trial has run. The small token comparison is the only measurement here.

## PHP analysis

### Mago as an embedded library

The [Rust workspace](https://github.com/carthage-software/mago/blob/1.68.0/Cargo.toml#L185-L205) separates the file database, syntax tree, name resolution, spans, PHP version, PHPDoc syntax, codebase metadata and analyzer. The [analyzer test driver](https://github.com/carthage-software/mago/blob/1.68.0/crates/analyzer/src/lib.rs#L383-L404) shows parsing, name resolution, scanning, population and analysis on one file. For a project, collect declarations across files and relevant Composer dependencies, load matching built-in stubs and populate the shared codebase before analyzing application bodies. Test how much vendor analysis can be omitted.

| Question | Evidence and implication |
|---|---|
| What declares or overrides a method? | [ClassLikeMetadata](https://github.com/carthage-software/mago/blob/1.68.0/crates/codex/src/metadata/class_like.rs#L61-L136) carries spans, parents, interfaces, traits, method maps, properties, attributes and generic parameters including variance. Distinguish inherited declarations from receiver classes. |
| What about functions and PHPDoc? | [Function-like scanning](https://github.com/carthage-software/mago/blob/1.68.0/crates/codex/src/scanner/function_like.rs) covers functions, methods and closures. Template metadata establishes representation. Test inferred types on nested generics, unions and project annotations separately. |
| Which names were used? | [ResolvedNames](https://github.com/carthage-software/mago/blob/1.68.0/crates/names/src/lib.rs#L102-L124) supplies source ranges. [SymbolReferences](https://github.com/carthage-software/mago/blob/1.68.0/crates/codex/src/reference.rs#L661) aggregates references. Keep individual occurrences for repeated uses. |
| What is the type at an expression? | [AnalysisArtifacts](https://github.com/carthage-software/mago/blob/1.68.0/crates/analyzer/src/artifacts.rs#L66-L94) indexes union types by offsets. [Function body processing](https://github.com/carthage-software/mago/blob/1.68.0/crates/analyzer/src/statement/function_like/mod.rs#L461-L475) conditionally retains completed types. |
| Which method could execute? | [EditorFileData and MethodReference](https://github.com/carthage-software/mago/blob/1.68.0/crates/analyzer/src/artifacts/editor.rs#L32-L98) record candidate targets, origin, receiver, selector and expression spans, declaration if known, dynamic, magic and uncertainty flags. Member records distinguish writes. Preserve multiple targets per site. |
| Can every function call be exported? | [Function resolution](https://github.com/carthage-software/mago/blob/1.68.0/crates/analyzer/src/resolver/function.rs) lives in a [private module](https://github.com/carthage-software/mago/blob/1.68.0/crates/analyzer/src/lib.rs#L50-L58). Verify imported functions, namespace fallback and indirect calls. A name occurrence alone cannot establish invocation. |

Start with [with_editor_artifacts and analyze_with_artifacts](https://github.com/carthage-software/mago/blob/1.68.0/crates/analyzer/src/lib.rs#L134-L180), then [editor_data](https://github.com/carthage-software/mago/blob/1.68.0/crates/analyzer/src/artifacts/editor.rs#L359-L381). Copy the small set of required facts, translate interned names to stable keys and release temporary analysis data. The similarly named [resolved_method_calls path](https://github.com/carthage-software/mago/blob/1.68.0/crates/analyzer/src/expression/call/mod.rs#L78-L103) requires external method-call hooks. An empty vector there can be a configuration artifact.

[Mago's license](https://github.com/carthage-software/mago/blob/1.68.0/Cargo.toml#L1-L9) is MIT OR Apache-2.0. Review transitive licenses before distribution. Its [version model](https://github.com/carthage-software/mago/blob/1.68.0/crates/php-version/src/lib.rs#L84-L101) includes PHP 8.5 and 8.6. Test syntax and inference separately against the target PHP release. Pin all crates together and isolate Mago types. The [2.0 discussion](https://github.com/carthage-software/mago/issues/1931) signals potential API churn. A fork appears avoidable for the first experiment. Check hooks and a small upstream change before maintaining one.

### Can a native Mago extension build the graph?

**Yes for additional symbol references. A complete Symfony graph still needs an owner.** Mago's [analyzer extension API](https://mago.carthage.software/main/en/extensions/analyzer/overview/) supports PHP workers, providers and lifecycle hooks. A worker can consume pre-collected Console data once per analysis. Running Console in a project-level hook is another design to test. Keep worker stdout reserved for its protocol and capture child output separately.

The [SDK reference contract](https://mago.carthage.software/1.65.0/en/extensions/analyzer/analysis-results-and-references/) allows project-wide contributions before analysis and file-scoped contributions later. An after-analysis hook can query merged incoming and outgoing references by symbol, including batch queries. The [Rust implementation](https://github.com/carthage-software/mago/blob/1.68.0/crates/analyzer/src/external/mod.rs#L2273-L2305) serves final reference queries.

The documented reference kinds cover bodies, signatures, overrides, function-like returns and property reads and writes. A result describes source, target and kind. The contract inspected here provides no general export of service identities, injection slots, event names, dispatcher identity, priorities, occurrence spans and unresolved expressions as typed edges. A plugin can maintain a separate model and export it itself. That moves the SymGraph join into the worker and adds SDK packaging and output coordination.

| Existing extension | Reusable insight |
|---|---|
| [Byte-Kitsune Symfony Wiring](https://github.com/Byte-Kitsune/mago-symfony-wiring/blob/main/README.md#L29-L63) | Uses two dev Console views, ordinary services and types, to prepare sanitized wiring evidence. Contributes proven autowiring references. Relevant precedent for the plugin route. |
| [FriendsOfMago Symfony](https://github.com/FriendsOfMago/mago-symfony/blob/main/README.md#L12-L54) | Provides Symfony type inference and diagnostics with optional container XML. Check target Symfony compatibility before reuse. |

Use the Rust binary to join two independent inputs first. Revisit a plugin if Symfony evidence needs to change inferred PHP types during analysis, or if Mago's own unused-symbol checks should recognize framework entry points. Compare coverage on the same fixtures before adding either extension.

### Alternatives

| Candidate | Verified surface | Decision |
|---|---|---|
| [MIR](https://github.com/jorgsowa/mir) | Experimental Rust analyzer, MIT, claims PHP 7.4–8.6. [Call events](https://github.com/jorgsowa/mir/blob/main/crates/mir-plugin/src/lib.rs#L111-L132) carry function or method ID, span and return type. | First fallback if occurrence export blocks Mago. Check polymorphism and generics. |
| [NoVerify](https://github.com/VKCOM/noverify) | Go, MIT, PHP 7 and 8 support claimed. [Custom checkers](https://github.com/VKCOM/noverify/blob/master/src/linter/custom.go#L81-L100) and [internal call handling](https://github.com/VKCOM/noverify/blob/master/src/linter/block.go#L1809-L1875). | Additional integration cost. Recent minor-version coverage remains unverified. |
| [PHPStan](https://github.com/phpstan/phpstan) | PHP, MIT, [PHP 8.5 support](https://phpstan.org/blog/phpstan-fully-supports-php-8-5), [collectors](https://github.com/phpstan/phpstan-src/blob/2.1.x/src/Collectors/Collector.php#L38) and [Scope::getType](https://phpstan.org/developing-extensions/scope). | Independent comparison on difficult inference cases, especially where project extensions exist. |

Published performance figures do not establish equivalent analysis depth. Compare against manually checked facts and investigate disagreements.

## Symfony evidence

### What survives compilation?

[PassConfig](https://github.com/symfony/symfony/blob/8.2/src/Symfony/Component/DependencyInjection/Compiler/PassConfig.php#L41-L105) orders extension merging, autowiring, decorators, service locators, tagged iterators, alias resolution, removal and inlining. Early definitions retain more intent but lack final wiring. Before removal, many arguments have concrete targets and some original alias paths have already disappeared. [Unused removal](https://github.com/symfony/symfony/blob/8.1/src/Symfony/Component/DependencyInjection/Compiler/RemoveUnusedDefinitionsPass.php#L66) and [inlining](https://github.com/symfony/symfony/blob/8.1/src/Symfony/Component/DependencyInjection/Compiler/InlineServiceDefinitionsPass.php#L89-L105) can erase separate identities from the runtime container.

**First source — Console JSON.** The [Symfony 8.2 JSON descriptor](https://github.com/symfony/symfony/blob/8.2/src/Symfony/Bundle/FrameworkBundle/Console/Descriptor/JsonDescriptor.php#L251-L329) exposes definitions, arguments, factory information, tags, usages, optional decoration stacks and alias targets. [Reference serialization](https://github.com/symfony/symfony/blob/8.2/src/Symfony/Bundle/FrameworkBundle/Console/Descriptor/JsonDescriptor.php#L429-L449) preserves some service IDs but unwraps service closures. Method calls may contain only method names. Explicit IDs, class names and strings resembling IDs have different semantics. Inspect actual project output before assuming a schema.

**Fallback evidence for later experiments.** The [debug dump pass](https://github.com/symfony/symfony/blob/8.1/src/Symfony/Bundle/FrameworkBundle/DependencyInjection/Compiler/ContainerBuilderDebugDumpPass.php#L30-L76) runs [before removal at priority -255](https://github.com/symfony/symfony/blob/8.2/src/Symfony/Bundle/FrameworkBundle/FrameworkBundle.php#L258) when configured. Compare XML with Console only if specific gaps justify it. External PHP scripts can load an existing autoloader without installing a package. Capturing earlier definitions may require [compiler passes](https://symfony.com/doc/current/service_container/compiler_passes.html) registered through [Kernel or bundle build](https://github.com/symfony/symfony/blob/8.1/src/Symfony/Component/DependencyInjection/Kernel/KernelTrait.php#L292-L335). Arbitrary kernels offer no universal external registration point.

Every result describes one environment. Dev services, test substitutions, debug wrappers, conditional bundles and runtime configuration can change the graph. Booting the application executes project code. Use a trusted development environment with isolated cache, minimal privileges and no production credentials. Preserve coverage failures without exposing configuration values.

### Component inventory

| Component and source | Deterministic facts to collect | Boundary |
|---|---|---|
| [DI](https://github.com/symfony/symfony/blob/8.2/src/Symfony/Bundle/FrameworkBundle/Command/ContainerDebugCommand.php) | Service IDs, classes, references, aliases, factories, tags, decoration and locator evidence where exported | Inlining, generated services and dynamic factory results |
| [EventDispatcher registration](https://github.com/symfony/symfony/blob/8.2/src/Symfony/Component/EventDispatcher/DependencyInjection/RegisterListenersPass.php#L206-L230) and [listener JSON](https://github.com/symfony/symfony/blob/8.2/src/Symfony/Bundle/FrameworkBundle/Console/Descriptor/JsonDescriptor.php#L331-L426) | Dispatcher, event name, callable and priority including compiled subscriber registrations | Subscriber origin can disappear. Anonymous closures, later registrations and stopped propagation affect execution. |
| [MessengerPass](https://github.com/symfony/symfony/blob/8.1/src/Symfony/Component/Messenger/DependencyInjection/MessengerPass.php#L64-L100), [handlers](https://github.com/symfony/symfony/blob/8.1/src/Symfony/Component/Messenger/Handler/HandlersLocator.php#L33-L78) and [senders](https://github.com/symfony/symfony/blob/8.1/src/Symfony/Component/Messenger/Transport/Sender/SendersLocator.php#L38-L75) | Messages, buses, handler types, transports and routing | Parent types, transport constraints, stamps and middleware change selection. |
| [Router::getRouteCollection](https://github.com/symfony/symfony/blob/8.1/src/Symfony/Component/Routing/Router.php#L140) | Loaded route names, defaults and controller references | Custom loaders and runtime resolvers |
| [Workflow configuration](https://github.com/symfony/symfony/blob/8.1/src/Symfony/Bundle/FrameworkBundle/DependencyInjection/FrameworkExtension.php#L1033-L1163) | Workflows, places, transitions and enabled events | Guards and current marking |
| [Doctrine metadata drivers](https://www.doctrine-project.org/projects/doctrine-orm/en/current/reference/metadata-drivers.html) | Per-manager mapped entities, associations, repositories via metadata factory | Dynamic queries and live schema |
| [Console command pass](https://github.com/symfony/symfony/blob/8.1/src/Symfony/Component/Console/DependencyInjection/AddConsoleCommandPass.php#L41-L113) | Commands, lazy loader entries and handler methods | Runtime registration |
| [Security configuration](https://github.com/symfony/symfony/blob/8.1/src/Symfony/Bundle/SecurityBundle/DependencyInjection/SecurityExtension.php#L222-L381) and [voters](https://github.com/symfony/symfony/blob/8.2/src/Symfony/Component/Security/Core/Authorization/Voter/Voter.php) | Firewalls, authenticators, access rules and candidate voters | Authorization depends on request, token, subject and code. |

### Twig and cross-language links

Use the target [Twig Environment](https://github.com/twigphp/Twig/blob/3.x/src/Environment.php#L558-L590) to tokenize and parse templates with project extensions. Traverse the resulting module for literal inheritance, includes, embeds, imports and macros. Join PHP render calls to template names. Resolve literal [path and url](https://github.com/symfony/symfony/blob/8.1/src/Symfony/Bridge/Twig/Extension/RoutingExtension.php#L36-L37) and [trans and t](https://github.com/symfony/symfony/blob/8.1/src/Symfony/Bridge/Twig/Extension/TranslationExtension.php#L61-L68) arguments with their route or translation domain. Inspect registered [filters and functions](https://github.com/twigphp/Twig/blob/3.x/src/Environment.php#L811-L909) for PHP callables.

[TwigStan](https://github.com/twigstan/twigstan) collects render contexts, processes inheritance and analyzes generated PHP through PHPStan. This is a reference for a later phase. A template may receive different entity types at different render sites. Twig's [attribute algorithm](https://github.com/twigphp/Twig/blob/3.x/src/Extension/CoreExtension.php#L1818) can select array entries, properties, getters or magic access. Preserve the render context and candidate set. Leave unbounded computed template names, keys and members unresolved.

## Graph and query design

Use a directed typed property graph. Keep PHP declarations, service IDs, aliases and dispatcher-scoped event names distinct. Two services may instantiate the same class with different arguments. A configured gateway injection can narrow a candidate receiver, but manually constructed objects and overrides remain possible.

Each occurrence carries source, relation, optional target, evidence producer, locator and resolution. Use project-relative file spans for PHP and a command plus JSON record path for Console. Keep derived evidence traceable to its inputs. A declaration line cannot locate a separate registration.

| Resolution | Meaning |
|---|---|
| resolved | One target established within the stated evidence scope |
| possible | One or more candidates with remaining uncertainty |
| unresolved | Observed dependency with no justified target |

Report coverage by source and any truncation. An empty result cannot prove absence outside the covered inputs.

[petgraph Graph](https://docs.rs/petgraph/latest/petgraph/graph/struct.Graph.html) supports parallel edges and both traversal directions. Start with DiGraph and a symbol lookup if useful. StableGraph adds deletion stability mainly useful for mutation. [CSR](https://docs.rs/petgraph/latest/petgraph/csr/struct.Csr.html) disallows parallel edges. [rustworkx-core](https://docs.rs/crate/rustworkx-core/latest) adds algorithms. Consider custom arrays only after profiling. At hypothetical record sizes of 48 and 32 bytes, 500,000 nodes and five million edges consume 184 MB before strings, indexes, unused capacity or analysis memory.

[SCIP](https://github.com/scip-code/scip/blob/main/scip.proto), [scip-php](https://github.com/davidrjenni/scip-php) and [LSIF](https://github.com/Microsoft/lsif-node) are potential interchange sources for definitions, occurrences and implementations. Symfony injection, registration, routing and provenance require additional semantics. Direct analyzer access avoids an intermediate format.

### Agent interface and longer-term service

Return bounded results. References cover incoming uses, callers and callees restrict traversal to calls, dependencies show direct outgoing edges, listeners and handlers show registrations. Bound impact by depth and edge kinds to prevent shared utilities from dominating the result. Path queries should show each supporting edge.

A CLI fits an existing dev container. A future HTTP service could amortize builds across agents. Unix sockets need shared filesystem access. [MCP transports](https://modelcontextprotocol.io/specification/2025-11-25/basic/transports) can expose the same operations later. No service is required for the first experiment.

For a future service, build once on first demand, coalesce concurrent builds, publish immutable snapshots and include snapshot identity in every response. On a clean checkout, [Git tree identity](https://git-scm.com/docs/git-rev-parse) tracks committed content across equivalent commits. [Working tree status](https://git-scm.com/docs/git-status) and a second identity check reduce races. Strict reproducibility requires fixed inputs throughout analysis. Vendor, ignored files, runtime, environment and tool versions must also stay fixed or trigger invalidation. Measure status cost and peak memory during replacement before introducing a watcher, incremental index or persistent cache.

### Token experiment

The sample below has three facts. Counts use [o200k_base](https://github.com/openai/tiktoken/blob/main/tiktoken_ext/openai_public.py), LF separators and no final newline. JSON repeats the source on each row. Arrays use the field order from, kind, to, at. Objects use those same keys. JSON locations omit the leading at sign.

```text
OrderService::process
  dispatches OrderCreated
    @src/Service/OrderService.php:84
  calls OrderRepository::save
    @src/Service/OrderService.php:91

OrderCreated
  handled_by OrderListener::onOrderCreated
    @src/EventListener/OrderListener.php:32
```

| Representation | Characters | Tokens |
|---|---:|---:|
| Grouped text | 252 | 66 |
| Minified JSON arrays | 284 | 70 |
| Minified JSON objects | 356 | 93 |

Grouped text saved about 29% versus objects and 6% versus arrays. This sample omits coverage and uncertainty metadata. Test model comprehension, especially possible targets and truncated results, on larger responses before choosing a default agent format.

## Validation and decision points

1. Compare Mago occurrences against hand-checked direct, repeated, inherited, interface, union, generic, magic and dynamic cases. Check PHPStan discrepancies manually.
2. Compare Console evidence with known dev wiring, including aliases, decorated and private services, factories, tagged iterators and subscribers. Record what disappears before considering another collector.
3. On a representative large project, record file counts, LOC, dependencies, service counts, hardware, runtime versions, cold elapsed time by phase, peak RSS and graph memory after analysis. Compare canonical outputs over repeated runs and worker counts. For a later server also measure rebuild peak, p50/p95/p99 latency and throughput.
4. Score precision as correct returned facts divided by returned facts, recall as correct returned facts divided by known facts, and F1 as their harmonic mean. Separate edge families, candidate inclusion and candidate set size. Report unresolved counts.
5. Run matched investigation tasks with stronger and cheaper models, each with and without graph access. Use fresh contexts, repeated trials, identical ordinary tools and independent answer keys. Measure recall, unsupported conclusions, tokens, tool calls, wall time and cost including cold and amortized builds. Compare the cheaper assisted model with the stronger unassisted baseline.

The largest remaining risks are lost occurrence detail, API churn, incomplete dev metadata, application bootstrap dependencies, peak memory and false confidence in incomplete answers. The product case depends on measurable gains in investigation quality or cost.
