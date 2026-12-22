# SymGraph CLI prototype specification

**Goal.** Determine whether an agent can locate PHP uses, configured service dependencies, event listeners and Messenger relationships using one Rust executable inside an existing Symfony development container. Measure what survives the Console exports and what a cold query costs. See the [feasibility study](feasibility.md) for the evidence and deferred alternatives.

## Execution contract

Run from the application root with installed Composer dependencies, working PHP CLI, a bootable dev kernel and a writable Symfony cache. Use a trusted project with stable inputs for the duration of a run. Record the tested PHP, Symfony, Mago and binary versions. Start with Mago 1.68.0 and one real dev project. Symfony 8.2 is the reference JSON schema, subject to verification against the installed version.

The original cold experiment built an in-memory graph for each invocation and discarded it on exit. The [daemon and CLI specification](daemon.md) defines the default daemon execution and the standalone mode for reproducing the original behavior. Do not install packages into the application, change its configuration, read container dumps directly or require a bundle, custom PHP collector or Mago worker.

### Example invocations

```sh
symgraph origins 'App\EventListener\OrderListener::onOrderCreated'
symgraph references 'App\EventListener\OrderListener::onOrderCreated'
symgraph dependencies 'service:app.order_processor'
symgraph dependencies 'App\Service\OrderService::process'
symgraph dependencies 'event:App\Event\OrderCreated'
symgraph callers 'App\Repository\OrderRepository::save'
```

Use fully qualified PHP names, exact service IDs and exact event names on the default dispatcher. Preserve case-sensitive service and event IDs. Reject ambiguous lookups with candidate IDs. A known node with no matching edges returns a successful empty result. An unknown node returns a distinct lookup error.

| Query | Required semantics |
|---|---|
| references | Incoming uses of the target, including typed framework registrations and possible dispatch origins through one PHP wrapper for events and messages. Exclude the declaration itself. |
| dependencies | Direct outgoing facts for the selected node. Keep service, class and method identities distinct. |
| callers | Only PHP invocation sites targeting a method or function. Exclude injections, framework registrations, callable creation and ordinary type references. |
| origins | PHP dispatch sites linked by event and dispatcher or by message and confirmed bus. Accept a method or function, including the declaring method for an inherited registration. |

## Inputs and extraction

### PHP

