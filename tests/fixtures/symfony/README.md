# Symfony acceptance fixture

Run Composer and the acceptance check from the SymGraph repository root.

```sh
composer --working-dir=tests/fixtures/symfony install --no-interaction
cargo build
python3 tests/fixture_acceptance.py target/debug/symgraph
```

The fixture pins Symfony FrameworkBundle, Console, Messenger and Workflow to 8.2.2, and TwigBundle to 8.2.1, its latest 8.2 release. `composer.lock` pins the transitive dependencies, so that every run uses the same packages. Run `composer update` in the fixture to change them. The fixture was booted with PHP 8.5.4. It has its own Composer dependencies and Symfony cache.

## PHP answer key

| Query or site | Expected evidence |
| --- | --- |
| `usages Fixture\Store::save` | Two `calls` in `Processor::process` at `src/Processor.php:13` and `src/Processor.php:14`. The following first-class callable expression contributes no invocation and appears under `references`. |
| `dependencies Fixture\Processor::process` | The dispatcher contract call emits `fixture.named`. The call to `Processor::dispatch` contributes only a PHP call. |
| `dependencies Fixture\Processor::processByClass` | The event argument identifies `Fixture\Event` when the event name is omitted. |
| `$contract->run()` in `probe` | Declared target `Operation::run`. Implementations must be distinguished from the declaration where justified. |
| `$inherited->run()` in `probe` | The inherited declaration is `Base::run`. `Inherited` introduces no override. |
| `$union->run()` in `probe` | One occurrence with `Base::run` and `Alternate::run` as possible targets. |
| `$union->$selector()` in `probe` | One unresolved call. |
| `$box->get()->run()` in `probe` | The PHPDoc template carries `Inherited` through `Box::get`. Its `run` method is inherited from `Base`. |
| `helper()` and `Listener::getSubscribedEvents()` in `probe` | A direct function invocation and a static method invocation. |
| `usages Fixture\Listener::onEvent` | Two registrations and six dispatches. The method has no `calls`. |
| Direct and immediate local calls in `WiredOperation::invoke` | Both sites retain `Operation::run`, `Base::run` and `Alternate::run`. Only the inherited implementation `Base::run` has `di_supported: true`. |
| Calls in `ConflictingOperation::invoke`, `ConfiguredOperation::invoke` and `InlineOperation::invoke` | A conflicting binding, a configured method call and a nested inline consumer each prevent DI support. |
| `WiredDispatch::direct` | Both dispatchers emit `fixture.named`. The default is reached through a configured alias. The separate dispatcher is copied from the second constructor parameter into an explicitly declared private readonly property. The container also supplies the string `'42'` and the integer `10`. Both match their parameter types, so the separate dispatcher keeps its identity. The usages of the event select the default. The usages of the listener include both dispatchers. The separate dispatcher's `fixture.separate` appears in callable dependencies. |
| `WiredDispatch::throughWrapper` | The wrapper call and event construction both use named arguments. The wrapper emits through both dispatchers. The usages of the event include the default path. The usages of the listener include both paths. Callable dependencies contain its PHP call to the wrapper. |
| `ConflictingDispatch::dispatch` | The visible and hidden consumer bindings agree on concrete class and disagree on terminal ID. The dispatch stays possible with no dispatcher ID. |

## Messenger answer key

| Query | Expected evidence |
| --- | --- |
| `usages message:Fixture\Job`, `dispatches_message` | Direct dispatches from `Publisher::command` on `command.bus` and `Publisher::query` on `query.bus`, plus one occurrence with two received paths from `Publisher::throughCommand` through `Publisher::dispatchCommand` on `command.bus`. The query-bus dispatch overrides sending with `override_only`, which resolves to `messenger.transport.override_only` when the stock locator is used. |
| `usages message:Fixture\Job`, `handled_by` and `routed_to` | Two registered handlers and a sender route to `messenger.transport.async` inherited from the configured `Fixture\JobMessage` interface. |
| `usages message:Fixture\JobMessage`, `dispatches_message` | The same three dispatch occurrences through the implemented interface. |
| `usages Fixture\JobHandler::run` | The registration, the positional dispatch and the wrapper path received from `async` on `command.bus`. The explicit tag in `config/services.php` sets priority 7 and `from_transport: async`. The path received from `override_only` stays visible in the usages of the message. |
| `usages Fixture\AutoHandler::__invoke` | The registration and the named dispatch on `query.bus`. The attribute in `src/AutoHandler.php` selects the bus. |
| `calls` in the usages of either handler | Zero direct invocations. |

