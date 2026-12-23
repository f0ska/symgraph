---
name: symgraph
description: >-
  Trace Symfony events, listeners, Messenger handlers, service wiring and PHP callers.
  Find listeners with symgraph dependencies event:KEY.
  Find event dispatch sites with symgraph references event:KEY.
  Find possible dispatch sites for a listener or handler with symgraph origins CALLABLE.
---

# SymGraph

### Which query answers the question?

- Run `symgraph <query> '<subject>'` from the trusted local Symfony application directory by default.
- Pass `--project DIR` to select the local Symfony application directory from elsewhere.
- Select the Symfony directory whether it is the Git repository root or a subdirectory.
- Use the default `php bin/console` when it can supply dev exports.
- Pass a quoted PHP script path to `--console` as one argument, for example `--console "'bin/custom console'"`.
- Pass a trusted local or remote Console command prefix to `--console` as one argument, for example `--console 'docker exec container php /app/bin/console'`.
- Keep the PHP and Composer inputs available locally in the selected Symfony directory.
- Use matching project and Console options for queries, rebuild and daemon stop.
- PHP symbol → use its fully qualified name, including `::method` for a method.
- Service → use `service:<exact ID>`.
- Event → use `event:<exact default-dispatcher key>`.
- Messenger message → use `message:<exact case-sensitive key>`.

| Question | Command | Evidence |
| --- | --- | --- |
| Where is this PHP function or method invoked? | `symgraph callers '<callable>'` | Direct PHP `calls` occurrences |
| Which sites use this PHP symbol? | `symgraph references '<fully-qualified-symbol>'` | Incoming PHP references, framework registrations and configured callable uses |
| What does this callable invoke or dispatch? | `symgraph dependencies '<callable>'` | Direct outgoing calls, dispatches and other dependencies |
| Which services inject, alias or use this service as a factory? | `symgraph references 'service:<id>'` | Incoming configured uses |
| Which class, alias target, injected services, factory or configured method does this service use? | `symgraph dependencies 'service:<id>'` | Outgoing configured relationships |
| Which listeners are registered for this event? | `symgraph dependencies 'event:<key>'` | `listened_by` registrations for the default dispatcher |
| Where is this event dispatched? | `symgraph references 'event:<key>'` | Direct and possible one-wrapper `dispatches` sites for the default dispatcher |
| Which events is this listener registered for? | `symgraph references '<listener-callable>'` | Event identities in the sources of `listened_by` registrations |
| Where are the events for this listener dispatched? | `symgraph origins '<listener-callable>'` | Indexed dispatch sites joined to matching registrations |
| Where is this Messenger message dispatched? | `symgraph references 'message:<key>'` | Direct and possible one-wrapper `dispatches_message` sites across buses |
| Which handlers and senders are configured for this Messenger message? | `symgraph dependencies 'message:<key>'` | `handled_by` registrations and `routed_to` sender routes |
| Which messages is this Messenger handler registered for? | `symgraph references '<handler-callable>'` | Message identities in the sources of `handled_by` registrations |
| Where are messages for this handler dispatched on its registered buses? | `symgraph origins '<handler-callable>'` | Indexed dispatch sites joined to matching registrations |

### How do I trace an event from a listener?

1. Run `symgraph origins '<listener-callable>'`.
2. Match each dispatch target to a `registrations` entry by the exact event identity in its source.
3. Read the outer call site's `locator` for each possible wrapper origin.
4. Read `details.dispatch_path` for the wrapper method and inner Symfony dispatch.

- SymGraph can recover a key formed with built-in `implode` from positional strings passed through one wrapper, a local event object's constructor assignments and its simple getters.
- Possible origins do not establish runtime delivery.

### How do I trace a Messenger handler?

1. Run `symgraph references '<handler-callable>'` to find its `handled_by` registrations.
2. Run `symgraph origins '<handler-callable>'` to find direct and one-wrapper `dispatches_message` sites with a message type that matches the registration key and confirmed `details.bus`.
3. Run `symgraph dependencies 'message:<key>'` to find `routed_to` evidence for the sender service.

