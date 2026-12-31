---
name: symgraph
description: >-
  Trace Symfony events, listeners, Messenger handlers, service wiring and PHP callers.
  Find listeners with symgraph dependencies event:KEY.
  Find event dispatch sites with symgraph references event:KEY.
  Find possible dispatch sites for a listener or handler with symgraph origins CALLABLE.
  Find the PHP code and routes that render a Twig template, also through including templates, with symgraph references template:NAME.
  Check edited code for route names that are not loaded and listeners of unconfigured workflows or never constructed event classes with symgraph analyze.
  Find entity properties and getters that reject a null their Doctrine mapping allows with symgraph analyze.
  Find PHP that certainly throws, such as a missing class, a missing argument or a method call on null, with symgraph analyze.
  Find deprecated PHP in application code and tests with symgraph analyze.
  Find Twig templates that nothing visible uses with symgraph analyze.
---

# SymGraph

### Which query answers the question?

- Run `symgraph <query> '<subject>'` from the trusted local Symfony application directory by default.
- Pass `--project DIR` to select the local Symfony application directory from elsewhere.
- Select the Symfony directory whether it is the Git repository root or a subdirectory.
- Use the default `php bin/console` when it can supply dev exports.
- Pass a quoted path of a PHP script or of an executable wrapper script with a shebang to `--console` as one argument, for example `--console "'bin/custom console'"`.
- Pass a trusted local or remote Console command prefix to `--console` as one argument, for example `--console 'docker exec container php /app/bin/console'`.
- Keep the PHP and Composer inputs available locally in the selected Symfony directory.
- Use matching project and Console options for queries, rebuild and daemon stop.
- Use the same project and Console options with `symgraph analyze`.
- PHP symbol → use its fully qualified name, including `::method` for a method.
- Service → use `service:<exact ID>`.
- Event → use `event:<exact default-dispatcher key>`.
- Messenger message → use `message:<exact case-sensitive key>`.
- Twig template → use `template:<loader name>` or `template:./<path from the project directory>`, only with `references`.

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
| Which code and routes lead to this Twig template? | `symgraph references 'template:<name>'` | Places outside project templates, through any chain of templates, and the direct uses in templates |

### How do I read the output?

- Every command prints text by default, with the totals in the first line.
- Each occurrence, finding, registration and diagnostic entry with a place is one line that starts with that place → filter the lines with `grep` by path, name or level.
- A place is `path:line`, or a Console command with a JSON pointer into its output.
- Occurrence line → `place: source relation target (declaration) [marks]; details; via wrapper at place`.
- Finding line → `place: level check/reason in source: subject or message; doubt=…; registration=…`.
- `template possibly unused` at the end of a finding line → the report also lists the template of this finding as unused.
- `[possible]`, `[unresolved]`, `[candidate]` and `[di_supported]` mark an uncertain or preferred target.
- `[other targets possible]` → the named target is resolved, and the same call can reach targets that the query leaves out. Run `symgraph dependencies` on the source to see them.
- Declaration of the subject, when the answer knows it → read it in the first line.
- `service:`, `event:` and `message:` names in the output → valid subjects for the next query, except an event with `on dispatcher`.
- Script needs a field such as a byte range → add `--json`, which prints one JSON object with every field.
- Line that starts with `hint:` → run the command at its end as it stands to go one step further, continue with the hint of the next answer, and stop when a subject repeats.
- Output cut with `head` → keep at least the lines before the first empty line.

### How do I trace an event from a listener?

1. Run `symgraph origins '<listener-callable>'`.
2. Match each dispatch target to a `registrations` entry by the exact event identity in its source.
3. Read the place of the line as the outer call site for each possible wrapper origin.
4. Read `via` for the wrapper method and inner Symfony dispatch.

- SymGraph can recover a key formed with built-in `implode` from positional strings passed through one wrapper, a local event object's constructor assignments and its simple getters.
- Possible origins do not establish runtime delivery.

### How do I trace a Messenger handler?

