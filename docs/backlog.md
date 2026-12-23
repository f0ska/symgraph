# SymGraph backlog

Checks that find broken links between PHP and Symfony configuration are the current priority. The [component inventory](feasibility.md#component-inventory) describes the available evidence and its limits.

## Next in priority order

Add an `analyze` command that reports only findings supported by exact evidence. PHP type errors remain the responsibility of Mago.

1. [ ] **Routes** — Report literal route names in PHP and Twig that are missing from the loaded routes.
2. [ ] **Workflow subscriptions** — Report listeners for workflows, places or transitions that are not configured.
3. [ ] **Event classes** — Report listeners whose application event class is never constructed. A listener without a known dispatch is insufficient evidence because event names can be dynamic.

## Implemented

The [CLI specification](prototype.md) describes the supported queries and coverage limits.

- [x] **PHP analysis** — Build symbol, reference and call relationships using Mago.
- [x] **Composer application roots** — Discover PHP inputs from the root package’s autoload mappings, including bundles outside `src/` under arbitrary namespaces.
- [x] **PHP dispatch analysis organization** — Share PHP argument binding and keep EventDispatcher and Messenger analysis and tests in their own modules.
- [x] **Symfony DI** — Resolve service definitions, aliases and dependencies from container exports.
- [x] **Console callable evidence** — Preserve closure types, static and function factories, and configured method calls with their Console locators and usable names.
- [x] **EventDispatcher** — Link dispatches to listener registrations by event and dispatcher.
- [x] **Local event keys** — Resolve dispatches that read a fixed name from an event constructed in the same block.
- [x] **Event origins** — Trace possible dispatch origins through one PHP wrapper method.
- [x] **Messenger** — Connect message dispatches to bus-specific handler registrations and configured sender routes.
- [x] **Messenger wrappers** — Trace possible origins through one PHP method that constructs or forwards a message.
- [x] **Messenger envelopes** — Recover payloads from generic types and visible envelope operations.
- [x] **Messenger stamps** — Interpret visible sender overrides and received transports for possible senders and handler origins.
- [x] **Polymorphic Messenger routing** — Match parent classes, interfaces, namespace wildcards and the global wildcard.
- [x] **Graph query decomposition** — Separate subject resolution, matching, selection, pagination and completeness behind `Graph::answer`.
- [x] **Query subjects** — Accept doubled namespace separators on lookup misses while preserving exact Symfony keys.
- [x] **CLI and daemon** — Run graph queries and reuse cached graphs through the [daemon](daemon.md).
- [x] **PHP source coordinates** — Return one-based source lines alongside project-relative paths and byte ranges.
- [x] **Symfony query guidance** — Map PHP, service, event and Messenger questions to CLI commands and explain how to read their evidence.
- [x] **AI agents** — Expose the embedded [SymGraph skill](../skills/symgraph/SKILL.md) through `--skill`.

## Maintained without further development

Keep these features working and fix defects. Extend them only for a real application that needs it.

- **Messenger** — None of the 17 applications checked uses it. Middleware effects such as trusted redispatch and outbox forwarding stay untraced.
- **DI type refinement** — It marked a supported candidate at 38 of about 132,000 call sites across seven applications. Messenger and EventDispatcher rely on it to confirm buses and dispatchers.

## Deferred investigations

### Graph coverage

In trials on a representative application, agents without SymGraph answered 12 of 12 Workflow and 9 of 9 Twig navigation questions correctly. Reconsider these areas when a real task shows a gap.

- [ ] **Twig** — Connect PHP render calls to templates, follow template dependencies and resolve references back to routes and PHP callables.
- [ ] **Routing** — Link loaded route names and defaults to controller callables.
- [ ] **Workflow** — Connect workflows, places and transitions to enabled events.
- [ ] **Doctrine** — Link mapped entities to associations and repositories for each entity manager.
- [ ] **Console** — Resolve registered command names and lazy loader entries to handler methods.
- [ ] **Security** — Map firewalls, authenticators and access rules, and identify candidate voters.

### EventDispatcher

- [ ] Resolve keys of local events configured through chained setters and dispatched from arrow functions.

### Agent evaluation

- [ ] Extend the [fixture trials](experiment.md#agent-trials) to matched investigations with and without SymGraph on a representative application. Compare answer completeness, unsupported conclusions, tool calls, token use and elapsed time.

### Performance

- [ ] Measure how much memory the published graph retains separately from temporary PHP analysis allocations.
- [ ] Compare in-process indexing with a short-lived child process that builds and transfers the graph. Measure indexing time, transfer overhead, combined peak memory and idle daemon memory on the same inputs.
- [ ] Measure concurrent project usage before deciding whether a shared daemon or a memory limit is warranted.

### Correctness and deprecations

Prioritize upgrade risks. Combine PHP and Twig analysis with Symfony configuration and graph evidence. Exclude formatting, style checks and team conventions.

- [ ] Trace deprecated PHP symbols, Symfony services and aliases, configuration options and Twig functions, filters and tags to application code. Distinguish direct uses from potential exposure through wrappers.
- [ ] Report the affected package, deprecation version, removal version and replacement when supported by evidence. Keep unknown versions explicit. Evaluate filtering by package and target version.
- [ ] Distinguish static findings from deprecations observed at runtime. Preserve source locations and coverage limits when grouping duplicate reports.
- [ ] Detect broken service references, incompatible arguments, invalid listener or handler registrations, and missing templates or Twig callables. Require sufficient coverage before reporting a missing dependency as an error.
