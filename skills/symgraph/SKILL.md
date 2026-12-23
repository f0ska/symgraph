---
name: symgraph
description: Use the symgraph CLI to trace PHP callers, Symfony service wiring, event listeners and Messenger handlers when investigating a change in a Symfony application.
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

| Question | Query |
| --- | --- |
| Where is this PHP function or method invoked? | `callers` on the callable |
| Which sites use this symbol, including configured registrations? | `references` on the symbol |
| What does this callable invoke or dispatch? | `dependencies` on the callable |
| Which services inject, alias or use this service as a factory? | `references` on the service |
| Which class, alias target, injected services or factory does this service depend on? | `dependencies` on the service |
| Where are the events for this listener dispatched? | `origins` on the callable |
| Where is this event dispatched? | `references` on the event |
| Which listeners are registered for this event? | `dependencies` on the event |
| Where is this Messenger message dispatched? | `references` on the message |
| Which handlers and senders are configured for this Messenger message? | `dependencies` on the message |
| Where are messages for this handler dispatched on its registered buses? | `origins` on the callable |

### How do I trace an event from a listener?

1. Run `origins` on the listener's PHP callable.
2. Match each dispatch target to a `registrations` entry by the exact event identity in its source.
3. Read the outer call site's `locator` for each possible wrapper origin.
4. Read `details.dispatch_path` for the wrapper method and inner Symfony dispatch.

- SymGraph can recover a key formed with built-in `implode` from positional strings passed through one wrapper, a local event object's constructor assignments and its simple getters.
- Possible origins do not establish runtime delivery.

### How do I trace a Messenger handler?

1. Run `references` on the handler to find its `handled_by` registrations.
2. Run `origins` on the handler to find direct and one-wrapper `dispatches_message` sites with a message type that matches the registration key and confirmed `details.bus`.
3. Run `dependencies` on the message to find `routed_to` evidence for the sender service.

- Read `details.dispatch_path` for the wrapper method and inner dispatch locator.
- Read `details.handler_service`, `details.priority`, `details.position` and optional `details.from_transport` as registration evidence.
- Read `details.transport` as the configured sender name on `routed_to`.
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
- PHP locator → inspect the indicated source range.
- Console locator → use the command and JSON pointer as evidence of dev configuration.
- `created_by` → read the exact factory service ID and optional `details.factory_method` as evidence of configured service creation.
- Listener registration → verify dispatch and delivery separately before claiming the listener runs.
- Listener target with a declaration → navigate to that declaration even when the registered class inherits the method.
- `resolved` → treat the relationship as established within its source.
- `possible` → check the candidate against the call site before claiming runtime use.
- `di_supported: true` → visible dev constructor wiring supports this possible target.
- Keep other possible implementations in consideration even in the dev container.
- `unresolved` → inspect the site for a target the graph could not identify.
- `incomplete_sources` → check the affected sources before drawing a negative conclusion.
- `total: 0` → report no indexed matches within the query scope.
- Empty page with `total > 0` → the requested offset is at or beyond the end of the matches.
- Unknown subject error → check the namespace, subject prefix and spelling.
- Need coverage details → repeat the query with `--diagnostics` and inspect stderr.

### What limits DI evidence?

- Only private promoted readonly properties qualify for a DI marker.
- An effective `__clone` on the consumer or a configured descendant excludes the consumer class.
- A direct global `clone` call with overrides or unpacking in the declaring class or its composed traits excludes that class.
- Dynamic clone calls can replace the injected object without changing the marker.
- Console exports omit configured property values, method arguments and configurators.

### How do I read the next page?

- `total` counts matching occurrences across all pages.
- `--offset` defaults to 0.
- `--limit` defaults to 50 occurrences.
- Keep the graph stable across pages.
- `truncated: true` and more matches needed → repeat the query with `--offset` set to the current offset plus the length of `occurrences`.
- Graph changed → restart pagination at offset zero.