1. Run `symgraph references '<handler-callable>'` to find its `handled_by` registrations.
2. Run `symgraph origins '<handler-callable>'` to find direct and one-wrapper `dispatches_message` sites with a message type that matches the registration key and confirmed `bus`.
3. Run `symgraph dependencies 'message:<key>'` to find `routed_to` evidence for the sender service.

- Read `via` for the wrapper method and the place of the inner dispatch.
- Read `handler_service`, `priority`, `position` and optional `from_transport` as registration evidence.
- Read `transport` as the configured sender name on `routed_to`.
- A `routed_to` row sourced from a matching interface key supplies configured routing evidence for the queried message.
- Read `attribute_fallback` as a declaration subject to override by an explicit sender map.
- Read `stamps` and `sending` on the dispatch details or the individual wrapper path for visible stock stamp evidence.
- Treat a sender candidate's `configured_service` as conditional on the use of `messenger.senders_locator`.
- Match a known received transport to a registration's `from_transport` when that option is present.
- Verify runtime delivery separately.
- Inspect code and configuration separately for deeper wrapper paths, unresolved envelopes or stamps, and middleware.

### How do I find what renders a template?

- Run `symgraph references 'template:<name>'`.
- `loading_site` → every link of the chain gives the name to Symfony or Twig to load it. It does not prove that the code runs.
- `named` → the name is written in the code, and its load is not proved. Read where the code passes it.
- `possible` → a part of the name is unknown, or the place has a `reason` instead of a name. Read the code before claiming a use.
- `via` → the templates between the place and the subject, the last one naming the subject.
- `routes` → these routes can run the code of the place. They do not prove that each of them renders the template.
- Place without `routes` → do not claim that no route reaches it.
- Lines under `in project templates:` → every template that names the subject directly.
- `0 places` → do not claim that the template is unused. Search for its file name and for its path without the extension.

### Which class declares the method I asked about?

- A class name works for a non-private method that the class inherits from a parent class or a trait in project or vendor PHP.
- Method that an interface inherits, or that PHP itself declares → query the declaring interface or class, or search the text.
- The first line of the answer names another class → the method is declared there, and the answer covers every class that shares the declaration.
- Only calls on the class you asked about matter → check the receiver at each place.

### How do I find every use of a class?

- Run `symgraph references '<class>'` for the sites that name the class: injections, `new`, inheritance, trait use and constants.
- Run `symgraph callers '<class>::<method>'` for each public method, inherited ones included, because a call does not name the class.
- Search by text for tests and for reads and writes of public properties, because queries cover neither.

### How do I narrow callers by argument?

- Add `--arg INDEX=VALUE` to `callers` for each required positional string, counting from zero.
- Every filter must match the same call site exactly, including case.
- Only explicit positional arguments before the first named argument or unpack are indexed.
- Filtered `0 total` → no indexed site has all the required known strings.
- Dynamic values could affect the conclusion → inspect the relevant unfiltered callers.

### When do I run the checks?

- Edited PHP, Twig templates, routes, workflows or other Symfony configuration → run `symgraph analyze` before the project's own quality tools.
- `analyze` reads current files on every run.
- Next command is `symgraph analyze` → skip `symgraph rebuild`.
- Queries and hints after `analyze` answer from the data of the report.
- `analyze` takes no subject and no query options.
- The route check covers names passed in PHP to the Symfony URL generator, `generateUrl` and `redirectToRoute`.
- The route check covers names passed in Twig templates to the functions `path` and `url`.
- The workflow check covers application listeners registered for `workflow.*` events on every exported dispatcher.
- The event class check covers application listeners whose first parameter is an application class.
- The deprecation check covers deprecated symbols, functions and syntax in application PHP and in the Composer `autoload-dev` paths, such as tests.
- The entity nullability check covers application properties mapped with the Doctrine attributes `Column`, `ManyToOne` and `OneToOne`, and getters that only return them.
- The entity nullability check does not read XML, PHP or annotation mappings.
- The certain error check covers four shapes in application PHP: a constant of a missing class, a missing argument, a literal `null` argument and a method call on null.
- The certain error check reports only expressions that throw whenever they run. It does not check whether anything reaches them.
- The certain error check uses the `autoload-dev` paths only to remove findings.
- The template check covers project templates and follows their names from PHP, configuration and Console exports through the templates that these names reach.
- The template check counts a template that only the `autoload-dev` paths name as used.
- The other checks and all queries except `references 'template:<name>'` skip the `autoload-dev` paths.
- `analyze` checks PHP for the newest version that Mago knows by default, not for the project version.
- Another target PHP version → add `--php-version X.Y`.
- Other PHP type errors, missing templates and other Twig errors → use the project's own tools.