- Read `details.dispatch_path` for the wrapper method and inner dispatch locator.
- Read `details.handler_service`, `details.priority`, `details.position` and optional `details.from_transport` as registration evidence.
- Read `details.transport` as the configured sender name on `routed_to`.
- A `routed_to` row sourced from a matching interface key supplies configured routing evidence for the queried message.
- Read `details.attribute_fallback` as a declaration subject to override by an explicit sender map.
- Read `stamps` and `sending` on the dispatch details or the individual wrapper path for visible stock stamp evidence.
- Treat a sender candidate's `configured_service` as conditional on the use of `messenger.senders_locator`.
- Match a known received transport to a registration's `from_transport` when that option is present.
- Verify runtime delivery separately.
- Inspect code and configuration separately for deeper wrapper paths, unresolved envelopes or stamps, and middleware.

### How do I narrow callers by argument?

- Add `--arg INDEX=VALUE` to `callers` for each required positional string, counting from zero.
- Every filter must match the same call site exactly, including case.
- Only explicit positional arguments before the first named argument or unpack are indexed.
- Filtered `total: 0` → no indexed site has all the required known strings.
- Dynamic values could affect the conclusion → inspect the relevant unfiltered callers.

### Which snapshot should I query?

- Last indexed files suffice → use the default query mode.
- Readable Git tree and one query needs local edits since indexing → add `--standalone`.
- Readable Git tree and multiple queries need local edits since indexing → run `symgraph rebuild` to refresh the shared graph.
- Git tree unavailable → use ordinary queries for automatic standalone execution.

### What does the result establish?

- Follow relevant direct edges by querying the next subject.
- Occurrence with a PHP `locator` → report its `path:line` for the indexed call, reference or dispatch site.
- Target with a PHP `declaration` → report its `path:line` for the symbol declaration.
- Wrapper path in `details.dispatch_path` → report the PHP `dispatch.path:dispatch.line` for the inner Symfony dispatch.
- PHP locator `start` and `end` → use as zero-based byte offsets for the half-open source range.
- Console locator → use the command and JSON pointer as evidence of dev configuration.
- `created_by` → read the factory service or PHP callable target and the exported names in `details.factory_class`, `details.factory_method` and `details.factory_function`.
- `configured_call` → read `details.position` and any `details.method` as evidence of a configured method call.
- `listened_by` with `details.callable_type: closure` → report a closure registration even when its callable identity is unavailable.
- Listener registration → verify dispatch and delivery separately before claiming the listener runs.
- Listener registration for an inherited method → use the registered callable identity and its declaration location when available.
- `resolved` → treat the relationship as established within its source.
- `possible` → check the candidate against the call site before claiming runtime use.
- `di_supported: true` → prioritize this candidate when tracing the implementation supported by dev constructor wiring.
- Keep other possible implementations in consideration even in the dev container.
- `unresolved` → inspect the site for a target the graph could not identify.
- Matches with `incomplete_sources` → report the indexed matches with their resolution and scope.
- A claim of absence or exhaustive coverage depends on a source in `incomplete_sources` → verify that source before making the claim.
- `total: 0` → report no indexed matches within the query scope.
- Empty page with `total > 0` → the requested offset is at or beyond the end of the matches.
- Unknown subject error → check the namespace, subject prefix and spelling.
- Need coverage details → repeat the query with `--diagnostics` and inspect stderr.

### What limits DI evidence?

- For service wiring, follow `symgraph dependencies 'service:<id>'` through aliases to the configured class.
- `di_supported` applies to possible PHP call targets reached through private readonly interface properties, including properties in readonly classes.
- Promoted property → SymGraph uses the corresponding constructor parameter.
- Explicitly declared property → SymGraph can trace assignments and copies back to a constructor parameter.
- An effective `__clone` on the consumer or a configured descendant excludes the consumer class.
- A direct global `clone` call with overrides or unpacking in the declaring class or its composed traits excludes that class.
- Dynamic clone calls can replace the injected object without changing the marker.
- The container JSON exposes constructor arguments and the names of configured method calls.
- If runtime selection depends on property values, configured method call arguments or configurators, inspect that configuration separately.

### How do I read the next page?

- `total` counts matching occurrences across all pages.
- `--offset` defaults to 0.
- `--limit` defaults to 50 occurrences.
- Keep the graph stable across pages.
- `truncated: true` and more matches needed → repeat the query with `--offset` set to the current offset plus the length of `occurrences`.
- Graph changed → restart pagination at offset zero.
