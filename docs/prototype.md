# SymGraph CLI specification

The CLI links PHP uses, configured service dependencies, event listeners and Messenger relationships in a Symfony application. See the [fixture answer key](../tests/fixtures/symfony/README.md) for expected results and the [experiment record](experiment.md) for measured coverage and cost.

## Execution contract

Run from the application root with installed Composer dependencies, working PHP CLI, a bootable dev kernel and a writable Symfony cache. Use a trusted project with stable inputs for the duration of a run. Record the tested PHP, Symfony, Mago and binary versions. The [PHP adapter](../crates/php/Cargo.toml) pins Mago 1.74.1. The acceptance fixture uses Symfony 8.2.2. Verify the Console JSON schema against the installed version.

The original cold experiment built an in-memory graph for each invocation and discarded it on exit. The [daemon and CLI specification](daemon.md) defines the default daemon execution and the standalone mode for reproducing the original behavior. Do not install packages into the application, change its configuration, read container dumps directly or require a bundle, custom PHP collector or Mago worker.

Both queries accept the [application selection options](daemon.md#application-selection), including `--console`, `--no-config` and `--save-config`. Saving requires an explicit `--console`.

### Example invocations

```sh
symgraph usages 'App\EventListener\OrderListener::onOrderCreated'
symgraph usages 'App\Repository\OrderRepository::save'
symgraph usages 'event:App\Event\OrderCreated'
symgraph usages 'template:emails/order.html.twig'
symgraph dependencies 'service:app.order_processor'
symgraph dependencies 'App\Service\OrderService::process'
symgraph analyze
```

Use fully qualified PHP names, exact service IDs and exact event names on the default dispatcher. Preserve case-sensitive service and event IDs. Reject ambiguous lookups with candidate IDs. A known node with no matching edges returns a successful empty result. A method name that is not in the graph also resolves when a class or enum inherits a non-private method that project or vendor PHP declares in a parent class or a trait. The answer’s `subject` is then the declaration, and the answer covers calls through every class that shares it. When a registration, a configured call or a factory uses the inheriting name, `usages` keeps this name as its `subject`. The answer then has the registrations of the inheriting name with their dispatches, and the PHP occurrences and PHP gaps of the declaration. With `--arg`, the `subject` is always the declaration. If normal lookup finds no subject, retry once with each pair of backslashes (`\\`) replaced by one (`\`). Exact Symfony keys take priority. An unknown node returns a distinct lookup error.

| Query | Required semantics |
|---|---|
| usages | Everything that uses the subject, as the table below lists it. Exclude the declaration itself. |
| dependencies | Direct outgoing facts of a class, a method, a function or a service. Keep these identities distinct. Reject an event, a message and a template, because they use nothing that the query could show. |

| Subject | `usages` |
|---|---|
| Method or function | PHP calls and references, the configuration that names it, and the PHP dispatches that can reach it as a registered listener or handler |
| Class | PHP references, inheritance and the services of the class |
| `service:<id>` | Injections, aliases, factory uses and sender routes |
| `event:<key>` | Its listeners and its dispatches, also through one PHP wrapper |
| `message:<key>` | Its handlers and sender routes, and its dispatches, also through one PHP wrapper |
| `template:<name>` | See [uses of a template](#uses-of-a-template) |

A registration or a route is an entry of the configuration that names both ends, so it is a usage of both.

The commands `references`, `callers` and `origins` of earlier versions fail before any project work, also with `--help`. Their error names `symgraph usages` as the replacement, and so does the error of `dependencies` for an event, a message or a template. No such error repeats an argument.

## Inputs and extraction

### PHP

1. Discover application PHP from the root Composer package’s `autoload` paths. Scan `psr-4` and `psr-0` directories for `.php` files regardless of namespace, include individual `files` entries, and scan `classmap` files and directories for `.php` and `.inc`. Each classmap `*` matches within one directory name. Fall back to `src/` when the manifest is unavailable or declares no application paths. Application roots and descendant links resolve within the selected project and outside the configured vendor tree. Discovery skips dangling links and cycles, and reports distinct canonical roots and files relative to the project. A project-wide root excludes files under installed package roots, including files reached through aliases. Other application roots, including fallback `src/`, include matching files from installed packages outside the vendor tree. Selected application files are removed from vendor inputs. Discovery ignores classmap generation filters. It reads `autoload-dev` only for `analyze` and the [uses of a template](#uses-of-a-template). Report unavailable mapped targets without exposing their raw paths. Resolve referenced dependencies using Composer metadata, vendor declarations and matching PHP stubs.
2. Use [Mago's project metadata and editor artifacts](feasibility.md#mago-as-an-embedded-library). Index class, interface, method and function declarations, inheritance, implementations, named uses and call sites. Preserve project-relative source spans and enclosing symbols.
3. Exercise direct function calls, instance and static method calls, inherited methods, union receivers, PHPDoc generics and dynamic selectors. Record unsupported cases and their locators. Do not implement a second type engine.
4. Recognize dispatch calls only with evidence of the Symfony dispatcher contract. Honor explicit literal event names. For an omitted name, infer the event class only when justified by the event argument. Mark ambiguous receiver, dispatcher or event identity as possible or unresolved. A matching method name alone is insufficient.

5. Recognize direct ordinary and nullsafe Messenger calls with a declared `dispatch` method on a receiver satisfying `MessageBusInterface`. Use Mago type evidence for the argument bound to the declared first parameter. Resolve envelope payloads from Mago generic types or visible construction, wrapping and stamp modifier calls. An envelope with no payload evidence leaves its payload unresolved. Confirm the bus only when the visible constructor wiring and both method references support the same eligible stock bus.

### Symfony Console

Run these commands once each per successful build. Run one additional listener export per confirmed additional dispatcher, selected with the command locator key as `--dispatcher=<key>`. Capture stdout and stderr separately. Each build also runs one [route export](#routes) and, with TwigBundle, one [Twig export](#twig-templates). A failure of these two does not fail the build. Merge the ordinary and hidden views by service ID. In [Symfony's JSON descriptor](https://github.com/symfony/symfony/blob/8.2/src/Symfony/Bundle/FrameworkBundle/Console/Descriptor/JsonDescriptor.php#L92-L118), `--show-hidden` selects only dot-prefixed IDs.

```sh
php bin/console debug:container --env=dev --format=json --no-interaction --no-ansi
php bin/console debug:container --env=dev --format=json --show-hidden --no-interaction --no-ansi
php bin/console debug:event-dispatcher --env=dev --format=json --no-interaction --no-ansi
```

| Export | Required interpretation |
|---|---|
| [Container JSON](https://github.com/symfony/symfony/blob/8.2/src/Symfony/Bundle/FrameworkBundle/Console/Descriptor/JsonDescriptor.php#L92-L125) | Identify definitions and aliases. Preserve service ID, class binding and explicit alias target. Recursively read typed service references in arguments with their argument paths. Preserve referenced external IDs. |
| Factory data | A definition with `factory_service` and no competing factory form contributes a `created_by` occurrence at the `factory_service` field. Preserve the exact named service ID, including an alias or external ID. Inline factory descriptions and unusable IDs leave the occurrence unresolved. Retain a valid `factory_method` as method evidence. Record coverage gaps for missing service or method evidence and for opaque factory forms. |
| Callable factory data | A sole `factory_class` form contributes a `created_by` occurrence at that field. Preserve usable class and method names independently. A `factory_function` without competing fields contributes a `created_by` occurrence at that field. Preserve a valid PHP function name. Symfony expressions beginning with `@=` remain opaque. |
| Configured method calls | For each array element in `calls`, record `configured_call` at its indexed path. Preserve the zero-based position and any usable method name. Resolve the target with the service definition’s class when both names are usable. Record an argument coverage gap independently of the callable evidence. |
| [Argument data](https://github.com/symfony/symfony/blob/8.2/src/Symfony/Bundle/FrameworkBundle/Console/Descriptor/JsonDescriptor.php#L429-L449) | A service-shaped reference supports a configuration edge. Arbitrary scalar strings do not. Record missing detail for opaque factories, closures, inlined definitions, locators and method calls. |
| [Listener JSON](https://github.com/symfony/symfony/blob/8.2/src/Symfony/Bundle/FrameworkBundle/Console/Descriptor/JsonDescriptor.php#L331-L426) | Keep dispatcher scope, event key, callable, priority and registration position. Link class methods, named functions and invokable objects when identifiable. Set `details.callable_type` to `closure` for named and anonymous closures. Keep anonymous closures unresolved. Do not invent subscriber origin. |

Read stock Messenger handler registrations, sender maps, attribute fallback declarations and receiver locator keys from the merged container views. Bus eligibility comes from ordinary shared, undecorated stock `MessageBus` definitions tagged `messenger.bus`. Resolve sender names through the typed sender locator and retain typed receiver injections independently of sender routes. Messenger uses the existing container exports.

Validate the actual exported shape before interpreting fields. A failed command, invalid JSON or unsupported top-level schema fails the query with a nonzero status and a sanitized diagnostic identifying the source. For a Console command that fails or writes no valid JSON to stdout, the diagnostic names the exit status or signal and the arguments of the export, so that the user can run it and see its output. The diagnostic never contains that output or the `--console` command, because both can hold secrets. A [suggested command](#suggested-commands) on stdout does repeat the given `--console` value. A recognized record with missing target information contributes to partial coverage. Keep raw Console payloads, scalar argument values and environment values out of results, logs and saved fixtures.

## Joining facts

Use a directed graph with multiple occurrences between the same endpoints. Keep PHP symbols, service IDs and dispatcher-scoped event names in separate namespaces. Use stable keys independent of traversal order.

For dispatch calls through a private readonly property typed with a dispatcher interface, visible constructor bindings can identify a terminal service ID. The PHP adapter requires certain Mago method references before and after refining the receiver type at the same site. All contributing bindings must agree on the terminal ID and concrete class. The result records the supported ID in `details.dispatcher`, including when the event key is unresolved.

The default is established from the dev container exports. The stock Console command loader must map `debug:event-dispatcher` to the stock FrameworkBundle command. The command's service locator entry for `event_dispatcher` and the container service named `event_dispatcher` must resolve to the same eligible definition. With that evidence, the listener export passes `--dispatcher=event_dispatcher` explicitly, so changes to the option default in `console.command` listeners do not affect the selection. Otherwise the export uses the command’s existing arguments. This assumes standard Console command selection and lazy wrapper wiring on the observed dev container. Manual construction and runtime changes to delivery lie outside the observed wiring. Container aliases resolve by exact ID. The dispatcher definition can include the exported `addListener` calls.

When a different terminal definition and the default are both shared, undecorated stock `EventDispatcher` services, PHP dispatches to the different service use its exact terminal ID as `dispatcher` in the event identity. A typed service reference in the verified command locator makes that dispatcher eligible for a listener export. When multiple locator keys resolve to the same terminal, SymGraph selects the first key in lexical order. Callable dependencies include direct dispatch sites across dispatcher scopes. The usages of `event:<key>` select the default scope, including possible dispatches without confirmed dispatcher evidence. The usages of a listener join each registration to dispatches in the same scope. Both include eligible paths through one wrapper. Unresolved event-name gaps affect the usages of events and listeners in their own scope and remain available in diagnostics and callable dependency coverage.

| Source | Relation | Target |
|---|---|---|
| PHP declaration | extends, implements, references | PHP symbol |
| PHP callable | calls | PHP callable |
| Service | instance_of | PHP class |
| Service alias | aliases | Service ID |
| Service | injects | Service ID |
| Service | created_by | Factory service ID or PHP callable |
| Service | configured_call | PHP method |
| PHP callable | dispatches | Event |
| Event | listened_by | PHP callable |
| PHP callable | dispatches_message | Messenger message |
| Messenger message | handled_by | PHP method |
| Messenger message | routed_to | Sender service |

Preserve each edge's producer, resolution and locator. PHP locators contain the project-relative `path`, one-based `line` containing `start`, and a zero-based half-open byte range `[start, end)`. Console locators contain the command and JSON record path. A listener target keeps the registered receiver and method, with the declaring method's locator as an additional navigation location when available. The usages of either the registered method or its inherited declaration include the same registration. Keep multiple services of one class separate. Never promote an injection or a registration to a direct PHP call.

Use `resolved` for an unambiguous fact within its source, `possible` for justified candidates and `unresolved` for an observed dependency with no target. Retain unresolved observations on their source. Keep candidates grouped by occurrence. A configured listener can be resolved as a registration even when actual delivery is unknown.

The value of a PHP type can be an instance of a descendant. A dispatch therefore also has the concrete named descendants of the inferred event or message class as possible targets, except when its argument is `new` with a written class name, `self` or `parent`. A dispatch of a local variable that holds `new Order()` can still name the descendants of `Order`, although it never sends one. When the class of a receiver does not declare the called method in PHP, the non-private methods of its concrete descendants are candidates. This includes a method that the class only documents with `@method` or handles in `__call`. The same holds for a callable such as `$order->pay(...)`, for a static call on an object, on a `class-string<Order>` or on `static`, and for a method name with a known string value. A static call also has the methods that concrete descendants redeclare as candidates. A call on `static` in a trait does not get these candidates. For an intersection type, a descendant counts only when it is an instance of every part. This does not apply to an instance call of a method that one part declares.

Whether a call dispatches an event or a message, or generates a URL, depends on the type of the object that it is called on. Mago reduces a union of a class or interface and its own descendant to the ancestor. When only the descendant is a dispatcher, a bus or a URL generator, as in a union of the PSR and the Symfony `EventDispatcherInterface`, SymGraph does not recognize the dispatch and reports no gap for it. A URL is lost in this way only when the ancestor declares an unrelated method of the same name. Otherwise the call is undecided. An object typed only as the ancestor has the same limit.

A possible PHP call target can carry optional `di_supported: true` when visible dev container constructor wiring supports that candidate. Support applies to private readonly interface properties, including those in readonly classes. A promoted property uses its own parameter slot.

For an explicitly declared property, SymGraph follows a by-value constructor argument through direct assignments such as `$this->dispatcher = $bus;` and copies through locals or already bound plain properties. It scans the initial sequence of known copies and literal assignments to locals and locally declared plain instance properties. Each assignment replaces the previous source of a variable. Plain blocks preserve the sequence. For simple `if` and `else` branches with variable tests, strict comparisons or logical combinations, a source slot must agree across all branches that continue past the condition. Supported parameter defaults include type-compatible literals, magic constants, simple arrays and type-compatible literal constants declared on the same class via `self::`. For integer, string, their nullable forms and unions, each supplied argument across all visible bindings of the class and its configured descendants must have a compatible exported scalar type. This includes every supplied variadic argument. SymGraph accepts exact scalar types (including union arms), null when explicitly allowed, and integers for float. Boolean evidence does not establish a literal true or false type. Unknown positions, service references and conversions that depend on the value prevent explicit property inference for these parameters. Console wiring retains scalar kinds only. Symfony can export integral floats as JSON integers, and reduced PHP serialization precision can round fractional values to integer tokens. Strings shaped like exported enum cases or containing environment placeholders supply unknown evidence because their runtime types may differ from the export. Promoted setter hooks and overridable promoted properties on configured descendants also prevent explicit property inference. Writes with possible setter hooks or potentially effectful scalar conversions end the scan. A conditional throw can use a tracked variable or construct a recognized built-in exception with correctly typed literal positional arguments. Calls to rejection helpers and loose comparisons can run application code and end the scan. It stops at other control flow, calls, overwritten parameters, replacement of previously assigned property values, writes to PHP superglobals, and unsupported statements.

A direct global clone call with overrides or unpacking in the declaring scope (including composed traits), or an effective `__clone` on the class or a configured descendant, excludes that property’s class from support. The result retains the interface declaration and other possible implementations. Unmarked implementations can still be used within the dev container because Console omits configured property values, method arguments and configurators that can change the runtime object.

Messenger message identities use exact, case-sensitive keys across buses. Use `message:<key>` for lookups. A type lookup accepts a leading PHP namespace separator. An inferred type uses the Mago declaration spelling when available. Bus, sender and receiver identities use service IDs. Messenger analysis covers direct dispatches, possible origins through one wrapper, and configured registration and route keys matched by PHP type hierarchy and wildcards. Visible stock stamps contribute dispatch evidence. Middleware simulation remains outside the analysis.

## Output

Every command prints text by default. `--json` prints one JSON object instead. This specification names the JSON fields, and the text is derived from them. A failed [save of project settings](daemon.md#application-selection) returns a nonzero exit status even after successful output.

### Text

The text leaves out byte offsets, `producer`, the `resolved` resolution, the `declared` role and the kind of PHP symbols and files. It is for people and coding agents, and its format can change between versions.

- The first line has the totals. In an answer these are the total and the count of each relation. The line also names the subject, and its declaration when a listed target has it. It starts with `usages --arg` when the answer has only filtered calls, without the values of the filter. The page, the incomplete sources and the state of each check follow, so that a cut output keeps them.
- An answer with several relations has one group of lines for each, under the name of the relation. A page shows the groups of its occurrences.
- An incomplete source is `source (relation, relation)`, or `source (any relation)`.
- Each occurrence, finding and diagnostic entry is one line. Control characters in names and messages are escaped.
- An occurrence is `place: source relation target (declaration) [marks]; details; via wrapper at place`. The marks are `possible`, `unresolved`, `candidate` and `di_supported`. `other targets possible` marks an occurrence whose uncertain targets the query leaves out, so the listed target is resolved. Details have the form `name=value`, with nested values as JSON. `via` is an entry of `details.dispatch_path`.
- A finding is `place: level check/reason in source: subject or message; doubt=code; registration=place`. `; template possibly unused` at the end marks a finding in a template that the check `templates` reports. Confirmed findings come first, then possible and deprecated ones. The `source` is absent when it is the file of the place or the class of the named property.
- A diagnostic entry is `place: undecided check: reason in source` or `place: gap producer: reason`. An entry without a place starts with the next word.
- A place is `path:line`, or the Console command and JSON Pointer of a Console locator.
- An unavailable check has a second line `check unavailable: producer reason`.
- An undecided template is `place: undecided templates/reason: template`, after the findings and an empty line.
- A [suggested command](#suggested-commands) is a line `hint: reason, more about N templates, run: command`, or `run for the first: command` for several, before the first empty line. In a report the check stands before the reason.
- Services, events, messages and the subject of a template query have the prefix that a query subject needs.

`--diagnostics` writes text to stderr in the same form, or with `--json` one `diagnostics ` line with JSON. Phase timings and errors are always text. A reader that closes stdout early, such as `head`, does not cause a failure.

### JSON

Write one JSON result to stdout with the query, canonical subject, matching occurrences, unresolved count, total and truncation. `relations` lists each `relation` of the full selection with its `count`, in the order of the occurrences, and is empty without a match. `filtered: true` is present only with `--arg`. Usages show matching targets and retain each site's uncertainty and the matching roles. Dependencies keep candidate groups and unresolved sites. Omit absent optional details. PHP coordinates for occurrences, target declarations, inner dispatches and diagnostic gaps describe the indexed snapshot.

Run `dependencies service:<id>` to find configured factories and method calls. Run `usages service:<factory-id>` for uses of a factory service or `usages <callable>` for uses of a PHP factory or configured method. A `created_by` occurrence can carry `details.factory_class`, `details.factory_method` or `details.factory_function`, preserving usable exported names even when a target is missing. A `configured_call` occurrence carries `details.position` and any usable `details.method`. Complete callable names resolve within Console evidence. An inherited method keeps the configured receiver as its target. When Mago maps that receiver to a declaration, the target links to the declaration and either name finds the same configuration through `usages`. A missing callable component affects the owning service’s dependencies. For incoming usages of a method, the known class or method restricts the gap to compatible names, including mapped receivers. These configuration occurrences appear in the dependencies of the service and the usages of the callable. They are no PHP calls.

Run `usages event:<key>` to see the listeners of the default dispatcher, and direct dispatches and possible origins through one wrapper for it. An anonymous listener has no target and counts in `unresolved_count`. Each indirect origin is a `dispatches` occurrence at the calling PHP site. Its `details.dispatch_path` lists the wrapper method and Symfony dispatch locator for each matching path. Equivalent paths at the same site for the same scoped event count once before pagination.

Run `usages message:<key>` for its configured `handled_by` and `routed_to` occurrences, and for direct dispatches and possible origins through one PHP method wrapper across buses, including sites with unconfirmed buses. A derived occurrence lists the supporting wrapper methods and inner dispatch locators in `details.dispatch_path`. Equivalent paths for the same message and bus at the same outer site count once before pagination. Callable dependencies retain only direct evidence. A named message matches the handlers and routes of its exact key, Mago-evidenced parent classes and interfaces, and the global `*` key. A concrete type also matches its own namespace wildcards at whole namespace boundaries. The usages of a wildcard key show its own configured occurrences. The usages of a parent, interface or wildcard key include dispatches whose named types match that key. The same registrations appear in the usages of the registered or declaring method. Routes appear in the usages of the sender service.

For Messenger, the wrapper can construct the message inline or in a fresh local, or forward a by-value nonvariadic parameter or its fresh local copy. The adapter resolves the message at the dispatch or the corresponding outer argument. It preserves payloads through `Envelope::wrap`, `with`, `withoutAll` and `withoutStampsOfType`, including in fresh locals. An envelope constructed with `new Envelope` takes the bound object itself as its payload. The straight-line prefix accepts dispatches as statements, fresh local assignments or returns, and stops at control flow or an operation that could invalidate the bindings. A generator method supplies no wrapper paths.

A dispatch carries optional `details.bus` for the confirmed terminal bus. A handler registration includes `details.bus`, `details.handler_service`, `details.priority`, `details.position` and optional `details.from_transport`. A sender route includes `details.transport` and marks a compiled fallback declaration with `details.attribute_fallback: true` even when the sender map overrides it. The usages of a message include sender-map rows for all matching typed keys. If those keys supply no sender alias, the first matching wildcard with an alias supplies the wildcard routes, searching from the deepest matching namespace through the global wildcard. A receiver locator injection uses `details.transport` for its exact lookup key. These facts describe configured relationships and possible message types. Runtime delivery requires separate evidence.

A direct dispatch can report `details.stamps`. A wrapper path reports its own stamps in `details.dispatch_path`. Visible stock `TransportNamesStamp` and `ReceivedStamp` constructions follow statically bound arguments and safe local copies. Appending replaces the effective stamp for that class, and visible envelope removals can clear it. An omitted stamp field means absence, `"possible"` means uncertain presence, and `{"present": value}` means confirmed presence with a known value or `null` for an unknown value.

The dispatch or path can report `sending` under stock Messenger behavior. `"skip_received"` marks a confirmed receipt that skips ordinary sending. For ordinary sending, a confirmed transport override bypasses configured map and attribute routes. `{"override_candidates": [...]}` lists exact aliases in order, including an empty list. Each alias retains its `transport` and may include the `configured_service` candidate if the bus uses `messenger.senders_locator`. `"override_unknown"` means the override is confirmed with unknown names. `"configured_routes_possible"` retains configured routing when the stamp evidence allows the override to be absent. Unstamped dispatches omit `sending` and can use configured routing. Confirm locator use and delivery separately. Trusted redispatch and outbox forwarding require middleware analysis.

Run `usages` on a Messenger handler to see its registrations, joined with direct dispatches and possible wrapper paths by matching the dispatched message type against the registration key on the confirmed bus. An exact received transport must equal a registration's `from_transport` when the registration restricts that option. Unrestricted registrations and indeterminate or absent receipt evidence remain possible. Handler joins use receipt evidence independently of sender overrides. An unconfirmed bus can affect coverage without yielding a dispatch. A callable registered for events and messages uses both joins and one page. A dispatch shows only the paths that a registration receives. Each matching occurrence counts once.

Run `usages` on a listener to see its registrations across indexed dispatchers, each as a `listened_by` occurrence with the registered callable, its declaration when available and the Console locator. The same answer has the dispatches of these events, joined on one graph snapshot by exact, case-sensitive event identity. Separate event identities include the terminal dispatcher service ID in `dispatcher`. The event target of a dispatch matches the source identity of its registration. The result keeps matching event targets together at each indexed dispatch occurrence, and counts and paginates the combined selection once. The registrations stand before the dispatches. Coverage considers all matching registrations and their events before pagination, including PHP input gaps that could hide inherited listener declarations.

A dispatch can also construct its event in the same braced block and read the name from it, as in `$event = new OrderEvent('created', $order); $dispatcher->dispatch($event, $event->key());`. When the key is a string literal or depends only on exact constructor arguments and defaults, SymGraph records the event as a possible target of that dispatch and reports no origins at the callers of the enclosing method. Statements before the construction are allowed, and the dispatch must immediately follow it. Outside the wrapper form described below, a key read from a local variable, a chained call on the constructed event and an arrow function that dispatches a captured event stay unresolved. The event class must declare its own constructor and key method.

The PHP adapter can trace an unresolved explicit dispatch name when the wrapper constructs an event locally and uses the same object as the name receiver. The adapter matches positional and named arguments to each candidate wrapper and event constructor by their declared parameter order and exact parameter names. It follows known strings through constructor assignments to a returned property such as `$this->name` or a simple getter such as `$this->name()`. A key can combine these with string literals using concatenation, double-quoted interpolation or the built-in `implode` and `join` functions. Both functions use pieces in PHP array insertion order with an optional exact string separator. For built-in `sprintf`, the adapter follows an exact string format with `%s`, numbered string placeholders such as `%2$s`, and `%%` for a literal percent sign. Numbered placeholders can repeat and do not advance the next sequential argument. Unsupported formatting, a missing argument or an unused argument without a safely evaluated exact string prevents inference from the format. The key method must be accessible from the wrapper. A wrapper or constructor parameter that converts a string to another type can prevent inference. Direct reads require a declared property that accepts strings without conversion and a class without known property hooks, `__get` or `__set`. Promoted properties of any visibility, including `readonly` properties, receive their parameter values before the constructor body. The adapter follows promoted parameters passed by value that accept strings without conversion. When a constructor promotes properties and Mago reports property hooks on the class, the adapter skips inference through constructor properties because a hook can change other values. Later writes are checked as for explicit assignments. Explicit duplicate bindings and unknown names without a variadic parameter prevent inference. The adapter uses the configured PHP version for named arguments after unpacking and defaults before required parameters. Direct dispatches, wrapper calls, constructors and key expressions share the PHP unpacking rules. Literal arrays establish insertion order and expression identity, including nested spreads and overwrites. For other operands, the adapter uses Mago's complete shapes: lists with known required elements, bounded exact-count lists, closed sets of named arguments and shapes with one integer-keyed entry. The common element type of a count-only list supplies its value evidence. An empty array supplies no arguments, including in unpacked key and getter calls. An open array, an optional entry, mixed key kinds in an inferred shape or multiple unordered numeric keys leave the unpacking indeterminate. An unresolved spread can also make later positional bindings uncertain. A known slot can still have an unknown value. A directly dispatched event uses the event class when the name is definitely null or validly omitted. An exact explicit name can identify an event independently of the supplied object's class. Wrapper dispatches require literal syntax identifying the constructed object and the receiver of its key call. Constructors can use exact strings from ordinary or unpacked arguments, including resolved constants. The adapter uses exact string defaults from the declaring constructor or wrapper only for parameters that the call definitely omits. Named arguments can leave such gaps, and a constructor call without parentheses supplies no arguments. An explicit null, an argument of unknown value or an indeterminate spread cannot select a default. Inference through these values requires each traversed parameter, property and getter to preserve the string. For `implode` and `join`, the final sequence must have proven PHP iteration order. For call unpacking, positional values must precede named values within each operand after merging. Repeated keys retain their original position and take the final value. Nested spreads append integer-keyed values and overwrite matching string keys on PHP 8.1 and later. For computed literal-array keys, the adapter uses a single known scalar or null and PHP array key conversions. Inference checks evaluated keys and discarded expressions, including overwritten values, and can use fixed resolved constant-array reads with safe static selectors. The PHP version check applies at the unpacking site. Mago's inferred shape alone cannot establish whether earlier array construction can run on that version. A potentially mutating constructor argument can prevent forwarding of affected wrapper parameters. The inference requires known values for the positions used in the key. Conflicting property writes and unsupported name expressions can prevent inference. When the key depends on wrapper parameters, the original unresolved dispatch and its coverage gap remain visible, and each matching call is a possible origin. The adapter does not model changes to an event made by a previous dispatcher call or its listeners. A possible origin is static evidence of a call path and does not establish runtime delivery.

A wrapper may copy by-value parameters or assign safe literal or resolved constant values to fresh locals before constructing the event. After construction, it may call the key method inline or save its value in a separate local. The dispatcher call may be a statement, the right-hand side of a local assignment, or a return value. Ordinary and nullsafe dispatch calls use the same Symfony evidence. Consecutive dispatches can reuse a saved key while its binding is preserved. The recognized prefix ends at a return, replacement of the event or saved key, or an operation that could invalidate the tracked values. Earlier verified calls still contribute possible paths.

Use `symgraph usages 'Fixture\Store::save' --arg 0=record --arg=1=flag=ready` to find only the calls with these exact, case-sensitive strings at zero-based positions. The subject must be a method or function. All equalities must hold on the same site before counting and pagination. The value may be empty or contain additional equals signs. The filter uses explicit positional arguments up to the first named argument or unpack. A negative result means no indexed site had all the required known values. A site with missing or unknown evidence cannot match. Query output and diagnostics omit the argument evidence and filter values. The answer has only the coverage of `calls`.

When source limits affect a query, `incomplete_sources` lists each producer as `source`, even when the result is empty. `relations` names the relations in which matches can be missing. A gap of unknown relation can hide any relation of its source, so the entry then has `any_relation: true` instead of `relations`. A relation that no entry covers has no known gap. An incoming match requires a known target. Source limits do not add to the incoming match or unresolved counts. A gap with a known owner contributes to that owner's outgoing dependencies. The usages of a message also include gaps from matching registration keys and the sender keys considered by the lookup. A gap that can hide a registration of a listener or handler also hides the dispatches joined through it, so the usages of a method or function name `dispatches` beside `listened_by` and `dispatches_message` beside `handled_by`. The dispatches of an event or a message need no registration, so its usages keep the two apart. Missing PHP hierarchy evidence contributes to incomplete coverage where it can hide a match, for the relation of this match. Unavailable locator or service evidence for an exact sender override contributes Container coverage gaps to `dispatches_message` across the matching selection, independently of the unresolved message count.

Successful default invocations leave stderr empty, except for the [update notice](daemon.md#update-check-and-self-update) of a `self-update` build. The `--diagnostics` flag keeps query stdout identical and adds diagnostics on stderr. They contain the environment label, covered roots, source counts and gap totals with at most 50 samples per source export. Separate `timing PHASE SECONDSs` lines report phase timings. Errors in either mode use sanitized messages on stderr and a nonzero status.

Order results by relation, target, source and locator, with deterministic tie breaking for distinct records. The relations have the order `calls`, `listened_by`, `handled_by`, `routed_to`, `dispatches`, `dispatches_message`, `created_by`, `configured_call`, `aliases`, `instance_of`, `extends`, `implements`, `injects`, `references`. For an event or a message, the target of a registration or route is the listener, handler or sender. After sorting, skip `--offset` occurrences (default 0) and return up to the positive `--limit` (default 50). Report `total`, `relations` and `unresolved_count` for the full selection. Set `truncated` when occurrences remain after the page. An offset at or beyond `total` yields an empty page with `truncated: false`. Never return the whole graph to answer one query.

## Analyze

`symgraph analyze` compares references in application code and its registered listeners with the loaded Symfony configuration, compares entity mappings with PHP types, and reports deprecated PHP, PHP that throws an error whenever it runs and Twig templates that nothing visible uses. It accepts the [application selection options](daemon.md#application-selection), including `--no-config` and `--save-config`, plus `--diagnostics`, `--json` and `--php-version`. Every run extracts the current files and leaves its [snapshot](daemon.md#cache-and-working-files) in the daemon, so the next queries answer from the data of the report. Without a readable Git tree or a usable daemon it runs in its own process and leaves no snapshot, so later queries read the files themselves.

### PHP version

One PHP analysis serves every check. Its target is the newest stable PHP version that the pinned Mago knows, 8.6 in Mago 1.74.1, and not the version in the Composer manifest. `--php-version X.Y[.Z]` sets another target, which can be below the version of the project. The target applies to this analysis and queries that reuse its snapshot. Saved project settings contain only the Console command. Every other build, including `rebuild` and `--standalone`, has the default target, and no other command accepts the option. Without a readable Git tree or a usable daemon, `analyze` leaves no snapshot, so a query that it suggests uses the default target.

The target also decides how the other checks bind arguments. A route name that binds only in a newer PHP is still compared with the loaded routes.

### Report

With `--json`, stdout is one JSON object with `environment`, `php_version`, `findings`, `total`, `checks`, `undecided_templates` and, when there are any, `suggestions`. If the report was saved, JSON includes `run_id` and the text heading shows the run ID. `php_version` is the target version in the form `8.6.0`.

| Field | Meaning |
|---|---|
| `findings` | Every finding, without pagination and in a deterministic order. There is one finding per reference site, listener registration, property or getter that rejects null, or unused template. Deprecations or certain errors with the same locator, reason and message are one finding. |
| `findings[].check`, `reason` | The check and what it found. |
| `findings[].level` | `confirmed`, `possible` or `deprecated`. |
| `findings[].doubt` | For a `possible` finding, a fixed code that says why it can be wrong. |
| `findings[].message` | For a deprecation or a certain error, the unchanged message from Mago. Only this text names the symbol. |
| `findings[].subject` | Absent for a deprecation and a certain error. Otherwise the missing route, the event key of a workflow registration, the event class that is never constructed, the mapped property as `Class::$property` with its declaring class, or another unused template that names or can name the reported one. A finding `template_not_used` has none. The kind `property` appears only in this report, and queries do not accept it. An event on an additional dispatcher names its `dispatcher`. |
| `findings[].source`, `locator` | The enclosing PHP symbol or file and the reference site, or the registered callable and its declaration. For entity nullability, the class and its property, or the getter and its declaration. When only its class is declared in application PHP, `locator` is that class. A Twig locator has the kind `twig`, the project-relative `path` and the one-based `line`. |
| `findings[].registration` | For a listener, the Console locator of its registration. A callable without a usable name, such as an anonymous closure, has no `source`, and its `locator` is the same Console locator. |
| `findings[].template_possibly_unused` | `true` for a finding of another check in a template that the check `templates` reports. Otherwise absent. It changes neither the level nor the totals. |
| `total` | The number of findings at each level. |
| `checks[].status` | `complete`, or `unavailable` when the configuration of this check could not be exported or had an unsupported schema. An unavailable check has no findings. |
| `checks[].unavailable` | The `producer` and `reason` of the failure. Present only when the check is unavailable. |
| `checks[].examined` | References and registrations compared with the configuration. For deprecations, the PHP files analyzed, including those in the `autoload-dev` paths. For entity nullability, the mapped properties that are not undecided. For certain errors, the application PHP files analyzed. For templates, those that are used or reported. |
| `checks[].undecided` | References, registrations, mapped properties, expressions, templates and inputs that could not be checked, counted by reason and separately from `examined`. |
| `undecided_templates` | Every project template whose use is [undecided](#templates), with `subject`, `reason` and `locator`. `checks[].undecided` counts them too. |
| `suggestions` | [Commands](#suggested-commands) for additional graph uses. Each has `check`, `reason`, the `count` of distinct subjects with this reason that qualify, and the `command` for the first of them. |

A `confirmed` finding means that the code is wrong under the [assumptions](#analyze-assumptions) below. The exact route, workflow, place or transition name is absent from the stock Symfony export, or PHP throws an `Error` whenever it runs the expression. A `possible` finding needs a search before anyone acts on it. A `deprecated` finding means that the code works now and must change in a later PHP migration. An undecided entry is never a finding.

Application PHP that extraction could not read counts as undecided in every check, because it can hide references. This covers files with parse errors, unavailable application roots and an unavailable Composer manifest. Vendor gaps are not counted. Unread PHP in the `autoload-dev` paths counts only in the checks `deprecations` and `templates`. Both can make a single [certain error](#certain-errors) undecided. Unread Twig templates count only in the checks `routes` and `templates`.

`--diagnostics` keeps stdout identical. It adds diagnostics on stderr that list at most 50 undecided locators per check, without the undecided templates that the report lists. Separate lines report phase timings.

The exit status is zero after a successful analysis and any requested settings save, with or without findings. A requested settings save failure returns a nonzero status even if the report was already delivered. An automatic history write failure leaves the report and exit status intact and prints a sanitized warning on stderr. Failure of PHP extraction, a container export or a listener export produces no report and a nonzero status, as in queries.

### Analysis history

The client saves the full structured report, including suggestions and undecided templates, and the input losses used to compare coverage. A saved report contains no graph, timings or stderr diagnostics. The record identifies the canonical worktree and carries the time and available Git branch, commit and dirty status sampled just before extraction. It also carries the PHP target and SymGraph version.

Owner-only storage under `/tmp/symgraph-history-<uid>/<project-hash>/` keeps the newest 50 runs per canonical worktree across all Console selections. Newest means extraction time, with higher run IDs first on ties. IDs increase in publication order. History survives daemon restarts and can be erased when temporary storage is cleared. Reports can contain application paths and symbols. Suggestions can contain an explicit Console command, so review reports before sharing them.

- `symgraph history` lists the current effective Console selection, newest first, with time, branch and counts by level.
- `symgraph history ID` reads the saved report and its metadata.
- `symgraph history --diff` compares the previous run to the newest for the current effective Console selection. It requires two retained runs.
- `symgraph history TO FROM` compares FROM to TO. Both runs must have the same stored Console selection.

All four forms accept `--json`. Explicit IDs use the stored selection by default. With `--console` or `--no-config`, explicit IDs must match that invocation's effective selection. History reads work without Git metadata, Console execution or a daemon snapshot. A saved suggestion retains its original command and depends on the files, selection and snapshot available when replayed.

Comparisons report new and disappeared findings with their original locations, count unchanged findings and show coverage changes. Findings match one to one across line and byte shifts, listener array reindexing, line and column shifts in Mago's synthetic names and changes to the possibly unused template annotation. Text and JSON identify the two runs and their direction, PHP targets and SymGraph versions. An unmatched finding is inconclusive if either run lacks the check or its check is unavailable, or if an input loss could account for the finding appearing on only one side. The comparison names the affected run.

Most input losses can affect findings anywhere in the same check and in either direction. For example, an unread event class can hide a finding at a listener declaration in another file, and a broken Twig include can make its target look unused. PHP losses leave source-less workflow registrations unaffected. A listener export gap can hide a finding from the same dispatcher and event. An unidentifiable callable can also cause a source-less workflow finding for that dispatcher and event. Twig losses can hide only Twig route findings and, for a single unread file, only findings in that file. An unread class declaration or a PHP analysis failure in the deprecations check can hide findings only at the reported path. Inspect the coverage changes alongside the findings. Undecided entries, suggestions and diagnostics are outside finding totals.

Comparison JSON has `project`, `from` and `to` run metadata, `total` counts, `new` and `disappeared` finding arrays, an `inconclusive` array with direction and coverage reason, and `coverage_changes` with each affected check's two summaries and lost or recovered inputs.

### Routes

The loaded names come from one extra export. The [Console rules](#symfony-console) for schema validation and private values apply to it and to the Twig export.

```sh
php bin/console debug:router --env=dev --format=json --show-aliases --no-interaction --no-ansi
```

The set contains route names, their aliases and the names that `UrlGenerator::generate` resolves through a locale. `<name>` is loaded when `<name>.<locale>` is a route with `<name>` as its `_canonical_route` default, or an alias of a route with that `_locale` default. A locale suffix alone adds nothing.

A PHP reference is a call whose declared target in Mago is one of these methods.

- `generateUrl` or `redirectToRoute` of FrameworkBundle `AbstractController` or `ControllerHelper`
- `generate` declared in `Symfony\Component\Routing`

The name is the argument bound to the first declared parameter. `route_not_loaded` reports a name that is absent from the loaded set. These cases are undecided.

| Reason | Case |
|---|---|
| `route_name_unknown` | Mago does not infer exactly one string for the name. |
| `receiver_unresolved` | A call to one of these method names has no resolved receiver. This includes `$this` in a trait without the method. |
| `receiver_ambiguous` | The receiver can also be a class with an unrelated method. |
| `route_method_overridden` | The declared target overrides one of these methods. |

An own router can accept names that `debug:router` does not list. A finding is therefore `possible` with the doubt `route_method_may_be_overridden` when such a router can run. Otherwise it is `confirmed`. The container decides which router runs: for an interface, the class of its service, for a controller helper, the services `router` and `RouterInterface`, and for Twig, the service `router`. An own router that no such service uses changes nothing. If the container does not show the class, any own router in the PHP that was read makes the finding `possible`. When the type of the receiver is a class, a descendant that overrides the method makes it `possible`. A call that gets its router from elsewhere is judged by the same service.

#### Twig templates

Template roots are the `loader_paths` of one more export. It runs only when the container has the service `twig.command.debug`. Without that service there are no Twig references.

```sh
php bin/console debug:twig --env=dev --format=json --no-interaction --no-ansi
```

The other fields are ignored, because the export includes the values of Twig globals. The schema and the service ID were verified against `symfony/twig-bridge` and `symfony/twig-bundle` 8.2.1.

SymGraph reads each `*.twig` file under these roots once, even when several roots contain it. Roots and links inside the Composer vendor tree are skipped.

Mago 1.74.1 tokenizes project and vendor templates with the default Twig delimiters. SymGraph applies Twig 3 literal-mode boundaries. A complete `verbatim` tag starts literal text, and the first complete `endverbatim` tag closes it. Other tags, including `raw` and `verbatim` with arguments, are read as template code. In string literals and interpolated text, physical CRLF and CR become LF before escapes are interpreted. The same newline rules determine one-based line numbers.

A Twig route reference is a call to the stock function `path` or `url` in template code, including expressions interpolated into strings. Plain text, comments, literal text and literal string contents are skipped. Filters, including the heads of `apply` pipelines, attribute access, macro declarations and calls to visible macros imported with `from` are excluded as route targets. Calls nested in arguments are checked independently.

An imported macro takes effect at subsequent calls using its local name, including an alias, in the current scope or a visible template scope. Blocks and macros have local scopes and an embedded template has its own template scope. Within a `guard` branch, an import binds subsequent calls in its scope. At `else`, imports from the first branch may also be visible. After `endguard`, a call is ambiguous when the name is bound to a macro in only some outcomes. The Twig export does not identify which branch runs.

The name is the `name` argument, positional or named. It is decided only when it is one complete string literal. Twig references use the same loaded names and the same finding as PHP references. These cases are undecided.

| Reason | Case |
|---|---|
| `route_name_unknown` | The name is not one complete string literal, or the literal has a control or numeric escape. |
| `twig_guard_unknown` | A call may target a macro imported in a `guard` branch instead of the stock route function. |
| `twig_export_unavailable` | The Twig export failed or had an unsupported schema. PHP references still report. The unavailable check `templates` holds the reason. |
| `twig_root_unavailable` | A root, or a template link under it, is missing or unreadable in the local project. |
| `twig_root_outside_project` | A root, or a link under it, leads outside the project and the vendor tree. |
| `twig_file_unreadable` | A template cannot be read. |
| `twig_syntax_error` | A template cannot be tokenized, for example because a tag, comment, string, bracket or `verbatim` block is unclosed. The file contributes no route or template name evidence. |

### Workflow subscriptions

The configured workflows come from the merged container exports. A workflow is each non-abstract definition of the class `Symfony\Component\Workflow\Workflow` or `StateMachine`. SymGraph reads its name, places and transitions from the constructor arguments of the definition and of the services it references. It ignores service IDs, because Symfony moves the definition of a decorated workflow to another ID in dev. Another shape of any such definition makes the check `unavailable`. The shape was verified against `symfony/workflow` and `symfony/framework-bundle` 8.2.2. From 8.2, WorkflowBundle of the Workflow component registers the workflows.

The check covers registrations whose event key starts with `workflow.`, on the default and every exported additional dispatcher. The registered callable must be declared in application PHP, directly or through inheritance, belong to an application class or have no usable name. When an application class inherits the method from a vendor class, the finding points to the application class. Other callables, such as vendor listeners, are skipped. A PHP dispatch of the same key does not change the result.

These keys are supported. Names can contain dots, so keys are matched against the configured names.

- `workflow.<type>`
- `workflow.<name>.<type>` for a configured workflow
- `workflow.<name>.<type>.<place>` with type `leave`, `enter` or `entered`
- `workflow.<name>.<type>.<transition>` with type `guard`, `transition`, `completed` or `announce`

| Finding | Case |
|---|---|
| `workflow_not_configured` | No configured workflow has the name in the key. |
| `workflow_place_not_configured` | The workflow is configured without this place. |
| `workflow_transition_not_configured` | The workflow is configured without this transition. |

A key without one of these types after a name is undecided with the reason `workflow_event_type_unknown`.

### Event classes

The event class of a listener is the native class type of the first parameter of its registered callable, not the event key. A nullable class type counts as that class.

The check covers registrations on the default and every exported additional dispatcher whose callable has a usable name and is declared in application PHP, directly or through inheritance. The event class must be declared in application PHP too, so listeners of vendor event classes are skipped.

`event_class_not_constructed` reports an event class when application PHP constructs neither the class nor a descendant. A constructed class is one that Mago infers for a `new` expression. When the class name is an expression without a known value, as in `new $class()` with a `class-string<Order>`, the concrete descendants of the inferred class count too. An anonymous class counts through its parents and interfaces. Every finding is `possible` with the doubt `construction_not_visible`, because construction can happen where the check does not look.

- `new` with a class name that Mago cannot infer
- `new static` that creates a subclass
- The service container
- Deserialization
- Vendor PHP
- PHP outside the Composer autoload paths

A registered callable whose first parameter has no single native class type is undecided with the reason `event_class_unknown`. This includes a callable without parameters.

### Deprecations

The check `deprecations` reports deprecated uses that Mago finds in application PHP and in the root package’s Composer `autoload-dev` paths, which usually hold the tests. Every finding is `deprecated`, and its `reason` is the Mago code.

The `autoload-dev` files are analyzed after the application, so their classes add no finding to another check. They can only remove a [certain error](#certain-errors) or leave it undecided, and name a [template](#templates). Mappings into the vendor directory are skipped here. A mapping that names no readable path in the project is undecided with the reason `composer_development_root_unavailable`. Unreadable files and directories there are undecided too and do not stop the other checks. Queries do not read these files.

| Source | Reported uses |
|---|---|
| Mago analyzer, every `deprecated-*` code and `implicit-float-to-int-cast` where PHP deprecates it | Classes, class constants, constants, properties, traits, functions, methods and closures marked `@deprecated` or `#[Deprecated]`, internal functions and methods that PHP deprecates, and language features such as incrementing a non-numeric string or using a float with a fraction as an array key |
| Mago linter, every rule of its deprecation category that the target version enables | Syntax such as an implicitly nullable parameter, the casts `(integer)` and `(boolean)`, backticks and a semicolon after `case` |

Both tools see a semicolon after `case`. It is one finding with the linter code `deprecated-switch-semicolon`.

A Mago suppression comment removes its finding. Use `@mago-ignore` or `@mago-expect` with `analysis:<code>` for an analyzer code and `lint:<code>` for a linter code.

An empty result does not prove that no deprecation exists.

- Mago reports no call whose target it cannot infer.
- In code that Mago treats as unreachable, only the linter reports deprecations.
- Inside a function or class that is itself deprecated, Mago reports few uses of other deprecated symbols.
- Mago does not know every PHP deprecation.
- Deprecations of the container, Twig and the runtime are not checked.

The target version affects only syntax and language features. Symbols marked as deprecated are reported at every version, and so are internal functions that a later version deprecates. Code behind a `PHP_VERSION_ID` guard is reported too.

### Entity nullability

The check `entity_nullability` compares the Doctrine mapping of a property with its native PHP types. It reports a mapping that allows null where PHP rejects it. The opposite direction, a PHP type that allows null for a column that forbids it, is not reported.

The check covers properties that application PHP declares, including those of traits, embeddables and mapped superclasses and promoted constructor parameters. A mapped property has the attribute `Column`, `ManyToOne`, or `OneToOne` without `mappedBy`, from the namespace `Doctrine\ORM\Mapping`. A property with the attribute `Id` is skipped, because Doctrine never makes its columns nullable.

| Mapping | Allows null |
|---|---|
| `Column` | Only with `nullable: true` and a type other than `simple_array` |
| `ManyToOne` or `OneToOne` without `JoinColumn` | Always |
| `ManyToOne` or `OneToOne` with `JoinColumn` | When any `JoinColumn` has `nullable: true`, `nullable: null` or no `nullable` |

These defaults were verified against `doctrine/orm` 2.20, 3.7.7 and 3.8. A positional argument is bound through the constructor of the installed attribute class, because the position of `nullable` differs between versions.

Doctrine converts a database null in a `simple_array` column to an empty array. The check recognizes the type as a string or as a class constant such as `Types::SIMPLE_ARRAY`. It does not read the Doctrine configuration, so it also reports nothing for a custom type registered under the name `simple_array`.

| Finding | Case |
|---|---|
| `property_rejects_null` | The native type of the property rejects null. Its getters add no finding. |
| `getter_rejects_null` | The property accepts null, and the native return type of a getter rejects it. Each getter is one finding. |

A getter is a non-static method in application PHP whose whole body is `return $this-><property>;`. It can be declared in a descendant of the class that declares the property. A getter in a trait counts only when that trait declares the property. A missing native type accepts null. PHPDoc types neither create nor remove a finding.

Every finding is `possible` with the doubt `null_rows_not_checked`, because the check does not know whether the database holds null.

These properties are undecided.

| Reason | Case |
|---|---|
| `mapping_nullable_unknown` | Mago does not infer the value of `nullable` or `mappedBy`, or a positional argument has no known parameter, for example when the attribute class is not installed. |
| `property_hook` | The mapping allows null, and the property or its redeclaration in a descendant has a `get` or `set` hook, which can replace null. |

The check does not read annotation, XML and PHP mappings, `AttributeOverrides` or `AssociationOverrides`. An application without attribute mappings has zero `examined` properties.

### Certain errors

The check `certain_errors` reports expressions in application PHP that throw a PHP `Error` in every execution that reaches them. It does not check whether anything reaches them. Every finding is `confirmed`, and its `reason` is the Mago code.

The check starts from the issues of the Mago analyzer and keeps only those that native declarations and visible control flow prove. A Mago suppression comment, such as `@mago-ignore analysis:null-argument`, removes its finding.

| Finding | Case |
|---|---|
| `non-existent-class-like` | `Name::CONSTANT` where no loaded PHP declares the class or an alias with its name. |
| `too-few-arguments` | A call of an application method without a required parameter. |
| `null-argument` | The literal `null` for a parameter of an application method whose native type rejects null. |
| `method-access-on-null` | A method call on a local variable that a condition in the same function proved to be null or falsy. |

The check covers only these four shapes. An empty result does not prove the absence of errors. Code in traits and attributes is skipped.

A missing class is skipped when the same file passes it to `class_exists`, `interface_exists`, `enum_exists` or `trait_exists`.

The two argument findings require a receiver with a certain native class.

- A class name, `self` or `parent` in a static call
- `$this`, or `new` with a class name
- A property of `$this`, or a parameter of the same function that the function never changes, whose native type names only classes or null and whose type PHPDoc does not change

Every method that can run at the call must reject it, including overrides in application, vendor and `autoload-dev` PHP. A nullsafe call counts only on a receiver that cannot be null. Unpacked arguments, `static::`, PHPDoc methods, functions and constructors are skipped. In a closure or arrow function, `self`, `parent`, `$this` and its properties are skipped too, because another object or class can be bound to it. A call that reaches a class with several declarations of the same name is skipped.

A null receiver requires one of these conditions, and nothing that can change the variable between the condition and the call.

- `$x` or `$x !== null` was false. The call is in the `else` branch or follows an `if` whose body leaves the statement list.
- `!$x`, `empty($x)` or `$x === null` was true. The call is in the body of that `if`.

After `$x`, `!$x` or `empty($x)` the value can be an object that converts to false, such as an empty `SimpleXMLElement`. The call is skipped when such a class or its descendant has the method or `__call`. Other conditions, including `null === $x`, prove nothing here.

Candidates are decided after the `autoload-dev` files are loaded. The check then also reads the files of the `autoload-dev` mappings into the vendor directory, but only for their declarations. They are not analyzed or counted.

A candidate is undecided with the reason `class_declaration_unread` when its class, or a descendant that matters, can be declared in PHP that was not read. This includes vendor and `autoload-dev` PHP. A file with a parse error counts only when it contains the short name of such a class.

### Templates

The check `templates` reports project templates that nothing visible uses. It covers the `*.twig` files of the [route check](#twig-templates). It starts at the template names outside project templates and follows the names in each template that it reaches. A template that only unused templates name is therefore unused too.

| Finding | Case |
|---|---|
| `template_not_used` | No other project template names it or can name it. |
| `template_used_only_by_unused` | Other project templates name it or can name it, and all of them are reported too. `subject` is the first of them by path. A composed name that only matches counts here, so `subject` does not prove a use. |

Every finding is `possible` with the doubt `use_not_visible`, because a name can come from a place that the check does not read. The locator is line 1 of the template.

#### Where names come from

Every string in code that names a template is a use, not only the argument of a render call. This finds the setters of bundles that store a name and include it later. These places count.

- Application PHP and PHP in the `autoload-dev` paths, attributes included. A template that only tests name counts as used.
- PHP, YAML and XML files in the `config` directories of the project and of its bundles, for every environment, and the files that they name
- Vendor PHP and vendor templates below a loader root. Vendor templates count as used.
- Project templates, in every tag, function and filter. Such a name counts only when its template is used.
- The arguments and tags of services in the container exports, and the defaults of the routes in the router export

A name in a comment, a `verbatim` block or the text of a template is no use.

#### How a name finds its template

A name is compared after the normalization of the Twig filesystem loader. When several roots of a namespace contain the same path, only the file in the first root has the name. A file can have several names, also through links.

A composed name is a sequence of known and unknown text. The check reads concatenation, interpolation, `sprintf`, `.=` and the Twig operators `~` and `format`. When Mago shows every value of a part, each value gives a complete name. Otherwise the sequence leaves the templates that match it undecided. After an unknown part followed by `..`, no directory before it is known.

Parameters, getters and properties in PHP are followed to the code that gives them a value.

| Part | Known values |
|---|---|
| Parameter of a method or constructor | The arguments of the calls that have the method as a declared or [possible](#joining-facts) target, and of `new` with a written class name, `self`, `static` or `parent`. A call that omits the argument gives the default value. A call that runs `__call` or `__callStatic` instead gives no value. |
| `$object->getter()` without parameters | The `return` values of the method that the class of the object runs |
| `$object->property` | The default value, the promoted constructor parameter and every value that a plain `=` writes. A static property and a property with a hook have none. |

Each known value gives a name. No code proves that they are all values, because PHP can call, write or construct in ways that the check does not see. Every followed part therefore also stays unknown, and an unused template that such a sequence can name is undecided. For example, when the only call passes `home`, `'pages/' . $page . '.html.twig'` makes `pages/home.html.twig` used and leaves `pages/other.html.twig` undecided.

Known values combine only when the code can give them together.

- All parameters in one name take their values from the same call, or all of them are unknown. The arguments are followed further into the method around the call.
- All getters and properties of one object take their values for the same class of the object. `$this` of a called method is `$this` of the caller when the call uses `$this`, `self`, `static` or `parent`.
- A recursive call and a size limit leave an unknown part.

The Twig error renderer of Symfony names `@Twig/Exception/error%s.html.twig` with an HTTP status code. Each code from 100 to 599 gives a complete name, so a project template that overrides the page of such a code is used. An exception can have another code, so a template such as `error999.html.twig` stays undecided.

In a string of a YAML or XML file, a Console export or PHP in a `config` directory, `%name%` is an unknown part and `%%` is a percent sign. The value of the parameter is not looked up. Other application PHP can be loaded as configuration too, so `%name%` is also an unknown part there when the text ends in `.twig`. `sprintf` conversions such as `%s-%s` are no parameter. In vendor PHP a percent sign is plain text.

A stock site is the template argument of a stock Symfony or Twig call, tag or attribute. A complete name there is a use of the template with exactly this name, whatever its ending.

| Text | Sources | Templates that stay undecided |
|---|---|---|
| Ends in `.twig` and has an unknown part | All. In vendor code only with known text at the start | Those with a name that equals the sequence |
| Ends in `.twig`, is complete and names no project or vendor template | Application, `autoload-dev` and configuration PHP, and project templates | Those with a name that ends with it after a `/` |
| Does not end in `.twig`, starts with known text and contains a directory | The same, except a complete name at a stock site | Those with a name that starts with it |
| Is another incomplete text with a letter or digit | Stock sites in the same sources | Those with a name that equals the sequence |

Vendor code contributes no other incomplete name. Generators would otherwise match every template with a common file name.

#### Undecided templates and inputs

`undecided_templates` lists every undecided template as `subject`. The `locator` is the place that prevents the decision. When several names match, it is the one with the most known text.

| Reason | Case |
|---|---|
| `template_name_dynamic` | A used place composes a name that can be this template, or a template that names it. |
| `vendor_template_overridden` | The loader opens the template before a vendor template with the same name, and nothing visible names it. The locator is the vendor template. |
| `component_template` | Symfony UX can open the template as an anonymous component. It lies below the directory of the component finder, or below `components` in a namespace, as `@Shop/components/Button.html.twig` for `<twig:Shop:Button>`. The locator is the Console record of its finder. |

`examined` plus the undecided templates is the number of project templates. `--diagnostics` lists the other undecided entries. Their locator in a YAML or XML file has the kind `config`, the project-relative `path` and the one-based `line`.

| Reason | Case |
|---|---|
| `template_name_unknown` | A stock call, tag or attribute loads a template, and at least one of its possible names has no text that can name a template. Such a name is incomplete, does not end in `.twig` and has no letter or digit in its known text. Other possible names of the same place can be known. It changes the result of no template, because a string counts where it is written. |
| `twig_guard_unknown` | A call with a potential template argument may target a macro imported in a `guard` branch. Complete names are ordinary name evidence and can yield a `named` link. Incomplete patterns eligible at the stock site can yield a `possible` link for a whole-name match. |
| `configuration_import_unread` | A configuration file names a file or pattern that is not read. |
| `configuration_directory_unreadable`, `configuration_file_unreadable`, `configuration_syntax_error` | A configuration input cannot be read. |
| `router_export_unavailable` | The router export failed, so the names in route defaults are missing. |

The unread inputs of the route check and of the `autoload-dev` paths count here too. Without a usable Twig export the check is `unavailable`. An application without Twig has zero `examined` templates.

#### Limits of the template check

A used template can be reported when its name comes from one of these places.

- A value from a database, a request, an environment variable, a translation or JavaScript
- PHP outside the Composer autoload and `config` paths, such as migrations and scripts
- Text without the `.twig` extension that a convention completes, such as an empty `@Template` annotation or `Bundle:Dir:file`
- A directory in YAML, XML or a Console export that other code completes to a name
- A name in a PHPDoc annotation, such as `@Template("admin/list.html.twig")`
- A directory with a parameter, such as `themes/%app.theme%`, in application PHP outside the `config` directories
- Configuration that an undecided entry `configuration_import_unread` names
- The argument of a configured method call that no configuration file read here contains, because the container export omits it
- A path through more than one link that leads back to a directory on the path
- A plain attribute of a `<twig:Name>` tag

An unused template can be missing from the findings for these reasons.

- A string that equals a template name counts as a use without proof that it is loaded.
- A name composed with a parameter, a getter or a property leaves every template that it can match undecided, also when all visible calls and writes give other values.
- A known value can be one that running code never gives. Such a value only leaves an unused template as used. For example, a getter that returns another value at each call has one value in a name, and a getter or property that the code around it cannot reach gives its value, although PHP runs `__call` or `__get` instead.
- The known values of two properties that copy each other can be incomplete. This leaves a template that a missing value names undecided.
- The values of different objects in one name combine freely, also in combinations that never occur together.
- The known values of a getter or property belong to the class and not to one object. A value that the code writes to another object of the same class counts too.
- The values of different getters and properties of one object combine freely, also when they come from different constructor calls.
- Every existing name in a list of candidates counts, although Twig loads only the first one.
- Vendor templates count as used, and so do the templates that they name.
- A custom Twig loader that takes precedence over the filesystem loader is not seen.

### Suggested commands

For each check and reason with qualifying subjects, `analyze` suggests one `usages` command. The suggestion counts distinct subjects and names the first qualifying subject in report order.

| Finding | Query subject | Additional graph use |
|---|---|---|
| `certain_errors`, `deprecations`, `entity_nullability/getter_rejects_null` | The source method | A PHP call from another source. |
| `event_classes/event_class_not_constructed` | The event class | A PHP reference from a method or function outside the reported listener declarations for that class, including inherited declarations. |
| `templates/template_used_only_by_unused` | The [unused template](#uses-of-a-template) | Another template besides the one named as the finding's `subject` names or can name it. |

A PHP subject qualifies when the unfiltered query resolves it unambiguously. If the additional PHP use falls beyond the first 50 results, the command includes the offset of the page containing that use. Calls and references are leads for investigation. They give no proof of execution or event production. An undecided template has no suggestion because the report lists it with the place that prevents the decision.

Run the command in the shell and directory in which `analyze` ran. It answers from the same snapshot while that snapshot is available and the effective selection stays the same. A command that depends on saved settings requires the same effective saved selection on replay. If `analyze` ran without a usable daemon, its suggestion has `--standalone` and reads the current files. Suggestions repeat the program as it was called and explicit `--project` and `--console` values, quoted for a POSIX shell. They carry `--no-config` when given and omit `--save-config` and implicitly loaded Console values. Before sharing a report or answer, remove any suggestion that contains a private explicit `--console` value.

### Analyze assumptions

These assumptions apply to every check.

- Console reads the same working copy as the local PHP files, in the dev environment.

The route check also relies on the following assumptions.

- `debug:router` describes the router that every checked call uses, unless an [own router](#routes) can run.
- The route listing names every alias. Symfony omits an alias whose target is another alias.
- The string that Mago infers for a route name argument is the name used at runtime.
- Twig `path` and `url` are the stock functions.

The workflow check also relies on the following assumptions.

- FrameworkBundle configuration registers every workflow, and only the Workflow component dispatches `workflow.*` events. In Symfony 8.2 this includes the configuration and attributes that WorkflowBundle reads.

The workflow and event class checks also rely on the following assumption.

- The default listener export describes the application's `event_dispatcher`.

The template check also relies on the following assumption.

- The `loader_paths` of the Twig export describe every loader that the application uses.

The certain error check also relies on the following assumptions.

- The Composer autoload paths, `autoload-dev` included, and Mago's stubs declare every class that application code uses.
- A class generated at runtime, such as a proxy or a test double, keeps the parameters of the methods it overrides.
- Composer loads only files with a PHP extension that extraction reads, and a class alias is registered by a direct call of `class_alias`.
- The target version is at least PHP 7.1, where a missing argument throws.

## Uses of a template

`symgraph usages 'template:<name>'` lists the code that leads to one Twig template, directly or through other templates, with the routes that can run this code. It uses the names and the matching rules of the [template check](#templates), so it has the same [limits](#limits-of-the-template-check). An empty answer does not prove that a template is unused.

The query answers from the [snapshot of the daemon](daemon.md#cache-and-working-files) like every other query, and with `--standalone` from the current files. `dependencies` and `--arg` reject the subject.

### Template subjects

The subject is a project template or a vendor template under a loader root.

| Text after `template:` | Compared with |
|---|---|
| Starts with `./` | The project-relative path after `./` |
| Starts with `@` | The loader names, `@__main__/` included |
| Any other | The project-relative paths and the loader names |

A text that selects two templates is rejected with both candidates in the form `template:./<path>`, which selects exactly one template. An application without Twig has no known template.

### Places and groups

A place is code outside project templates that names the template, or names another template from which a chain of names leads to it. It can be PHP, YAML, XML, a Console export or a vendor template. Each place is listed once. Its group is that of the weakest link in its chain.

| Group | Every link of the chain |
|---|---|
| `loading_site` | Names exactly the next template as the template argument of a stock Symfony or Twig call, tag or attribute |
| `named` | Names exactly the next template, and at least one link is written elsewhere, so its load is not proved |
| `possible` | Names or can name the next template, and at least one link has an unknown part or no written name |

A template that `analyze` counts as used has a `loading_site` or `named` place. An undecided template has only `possible` places, and a reported template has none.

Places are ordered by group, then by the length of the chain, then by locator. A place that reaches the template through several chains shows the one with the strongest group, then the shortest one.

### Template answer

The text has the totals of both lists in the first line, then the page, the undecided names and the suggestions. After an empty line come the places and the uses in project templates. With `--json`, stdout is one JSON object.

| Field | Meaning |
|---|---|
| `query`, `subject` | `usages` and `{"kind": "template", "name": <project-relative path>}` |
| `places[].group`, `locator` | The group and the place |
| `places[].source` | The enclosing PHP symbol, when known |
| `places[].routes[]` | `name` of a route that can run the code of the place, and `controller`, the declared method that the route runs, when known. Absent without a route |
| `places[].via[]` | The `locator` of the name in each project template of the chain, from the place to the subject |
| `places[].reason` | `vendor_template_overridden` or `component_template`, for the two links without a written name |
| `name` in `places[]`, `via[]` and `templates[]` | Only for a link that can name the next template. The written name, with `*` for each unknown part |
| `total`, `groups` | The number of places, and the number in each group |
| `templates[]` | Every use in another project template that names or can name the subject directly: `group`, `locator`, and `template_possibly_unused` when `analyze` reports that template |
| `template_total` | The number of entries in `templates` before pagination |
| `undecided[]` | `reason` and `count` of the undecided entries of the template check that name no template. They can hide places or, for `router_export_unavailable`, routes |
| `truncated` | `true` when one of the lists continues after the page |
| `suggestions[]` | `reason`, `count` and `command` as described below. Absent without a suggestion |

`--limit` and `--offset` apply to both lists in the same way. `--diagnostics` lists the entries behind `undecided` and leaves stdout identical. A failed Twig export fails the query. A failed router export leaves the answer without routes.

### Routes of a place

A route belongs to a place when its controller is the enclosing method, or reaches this method through any number of calls that Mago resolves. When a caller passes the name or a part of it, only the calls that gave the name of a chain count. When the place starts several chains of its group, for example because two callers pass different names, `routes` has the routes of all of them. A name in the defaults of a route has this route. A `#[Template]` attribute of a class has the routes that run a method of this class.

`routes` does not say that every one of these routes renders the template. A place without `routes` does not prove that no route reaches it. These cases have only the routes of the enclosing method itself.

- A place that only can name its template
- A name with a part from a getter or a property, because nothing shows which calls gave this part

These cases add no route.

- A call whose target Mago marks as `possible`, such as a call through an interface
- The default value of a parameter, for the method that declares it, because a route can give the argument. The calls that omit the argument count.
- A `_controller` that the router export does not give as a string, such as an array of a class and a method

### Suggestions of the answer

The answer has at most one suggestion for each reason. It names the first case in the order of the places and is the same on every page. The [form of the command](#suggested-commands) is that of `analyze`, with `--standalone` when the current command has it.

| Reason | Case | Command |
|---|---|---|
| `vendor_template` | A place is a vendor template that names the next template, and its own answer has a place or template that neither this answer shows nor the subject contains | `usages` with the vendor template |
| `method_without_route` | A place without `routes` lies in a method or function that has a visible call | `usages` with this method or function, whose first group is its calls |

### Limits of the answer

- A chain ends at a vendor template. The suggestion `vendor_template` leads further.
- Each place shows one chain, but its `routes` come from all chains of its group. `templates` has every direct use, and the query for one of its templates shows the chains through it.
- `loading_site` does not say that the code runs. The template of a mail, for example, is rendered when the mail is sent.
- Every existing name in a list of candidates counts, although Twig loads only the first one.
- A name with little known text, such as `*.html.twig`, is a `possible` use of many templates.
- When a method builds a name in several steps, each step that can name the template is a place.
- A method that only creates a closure counts as running it, so its routes can belong to a name that the closure gives to Twig later or never.
- The Twig function `source()` is a link like any other, although Twig does not render that text.
- A vendor template whose path leaves the project directory is no subject, and a place in it gets no suggestion.

## Cross-checks

For a fixture where a method dispatches an event and Console registers a handler, these independent lookups should agree.

| Lookup | Expected evidence |
|---|---|
| dependencies on the dispatching method | dispatches with the PHP call site and the event key |
| usages of the event | listened_by with the Console registration and priority, and the same dispatches |
| usages of the listener method | The same registration and dispatches, and only explicit PHP calls under calls, possibly none |

## Acceptance and experiment record

Use a small controlled Symfony fixture with a manually verified answer key, then run against a representative dev project. Keep fixture changes outside the target application.

| Check | Passing evidence |
|---|---|
| Architectural dependency directions | Automated checks enforce an independent graph core, isolated adapters depending inward on graph contracts, and direct Mago dependencies confined to the PHP and Twig adapters. The Twig adapter may use only `mago-database`, `mago-syntax-core` and `mago-twig-syntax` from Mago. |
| Service visibility | The same build includes ordinary and hidden service definitions without duplicate occurrences from overlapping exports. |
| Two calls to the same method | Both locations appear under `calls` in the usages. A first-class callable expression adds no invocation. |
| Interface, inherited and union calls | The declared target and possible implementations remain distinguishable. A dynamic selector with insufficient evidence stays unresolved. |
| Two services for one class, alias, nested reference and scalar matching an ID | Distinct service nodes, correct alias direction, exact injection path and no edge from the scalar |
| Subscriber, named event, anonymous closure and unrelated method named dispatch | Registration and priority match Console, anonymous closure retains its type without a named target, unrelated method creates no event edge |
| Missing or malformed Console output | Nonzero status, source identified, no fabricated empty success or leaked values |
| Empty, unknown and truncated lookups | Distinct outcomes and correct totals |
| Repeated runs with fixed inputs | Three cold invocations produce identical canonical results for each checked query. |
| Development container | Both queries run from the application root without installing a project extension. The local daemon starts on demand when a committed Git tree is readable. |

Record application size, vendor scope, service and listener counts, tool versions, CPU and memory limits, Symfony cache state, elapsed time by phase, total cold query time and peak RSS including child processes. Separate analysis and Console costs from graph traversal. Report precision, recall, candidate coverage, unresolved counts and missed fixtures by edge family. Document the first reproducible blocker if an acceptance check fails.

The outcome should identify which queries are useful, which evidence is missing and whether cold builds justify a long-lived process. Defer additional sources and agent comparisons until these observations are available.