## Console callable answer key

Run these queries from the fixture root with the built executable on `PATH`.

| Query | Expected evidence |
| --- | --- |
| `symgraph usages 'event:fixture.named'` | Two registrations and four dispatches. The anonymous listener at priority -3 has `details.callable_type` set to `closure`, an empty target list and `resolution` set to `unresolved`. |
| `symgraph dependencies 'service:cache.system'` | A `created_by` target of `Symfony\Component\Cache\Adapter\AbstractAdapter::createSystemCache` with the exported class and method in `details`. |
| `symgraph dependencies 'service:messenger.transport.native_php_serializer'` | A `created_by` target of kind `function` named `current`. |
| `symgraph dependencies 'service:.fixture.configured_second'` | A `configured_call` for `Fixture\ConfiguredOperation::configure` at position 0 in the hidden export. |
| `symgraph usages 'Fixture\ConfiguredOperation::configure'` | The same configuration occurrence, with the Console pointer `/definitions/.fixture.configured_second/calls/0`. |
| `calls` in the same answer | Only direct PHP invocations qualify. The configured call contributes none. |

The fixture registers the anonymous closure at [bin/console:15](bin/console#L15). The Console export identifies its type and priority but supplies no PHP location. A configured method can have a PHP declaration location even though its registration comes from Console.

## Analyze answer key

`symgraph analyze` reports 20 findings. Two are in `Fixture\Links::broken`, two are route names in Twig templates, five are workflow listeners, two are listeners of an event class that is never constructed and nine are unused templates. The names in `Links::known` cover a route, an alias, a localized route, an explicit locale suffix and a localized alias. All five generate a URL in the fixture.

| Site in `Links::broken` | Expected evidence |
| --- | --- |
| `redirectToRoute('fixture.missing')` | A `confirmed` finding `route_not_loaded`. |
| `generate('fixture.plain')` | A `confirmed` finding `route_not_loaded`. The route `fixture.plain.en` has no canonical name. |
| `generate($name)` | One undecided reference with reason `route_name_unknown`. |

The routes are defined in [config/routes.php](config/routes.php).

| Site in `templates` | Expected evidence |
| --- | --- |
| `path('fixture.gone')` in `links.html.twig` | A `confirmed` finding `route_not_loaded` at line 6, marked with `template_possibly_unused`, because nothing names the template. |
| `url('fixture.shared')` in `shared/menu.html.twig` | One `confirmed` finding `route_not_loaded` at line 1. The loader reads the file through the default root and the `@shared` root. The finding has no mark, because a used page includes the template. |
| `path(route)` in `links.html.twig` | One undecided reference with reason `route_name_unknown`. |
| The other names in `links.html.twig` | Three loaded names, one of them in an interpolated string. The names in a comment, text, a `verbatim` block, a string and an attribute call are not references. |

The workflows `article` and `order.return` are configured in [config/services.php](config/services.php). The fixture defines a placeholder service `debug.stopwatch`, so that Symfony decorates both workflows as it does in a dev application with the Stopwatch component.

| Workflow listener | Expected evidence |
| --- | --- |
| `workflow.article.enter.archived` | A `confirmed` finding `workflow_place_not_configured`. |
| `workflow.order.return.guard.reopen` | A `confirmed` finding `workflow_transition_not_configured`. The workflow name contains a dot. |
| `workflow.invoice.completed` | A `confirmed` finding `workflow_not_configured` at the inherited method `BaseWorkflowListener::onInherited`. |
| `workflow.invoice.leave` | A `confirmed` finding `workflow_not_configured` that names the dispatcher `fixture.separate_dispatcher`. |
| `workflow.invoice.entered` | A `confirmed` finding `workflow_not_configured` for the anonymous closure in [bin/console](bin/console), with only the Console locator. |
| `workflow.article.changed` | One undecided registration with reason `workflow_event_type_unknown`. |
| The other three keys of `WorkflowListener` | Supported keys, one of them generic and one with a dotted transition name. |

| Listener in `EventClassListener` | Expected evidence |
| --- | --- |
| `onDropped` on `fixture.dropped` and on the class name of `DroppedEvent` | Two `possible` findings `event_class_not_constructed`, one per registration. No code constructs `DroppedEvent`. |
| `onSent` on `fixture.sent` | No finding. The code constructs `ResentEvent`, a descendant of the parameter type `SentEvent`. |

The other ten registrations of fixture methods declare no parameter. They are undecided with reason `event_class_unknown`.

The check `templates` covers the 21 files in [templates](templates). The names in PHP are in [src/Pages.php](src/Pages.php), and the loader paths and the form theme are in [config/services.php](config/services.php). Nine templates are `possible` findings, eight are used and four are undecided.

| Template | Expected evidence |
| --- | --- |
| `archive/list.html.twig`, `archive/row.html.twig` | A chain of two unused templates. The first is `template_not_used`. The second is `template_used_only_by_unused` with the first as `subject`. |
| `cycle/first.html.twig`, `cycle/second.html.twig` | Each names only the other. Both are `template_used_only_by_unused`. |
| `commented.html.twig` | `template_not_used`. Only a PHP comment and a Twig comment name it. |
| `pages/home.html.twig`, `pages/about.html.twig` | Used. `Pages::show` composes both names from the values that its calls pass. |
| `pages/contact.html.twig`, `pages/address.html.twig` | Used. `Pages::contact` renders the first, which includes the second. |
| `pages/closed.html.twig` | Undecided with reason `template_name_dynamic` at the name in `Pages::show`. No visible call passes `closed`, but a call that is not visible can. |
| `grid/price.html.twig` | Used. `Pages::grid` passes the name to a setter that is unrelated to Twig. |
| `form/theme.html.twig` | Used. Only the configuration of TwigBundle names it. |
| `mail/order.html.twig`, `mail/refund-short.html.twig` | Undecided with reason `template_name_dynamic` at the last `.=` in `Pages::mail`. The known start `mail/` leaves every other template unaffected. |
| `email/default/notification/body.txt.twig` | Undecided with reason `vendor_template_overridden`. The loader opens it before the template of the Twig bridge with the same name. |
| `shared/banner.html.twig` | Used. `@shared/banner.html.twig` opens the file in the first root of the namespace. |
| `theme/banner.html.twig` | `template_not_used`. It lies in the second root, so the name `@shared/banner.html.twig` does not open it. |
| `shared/menu.html.twig` | Used by `pages/home.html.twig`. |
| `letters/any.html.twig` | `template_not_used`. It includes `kind ~ '.txt.twig'`. |
| `letters/note.txt.twig` | `template_used_only_by_unused`. The name with only a suffix stands in an unused template, so it leaves nothing undecided. |
| `links.html.twig` | `template_not_used`. |

`{{ include(widget) }}` in `pages/home.html.twig` is one undecided entry with reason `template_name_unknown` and without a template.

## Template uses answer key

`symgraph usages 'template:<name>'` reads the same templates. Every answer has one undecided entry `template_name_unknown`, from `{{ include(widget) }}`.

| Template | Expected evidence |
| --- | --- |
| `pages/contact.html.twig` | A `loading_site` in `Pages::contact` with the route `fixture.pages.contact`. The composed name in `Pages::show` is a `possible` place. |
| `pages/address.html.twig` | The same places. The first one goes through `pages/contact.html.twig`, which is also the only use in project templates. |
| `pages/home.html.twig` | A `loading_site` in `Pages::show` with the route `fixture.pages.home` of the method that passes `home`. The route `fixture.pages.about` passes another name and is absent. |
| `shared/menu.html.twig` | The place of `pages/home.html.twig`, through that template. The loader names `shared/menu.html.twig` and `@shared/menu.html.twig` and the path give the same answer. |
| `grid/price.html.twig` | A `named` place in `Pages::grid`. |
| `mail/order.html.twig` | Three `possible` places in `Pages::mail`, one for each step that builds the name. |
| `cycle/first.html.twig` | No place. The use in `cycle/second.html.twig` is marked as possibly unused. |

`analyze` lists `email/default/notification/body.txt.twig` as undecided with the reason `vendor_template_overridden`, and `mail/order.html.twig`, `mail/refund-short.html.twig` and `pages/closed.html.twig` with the reason `template_name_dynamic`.

## Framework answer key

The table records fixture wiring and what survives the prescribed commands on Symfony 8.2.2. Source locators use JSON Pointers rooted at each command's JSON document.

| Fixture wiring | Export evidence |
| --- | --- |
| `.fixture.store` and `.fixture.store.second` each bind to `Fixture\Store` | Separate bindings under `/definitions`. |
| `.fixture.store.alias` aliases `.fixture.store` | `/aliases/.fixture.store.alias` names the target. |
| `.fixture.processor` takes a nested reference to `.fixture.store` | Typed service reference at `/definitions/.fixture.processor/arguments/0/nested/store`. |
| `fixture.factory_product` is configured with `.fixture.store::create` | The ordinary export names `.fixture.store` at `/definitions/fixture.factory_product/factory_service` and gives `create` as the factory method. The product has one outgoing `created_by` occurrence and the factory has the same incoming occurrence. |
| The nested argument of `.fixture.processor` includes a scalar equal to `.fixture.store.second` | The scalar contributes zero injection edges. |
| `fixture.visible_store` also binds to `Fixture\Store` | The ordinary export includes this binding. The `--show-hidden` export selects only dot-prefixed IDs. |
| `fixture.listener` subscribes `Fixture\Listener::onEvent` to `fixture.named` | `/fixture.named/0` gives class, method and priority 11. The export supplies no subscriber origin. The ordinary container export also binds the service ID to `Fixture\Listener`. |
| `fixture.separate_listener` registers the same method for `fixture.named` on the separate dispatcher. | Its listener export gives priority 37. The registration source and the matching direct and wrapper targets carry `dispatcher: fixture.separate_dispatcher`. |
| The fixture registers an anonymous closure on the default dispatcher for `fixture.named` | `/fixture.named/1` gives priority -3 and closure type. No callable identity is available. |

The ordinary dev export maps `debug:event-dispatcher` to the stock FrameworkBundle command through `console.command_loader`. The command's first argument points to a hidden service locator whose `event_dispatcher` entry points to the default dispatcher. The definition exports its listener method calls as `addListener`. SymGraph explicitly selects `--dispatcher=event_dispatcher` when this wiring is visible. The acceptance check uses a `console.command` listener to change the option default to the separate dispatcher and verifies that SymGraph still exports the default dispatcher’s listeners. SymGraph also runs one listener export for the separate dispatcher through its locator key. This evidence assumes standard Console command selection and lazy wrapper wiring. It covers the observed dev container. Manual construction and runtime changes can route dispatch elsewhere.

The ordinary, hidden and listener exports were inspected directly. The fixture stores no captured Console payloads.

The acceptance check links the dispatch, the usages of the event and the usages of the listener. Its failure cases use a temporary Console launcher to exercise each source, including the additional dispatcher export, with invalid JSON, unsupported JSON shape or a nonzero status. The synthetic marker must stay out of results and diagnostics.

The daemon scenarios require Linux with `/proc`, PHP, and permission to bind
local Unix sockets. The temporary projects use synthetic Console exports or a
copy of this fixture, and a fixture executable on `PATH` that answers `git rev-parse --verify HEAD^{tree}`.
Each project daemon is stopped during cleanup. Compatibility tests use a temporary
executable copy with a different embedded build ID and a Unix socket fixture that
reports a different protocol version.

To run only the daemon scenarios against a built binary, use:

```sh
python3 tests/fixture_acceptance.py target/debug/symgraph DaemonAcceptance
```