1. Analyze application PHP under `src/` for the first fixture and record included roots for the real project. Resolve referenced dependencies using Composer metadata, vendor declarations and matching PHP stubs. Report missing roots or unavailable symbols.
2. Use [Mago's project metadata and editor artifacts](feasibility.md#mago-as-an-embedded-library). Index class, interface, method and function declarations, inheritance, implementations, named uses and call sites. Preserve project-relative source spans and enclosing symbols.
3. Exercise direct function calls, instance and static method calls, inherited methods, union receivers, PHPDoc generics and dynamic selectors. Record unsupported cases and their locators. Do not implement a second type engine.
4. Recognize dispatch calls only with evidence of the Symfony dispatcher contract. Honor explicit literal event names. For an omitted name, infer the event class only when justified by the event argument. Mark ambiguous receiver, dispatcher or event identity as possible or unresolved. A matching method name alone is insufficient.

5. Recognize direct ordinary and nullsafe Messenger calls with a declared `dispatch` method on a receiver satisfying `MessageBusInterface`. Use Mago type evidence for the argument bound to the declared first parameter. Resolve envelope payloads from Mago generic types or visible construction, wrapping and stamp modifier calls. An envelope with no payload evidence leaves its payload unresolved. Confirm the bus only when the visible constructor wiring and both method references support the same eligible stock bus.

### Symfony Console

Run these commands once each per successful build. Run one additional listener export per confirmed additional dispatcher, selected with the command locator key as `--dispatcher=<key>`. Capture stdout and stderr separately. Merge the ordinary and hidden views by service ID. In [Symfony's JSON descriptor](https://github.com/symfony/symfony/blob/8.2/src/Symfony/Bundle/FrameworkBundle/Console/Descriptor/JsonDescriptor.php#L92-L118), `--show-hidden` selects only dot-prefixed IDs.

```sh
php bin/console debug:container --env=dev --format=json --no-interaction --no-ansi
php bin/console debug:container --env=dev --format=json --show-hidden --no-interaction --no-ansi
php bin/console debug:event-dispatcher --env=dev --format=json --no-interaction --no-ansi
```

| Export | Required interpretation |
|---|---|
| [Container JSON](https://github.com/symfony/symfony/blob/8.2/src/Symfony/Bundle/FrameworkBundle/Console/Descriptor/JsonDescriptor.php#L92-L125) | Identify definitions and aliases. Preserve service ID, class binding and explicit alias target. Recursively read typed service references in arguments with their argument paths. Preserve referenced external IDs. |
| Factory data | A definition with `factory_service` and no competing factory form contributes a `created_by` occurrence at the `factory_service` field. Preserve the exact named service ID, including an alias or external ID. Inline factory descriptions and unusable IDs leave the occurrence unresolved. Retain a valid `factory_method` as method evidence. Record coverage gaps for missing service or method evidence and for opaque factory forms. |
| [Argument data](https://github.com/symfony/symfony/blob/8.2/src/Symfony/Bundle/FrameworkBundle/Console/Descriptor/JsonDescriptor.php#L429-L449) | A service-shaped reference supports a configuration edge. Arbitrary scalar strings do not. Record missing detail for opaque factories, closures, inlined definitions, locators and method calls. |
| [Listener JSON](https://github.com/symfony/symfony/blob/8.2/src/Symfony/Bundle/FrameworkBundle/Console/Descriptor/JsonDescriptor.php#L331-L426) | Keep dispatcher scope, event key, callable, priority and registration position. Link class methods, named functions and invokable objects when identifiable. Keep anonymous closures unresolved. Do not invent subscriber origin. |

Read stock Messenger handler registrations, sender maps, attribute fallback declarations and receiver locator keys from the merged container views. Bus eligibility comes from ordinary shared, undecorated stock `MessageBus` definitions tagged `messenger.bus`. Resolve sender names through the typed sender locator and retain typed receiver injections independently of sender routes. Messenger uses the existing container exports.

Validate the actual exported shape before interpreting fields. A failed command, invalid JSON or unsupported top-level schema fails the query with a nonzero status and a sanitized diagnostic identifying the source. A recognized record with missing target information contributes to partial coverage. Keep raw Console payloads, scalar argument values and environment values out of results, logs and saved fixtures.

## Joining facts

Use a directed graph with multiple occurrences between the same endpoints. Keep PHP symbols, service IDs and dispatcher-scoped event names in separate namespaces. Use stable keys independent of traversal order.

For dispatch calls through a private readonly property typed with a dispatcher interface, visible constructor bindings can identify a terminal service ID. The PHP adapter requires certain Mago method references before and after refining the receiver type at the same site. All contributing bindings must agree on the terminal ID and concrete class. The result records the supported ID in `details.dispatcher`, including when the event key is unresolved.

The default is established from the dev container exports. The stock Console command loader must map `debug:event-dispatcher` to the stock FrameworkBundle command. The command's service locator entry for `event_dispatcher` and the container service named `event_dispatcher` must resolve to the same eligible definition. With that evidence, the listener export passes `--dispatcher=event_dispatcher` explicitly, so changes to the option default in `console.command` listeners do not affect the selection. Otherwise the export uses the command’s existing arguments. This assumes standard Console command selection and lazy wrapper wiring on the observed dev container. Manual construction and runtime changes to delivery lie outside the observed wiring. Container aliases resolve by exact ID. The dispatcher definition can include the exported `addListener` calls.

When a different terminal definition and the default are both shared, undecorated stock `EventDispatcher` services, PHP dispatches to the different service use its exact terminal ID as `dispatcher` in the event identity. A typed service reference in the verified command locator makes that dispatcher eligible for a listener export. When multiple locator keys resolve to the same terminal, SymGraph selects the first key in lexical order. Callable dependencies include direct dispatch sites across dispatcher scopes. Event references via `event:<key>` select the default scope, including possible dispatches without confirmed dispatcher evidence. Origins join each registration to dispatches in the same scope. Both queries include eligible paths through one wrapper. Unresolved event-name gaps affect event references and origins in their own scope and remain available in diagnostics and callable dependency coverage.

| Source | Relation | Target |
|---|---|---|
| PHP declaration | extends, implements, references | PHP symbol |
| PHP callable | calls | PHP callable |
| Service | instance_of | PHP class |
| Service alias | aliases | Service ID |
| Service | injects | Service ID |
| Service | created_by | Factory service ID |
| PHP callable | dispatches | Event |
| Event | listened_by | PHP callable |
| PHP callable | dispatches_message | Messenger message |
| Messenger message | handled_by | PHP method |
| Messenger message | routed_to | Sender service |

Preserve each edge's producer, resolution and locator. Use file and source range for PHP, command and JSON record path for Console. A listener target keeps the registered receiver and method, with the declaring method's locator as an additional navigation location when available. References to either the registered method or its inherited declaration return the same registration. Keep multiple services of one class separate. Never promote an injection or a registration to a direct PHP call.

Use `resolved` for an unambiguous fact within its source, `possible` for justified candidates and `unresolved` for an observed dependency with no target. Retain unresolved observations on their source. Keep candidates grouped by occurrence. A configured listener can be resolved as a registration even when actual delivery is unknown.

A possible PHP call target can carry optional `di_supported: true` when visible dev container constructor wiring supports that candidate. Support applies to private readonly interface properties, including those in readonly classes. A promoted property uses its own parameter slot.

For an explicitly declared property, SymGraph follows a by-value constructor argument through direct assignments such as `$this->dispatcher = $bus;` and copies through locals or already bound plain properties. It scans the initial sequence of known copies and literal assignments to locals and locally declared plain instance properties. Each assignment replaces the previous source of a variable. Plain blocks preserve the sequence. For simple `if` and `else` branches with variable tests, strict comparisons or logical combinations, a source slot must agree across all branches that continue past the condition. Supported parameter defaults include type-compatible literals, magic constants, simple arrays and type-compatible literal constants declared on the same class via `self::`. For integer, string, their nullable forms and unions, each supplied argument across all visible bindings of the class and its configured descendants must have a compatible exported scalar type. This includes every supplied variadic argument. SymGraph accepts exact scalar types (including union arms), null when explicitly allowed, and integers for float. Boolean evidence does not establish a literal true or false type. Unknown positions, service references and conversions that depend on the value prevent explicit property inference for these parameters. Console wiring retains scalar kinds only. Symfony can export integral floats as JSON integers, and reduced PHP serialization precision can round fractional values to integer tokens. Strings shaped like exported enum cases or containing environment placeholders supply unknown evidence because their runtime types may differ from the export. Promoted setter hooks and overridable promoted properties on configured descendants also prevent explicit property inference. Writes with possible setter hooks or potentially effectful scalar conversions end the scan. A conditional throw can use a tracked variable or construct a recognized built-in exception with correctly typed literal positional arguments. Calls to rejection helpers and loose comparisons can run application code and end the scan. It stops at other control flow, calls, overwritten parameters, replacement of previously assigned property values, writes to PHP superglobals, and unsupported statements.

A direct global clone call with overrides or unpacking in the declaring scope (including composed traits), or an effective `__clone` on the class or a configured descendant, excludes that property’s class from support. The result retains the interface declaration and other possible implementations. Unmarked implementations can still be used within the dev container because Console omits configured property values, method arguments and configurators that can change the runtime object.

Messenger message identities use exact, case-sensitive keys across buses. Use `message:<key>` for lookups. A type lookup accepts a leading PHP namespace separator. An inferred type uses the Mago declaration spelling when available. Bus, sender and receiver identities use service IDs. Messenger analysis covers direct dispatches, possible origins through one wrapper, and configured registration and route keys matched by PHP type hierarchy and wildcards. Stamp interpretation and middleware simulation require separate evidence.

## Output

Write one JSON result to stdout with the query, canonical subject, matching occurrences, unresolved count, total and truncation. References and callers show matching targets and retain each site's uncertainty and the matching roles. Dependencies keep candidate groups and unresolved sites. Omit absent optional details.

Run `dependencies service:<product-id>` to find its configured factory service and `references service:<factory-id>` to find services configured to use that factory. A `created_by` occurrence includes `details.factory_method` when the export supplies a usable method name. This is configuration evidence. PHP method lookups use PHP symbol identities and their own evidence.

Run `references` on a listener to see registrations across indexed dispatchers. Run `references event:<key>` to see direct dispatches and possible origins through one wrapper for the default dispatcher. Each indirect origin is a `dispatches` occurrence at the calling PHP site. Its `details.dispatch_path` lists the wrapper method and Symfony dispatch locator for each matching path. Equivalent paths at the same site for the same scoped event count once before pagination.

Run `references message:<key>` for direct dispatches and possible origins through one PHP method wrapper across buses, including sites with unconfirmed buses. A derived occurrence lists the supporting wrapper methods and inner dispatch locators in `details.dispatch_path`. Equivalent paths for the same message and bus at the same outer site count once before pagination. Callable dependencies retain only direct evidence. Run `dependencies message:<key>` for configured `handled_by` and `routed_to` occurrences. A named message matches its exact key, Mago-evidenced parent classes and interfaces, and the global `*` key. A concrete type also matches its own namespace wildcards at whole namespace boundaries. Dependencies on a wildcard key show its own configured occurrences. References on a parent, interface or wildcard key include dispatches whose named types match that key. The same registrations appear in references on the registered or declaring method. Routes appear in references on the sender service.

For Messenger, the wrapper can construct the message inline or in a fresh local, or forward a by-value nonvariadic parameter or its fresh local copy. The adapter resolves the message at the dispatch or the corresponding outer argument. It preserves payloads through `Envelope::wrap`, `with`, `withoutAll` and `withoutStampsOfType`, including in fresh locals. An envelope constructed with `new Envelope` takes the bound object itself as its payload. The straight-line prefix accepts dispatches as statements, fresh local assignments or returns, and stops at control flow or an operation that could invalidate the bindings. A generator method supplies no wrapper paths.

A dispatch carries optional `details.bus` for the confirmed terminal bus. A handler registration includes `details.bus`, `details.handler_service`, `details.priority`, `details.position` and optional `details.from_transport`. A sender route includes `details.transport` and marks a compiled fallback declaration with `details.attribute_fallback: true` even when the sender map overrides it. Dependencies include sender-map rows for all matching typed keys. If those keys supply no sender alias, the first matching wildcard with an alias supplies the wildcard routes, searching from the deepest matching namespace through the global wildcard. A receiver locator injection uses `details.transport` for its exact lookup key. These facts describe configured relationships and possible message types. Runtime delivery requires separate evidence.

Run `origins` on a Messenger handler to join direct dispatches and possible wrapper paths with its registrations by matching the dispatched message type against the registration key on the confirmed bus. An unconfirmed bus can affect coverage without yielding an origin. A callable registered for events and messages uses both joins and one page. Each matching registration on that page appears once in `registrations`.

Run `origins` on a listener to join dispatches and registrations on one graph snapshot by exact, case-sensitive event identity. Separate event identities include the terminal dispatcher service ID in `dispatcher`. The result keeps matching event targets together at each indexed dispatch occurrence and counts and paginates the combined selection once. The unresolved count is zero. When the page contains events, `registrations` includes each matching `listened_by` reference for those events once in listener-reference order, with the registered callable, declaration when available and Console locator. The event target's identity matches the registration's source identity. Empty pages omit `registrations`. Coverage considers all matching registrations and their events before pagination, including PHP input gaps that could hide inherited listener declarations.

The PHP adapter can trace an unresolved explicit dispatch name when the wrapper constructs an event locally and uses the same object as the name receiver. The adapter matches positional and named arguments to each candidate wrapper and event constructor by their declared parameter order and exact parameter names. It follows known strings through constructor assignments to a returned property such as `$this->name` or a simple getter such as `$this->name()`. A key can combine these with string literals using concatenation, double-quoted interpolation or the built-in `implode` and `join` functions. Both functions use pieces in PHP array insertion order with an optional exact string separator. For built-in `sprintf`, the adapter follows an exact string format with `%s`, numbered string placeholders such as `%2$s`, and `%%` for a literal percent sign. Numbered placeholders can repeat and do not advance the next sequential argument. Unsupported formatting, a missing argument or an unused argument without a safely evaluated exact string prevents inference from the format. The key method must be accessible from the wrapper. A wrapper or constructor parameter that converts a string to another type can prevent inference. Direct reads require a declared property that accepts strings without conversion and a class without known property hooks, `__get` or `__set`. Promoted properties of any visibility, including `readonly` properties, receive their parameter values before the constructor body. The adapter follows promoted parameters passed by value that accept strings without conversion. When a constructor promotes properties and Mago reports property hooks on the class, the adapter skips inference through constructor properties because a hook can change other values. Later writes are checked as for explicit assignments. Explicit duplicate bindings and unknown names without a variadic parameter prevent inference. The adapter uses the configured PHP version for named arguments after unpacking and defaults before required parameters. Direct dispatches, wrapper calls, constructors and key expressions share the PHP unpacking rules. Literal arrays establish insertion order and expression identity, including nested spreads and overwrites. For other operands, the adapter uses Mago's complete shapes: lists with known required elements, bounded exact-count lists, closed sets of named arguments and shapes with one integer-keyed entry. The common element type of a count-only list supplies its value evidence. An empty array supplies no arguments, including in unpacked key and getter calls. An open array, an optional entry, mixed key kinds in an inferred shape or multiple unordered numeric keys leave the unpacking indeterminate. An unresolved spread can also make later positional bindings uncertain. A known slot can still have an unknown value. A directly dispatched event uses the event class when the name is definitely null or validly omitted. An exact explicit name can identify an event independently of the supplied object's class. Wrapper dispatches require literal syntax identifying the constructed object and the receiver of its key call. Constructors can use exact strings from ordinary or unpacked arguments, including resolved constants. The adapter uses exact string defaults from the declaring constructor or wrapper only for parameters that the call definitely omits. Named arguments can leave such gaps, and a constructor call without parentheses supplies no arguments. An explicit null, an argument of unknown value or an indeterminate spread cannot select a default. Inference through these values requires each traversed parameter, property and getter to preserve the string. For `implode` and `join`, the final sequence must have proven PHP iteration order. For call unpacking, positional values must precede named values within each operand after merging. Repeated keys retain their original position and take the final value. Nested spreads append integer-keyed values and overwrite matching string keys on PHP 8.1 and later. For computed literal-array keys, the adapter uses a single known scalar or null and PHP array key conversions. Inference checks evaluated keys and discarded expressions, including overwritten values, and can use fixed resolved constant-array reads with safe static selectors. The PHP version check applies at the unpacking site. Mago's inferred shape alone cannot establish whether earlier array construction can run on that version. A potentially mutating constructor argument can prevent forwarding of affected wrapper parameters. The inference requires known values for the positions used in the key. Conflicting property writes and unsupported name expressions can prevent inference. The original unresolved dispatch and its coverage gap remain visible. The adapter does not model changes to an event made by a previous dispatcher call or its listeners. A possible origin is static evidence of a call path and does not establish runtime delivery.

A wrapper may copy by-value parameters or assign safe literal or resolved constant values to fresh locals before constructing the event. After construction, it may call the key method inline or save its value in a separate local. The dispatcher call may be a statement, the right-hand side of a local assignment, or a return value. Ordinary and nullsafe dispatch calls use the same Symfony evidence. Consecutive dispatches can reuse a saved key while its binding is preserved. The recognized prefix ends at a return, replacement of the event or saved key, or an operation that could invalidate the tracked values. Earlier verified calls still contribute possible paths.

Use `symgraph callers 'Fixture\Store::save' --arg 0=record --arg=1=flag=ready` to require exact, case-sensitive strings at zero-based positions. All equalities must hold on the same site before counting and pagination. The value may be empty or contain additional equals signs. The filter uses explicit positional arguments up to the first named argument or unpack. A negative result means no indexed site had all the required known values. A site with missing or unknown evidence cannot match. Query output and diagnostics omit the argument evidence and filter values.

When source limits affect a query, include the relevant producers in `incomplete_sources`, even when the result is empty. An incoming match requires a known target. Source limits do not add to the incoming match or unresolved counts. A gap with a known owner contributes to that owner's outgoing dependencies. Messenger message dependencies also include gaps from matching registration keys and the sender keys considered by the lookup. Missing PHP hierarchy evidence contributes to incomplete coverage where it can hide a match.

Successful default invocations leave stderr empty. The standalone `--diagnostics` flag keeps stdout identical and adds one `diagnostics ` line with JSON on stderr. The JSON contains the environment label, covered roots, source counts and gap totals with at most 50 samples per source export. Separate `timing PHASE SECONDSs` lines report phase timings. Errors in either mode use sanitized messages on stderr and a nonzero status.

Order results by relation, target, source and locator, with deterministic tie breaking for distinct records. After sorting, skip `--offset` occurrences (default 0) and return up to the positive `--limit` (default 50). Report `total` and `unresolved_count` for the full selection. Set `truncated` when occurrences remain after the page. An offset at or beyond `total` yields an empty page with `truncated: false`. Never return the whole graph to answer one query.

For a fixture where a method dispatches an event and Console registers a handler, these independent lookups should agree.

| Lookup | Expected evidence |
|---|---|
| dependencies on the dispatching method | dispatches with the PHP call site and the event key |
| dependencies on the event | listened_by with the Console registration and priority |
| references on the listener method | The incoming registration with the same event key |
| callers on the listener method | Only explicit PHP calls, possibly none |

## Acceptance and experiment record

Use a small controlled Symfony fixture with a manually verified answer key, then run against a representative dev project. Keep fixture changes outside the target application.

| Check | Passing evidence |
|---|---|
| Architectural dependency directions | Automated checks enforce an independent graph core, isolated adapters depending inward on graph contracts, and Mago confined to the PHP adapter. |
| Service visibility | The same build includes ordinary and hidden service definitions without duplicate occurrences from overlapping exports. |
| Two calls to the same method | Both locations appear in callers. A first-class callable expression adds no invocation. |
| Interface, inherited and union calls | The declared target and possible implementations remain distinguishable. A dynamic selector with insufficient evidence stays unresolved. |
| Two services for one class, alias, nested reference and scalar matching an ID | Distinct service nodes, correct alias direction, exact injection path and no edge from the scalar |
| Subscriber, named event, anonymous closure and unrelated method named dispatch | Registration and priority match Console, unknown closure remains visible, unrelated method creates no event edge |
| Missing or malformed Console output | Nonzero status, source identified, no fabricated empty success or leaked values |
| Empty, unknown and truncated lookups | Distinct outcomes and correct totals |
| Repeated runs with fixed inputs | Three cold invocations produce identical canonical results for each checked query. |
| Development container | All three operations work from the application root without installing project extensions or starting another service. |

Record application size, vendor scope, service and listener counts, tool versions, CPU and memory limits, Symfony cache state, elapsed time by phase, total cold query time and peak RSS including child processes. Separate analysis and Console costs from graph traversal. Report precision, recall, candidate coverage, unresolved counts and missed fixtures by edge family. Document the first reproducible blocker if an acceptance check fails.

The outcome should identify which queries are useful, which evidence is missing and whether cold builds justify a long-lived process. Defer additional sources and agent comparisons until these observations are available.