### How do I act on an analyze report?

- `confirmed` → treat the finding as an error.
- `confirmed` in the `routes` or `workflows` check → fix the name at the place of the finding or the configuration.
- `certain_errors/…` → read the message and fix the code at the place of the finding.
- `workflow_not_configured`, `workflow_place_not_configured` or `workflow_transition_not_configured` → compare the event key with the workflow configuration.
- `registration=` → the Console record of the listener.
- Finding whose place is a Console command → the listener has no usable PHP name.
- A `confirmed` finding contradicts other evidence → check it against the assumptions below.
- `possible` → read `doubt=` and search the code before acting on the finding.
- `event_class_not_constructed` → search for the named class, its descendants and dynamic `new` expressions, including in configuration, deserialization and vendor code.
- `event_class_not_constructed` and the search finds no construction → report the listener as probably unused.
- `property_rejects_null` → the mapping of the named property allows null and its native type rejects it.
- `getter_rejects_null` → the mapping and the named property allow null and the native return type of the getter after `in` rejects it.
- `property_rejects_null` or `getter_rejects_null` → find out whether the column can hold null, then correct either the mapping or the PHP type.
- `template_not_used` or `template_used_only_by_unused` → before acting on the finding, search for the file name of the template and for its path below the template root without the extension.
- Report or answer with a `hint:` line is passed on → remove a private `--console` value from its command first.
- `template_used_only_by_unused` → `subject` is another unused template that names or can name this one. Follow it to the finding of that template until the reason is `template_not_used` or a template repeats.
- Template repeats while you follow `subject` → the shown chain is a cycle, and other unused templates can name its members too.
- `template possibly unused` → decide whether the template is used before fixing the finding.
- `template_name_dynamic`, `vendor_template_overridden` or `component_template` in `undecided` → run `symgraph analyze --diagnostics` and read the code at the place of the entry before calling the template at the end of the entry used or unused.
- `deprecated` → the code works now and must change in a later PHP migration.
- `deprecated` in code that you wrote or changed → replace the deprecated use.
- `deprecated` elsewhere → leave the code and mention the finding.
- `deprecated` → read the message for the deprecated symbol.
- `event_class_unknown` in `undecided` → the first listener parameter has no single class type. This includes listeners without parameters.
- `mapping_nullable_unknown` in `undecided` → the mapping has an argument that Mago cannot read. Read the attribute at the listed site.
- `class_declaration_unread` in `undecided` → unread PHP can declare a class that decides. Read the listed site and search for the class and its descendants.
- `property_hook` in `undecided` → a property hook can replace null. Read the hook.
- Check line says `unavailable` → report that the check did not run and use `--diagnostics` to read the reason.
- Check line says `complete` → the configuration was read.
- Check line says `complete` and lists `undecided` entries → the check did not cover those entries.
- `undecided` → count of references, registrations, mapped properties, expressions, templates or inputs that the check could not decide or read. They are not findings.
- `php_parse_error` or `twig_syntax_error` in `undecided` → fix the unfinished file and run `analyze` again.
- `twig_export_unavailable` in `undecided` → report that no Twig template was checked.
- `template_name_unknown` in `undecided` → a call or tag loads a template with an unknown name. It leaves no template undecided.
- Reason for `twig_export_unavailable` → read `twig unavailable` in the output of `symgraph analyze --diagnostics`.
- No `deprecations` finding → do not claim that the code has no deprecated use. Mago misses calls whose target it cannot infer and some PHP deprecations.
- No `templates` finding → do not claim that every template is used. A string that equals a template name counts as a use.
- No `certain_errors` finding → do not claim that the code has no PHP error.
- A claim that no broken links exist depends on undecided entries → run `symgraph analyze --diagnostics` and inspect the listed sites.
- Exit status zero → a report was produced, with or without findings.
- Number of findings → read the first line.
- Nonzero exit status → no report was produced.
- Reason for a nonzero exit status → read stderr.
- Stderr says that a Console command failed or wrote no usable JSON → run the project's Console command with the arguments that stderr names, and print only its stderr and the first lines of its stdout, because the full export can contain secrets.

### What does analyze assume?

- Console reads the same working copy as the local PHP files, in the dev environment.
- `debug:router` describes the router that every checked call uses.
- The route listing names every alias. Known exception: Symfony omits an alias of an alias.
- The string that Mago infers for a route name is the name used at runtime.
- Twig `path` and `url` are the stock functions.
- FrameworkBundle configuration registers every workflow, and only the Workflow component dispatches `workflow.*` events.
- The default listener export describes the application's `event_dispatcher`.
- The Composer autoload paths and the PHP stubs of Mago declare every class that application code uses.
- The full list is under "Analyze assumptions" in `docs/prototype.md` of the SymGraph repository.

### Which snapshot should I query?

- `analyze` and `rebuild` read the current files into a snapshot, and later queries answer from it. The first query builds one when none exists.
- Code edited after that is not in the answers until a commit, after which the next query builds again from the current files.
- Answers have to include the edits earlier → run `symgraph analyze` or `symgraph rebuild` again.
- `--standalone` reads the current files for one query and keeps the snapshot.
- An answer from the snapshot names the number of changed files when Git shows any. Changes in files that Git ignores, such as `vendor`, and in the container are not counted.
- After 15 minutes without a command the snapshot ends, and the next query builds again.
- Without a readable Git tree, every query and `analyze` read the current files.
- Without a usable daemon, `analyze` still reports and leaves no snapshot, and queries need `--standalone`.

### What does the result establish?

- Follow relevant direct edges by querying the next subject.
- Occurrence with a PHP place → report its `path:line` for the indexed call, reference or dispatch site.
- Target followed by a `path:line` in parentheses → report it for the symbol declaration.
- Wrapper path after `via` → report its `path:line` for the inner Symfony dispatch.
- PHP locator `start` and `end` in `--json` → use as zero-based byte offsets for the half-open source range.
- Console place → use the command and JSON pointer as evidence of dev configuration.
- `created_by` → read the factory service or PHP callable target and the exported names in `factory_class`, `factory_method` and `factory_function`.
- `configured_call` → read `position` and any `method` as evidence of a configured method call.
- `listened_by` with `callable_type=closure` → report a closure registration even when its callable identity is unavailable.
- Listener registration → verify dispatch and delivery separately before claiming the listener runs.
- Listener registration for an inherited method → use the registered callable identity and its declaration location when available.
- Target without a mark → treat the relationship as established within its source.
- `[possible]` → check the candidate against the call site before claiming runtime use.
- `[di_supported]` → prioritize this candidate when tracing the implementation supported by dev constructor wiring.
- Keep other possible implementations in consideration even in the dev container.
- `[unresolved]` → inspect the site for a target the graph could not identify.
- Matches with `incomplete sources` → report the indexed matches with their resolution and scope.
- A claim of absence or exhaustive coverage depends on a source in `incomplete sources` → verify that source before making the claim.
- `0 total` → report no indexed matches within the query scope.
- `--offset N is past the last occurrence` → the requested offset is at or beyond the end of the matches.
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

- The total in the first line counts matching occurrences across all pages.
- `--offset` defaults to 0.
- `--limit` defaults to 50 occurrences.
- Keep the snapshot stable across pages.
- `next page: --offset N` and more matches needed → repeat the query with that option.
- Snapshot changed → restart pagination at offset zero.
