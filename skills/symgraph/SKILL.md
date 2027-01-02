---
name: symgraph
description: >-
  Trace Symfony events, listeners, Messenger handlers, service wiring and PHP callers.
  Find everything that uses a PHP method, class, service, event, message or Twig template with symgraph usages SUBJECT.
  Find the callers of a method, the listeners and dispatch sites of an event, the handlers and dispatch sites of a message, and the dispatch sites that reach a listener or handler with symgraph usages.
  Find the PHP code and routes that render a Twig template, also through including templates, with symgraph usages template:NAME.
  Find everything that a PHP method, class or service uses with symgraph dependencies SUBJECT.
  Check edited code for route names that are not loaded and listeners of unconfigured workflows or never constructed event classes with symgraph analyze.
  Find entity properties and getters that reject a null their Doctrine mapping allows with symgraph analyze.
  Find PHP that certainly throws, such as a missing class, a missing argument or a method call on null, with symgraph analyze.
  Find deprecated PHP in application code and tests with symgraph analyze.
  Find Twig templates that nothing visible uses with symgraph analyze.
  Compare the latest saved analyses and check coverage changes with symgraph history --diff.
---

# SymGraph

### Which query answers the question?

| Question | Command |
| --- | --- |
| Where is this PHP function or method called or used? | `symgraph usages '<callable>'` |
| Which calls pass this string? | `symgraph usages '<callable>' --arg INDEX=VALUE` |
| What does this callable call or dispatch? | `symgraph dependencies '<callable>'` |
| Which code names, extends or implements this class, and which services have it? | `symgraph usages '<class>'` |
| Which services inject, alias or use this service as a factory? | `symgraph usages 'service:<id>'` |
| Which class, alias target, injected services, factory or configured method does this service use? | `symgraph dependencies 'service:<id>'` |
| Which listeners react to this event, and where is it dispatched? | `symgraph usages 'event:<key>'` |
| Which events does this listener receive, and where are they dispatched? | `symgraph usages '<listener-callable>'` |
| Which handlers and senders does this Messenger message have, and where is it dispatched? | `symgraph usages 'message:<key>'` |
| Which messages does this handler receive, and where are they dispatched? | `symgraph usages '<handler-callable>'` |
| Which code and routes render this Twig template? | `symgraph usages 'template:<name>'` |
| Is the code that I edited still linked correctly? | `symgraph analyze` |
| What changed since the previous saved analysis? | `symgraph history --diff` |

- PHP symbol → use its fully qualified name, with `::method` for a method and `::__invoke` for an invokable class.
- Service → use `service:<exact ID>`.
- Event → use `event:<exact key>` of the default dispatcher.
- Messenger message → use `message:<exact case-sensitive key>`.
- Twig template → use `template:<loader name>` or `template:./<path from the project directory>`.

### How do I select the application?

- Run the command in the Symfony application directory, or pass it with `--project DIR`. It can be the Git repository root or a subdirectory.
- An explicit `--console` overrides the command saved for the selected worktree.
- Use `--no-config` to skip saved settings for one run.
- SymGraph uses `php bin/console` when neither an explicit command nor an applicable saved command supplies the selection.
- Console runs in the dev environment.
- Another Console → pass a trusted script path or command prefix to `--console` as one argument, for example `--console 'docker exec container php /app/bin/console'` or `--console "'bin/custom console'"`.
- Verify that Console reads the selected working tree, including when a shared container may still use the main checkout.
- The PHP files and the Composer dependencies are read from the local directory.
- Add `--save-config` with an explicit trusted `--console` to save it after the command succeeds.
- Use the same effective project and Console selection for queries, `analyze`, `rebuild` and `daemon stop`.

### How do I read the output?

- The first line has the total and the count of each relation. The lines before the first empty line name the next page and the incomplete sources.
- Occurrence line → `place: source relation target (declaration) [marks]; details; via wrapper at place`. The lines are grouped by relation, calls and registrations first.
- Finding line → `place: level check/reason in source: subject or message; doubt=…; registration=…`.
- A place is `path:line`, with the line counted from the start of that file, or a Console command with a JSON pointer into its output.
- Each record is one line that starts with its place → filter the lines with `grep` by path, name, relation or level.
- `service:`, `event:` and `message:` names in the output → valid subjects for the next query, except an event with `on dispatcher`.
- Target without a mark → the relationship is established within its source.
- `[possible]` or `[candidate]` → check the candidate against the site. Other implementations stay possible too.
- `[di_supported]` → start with this candidate, because the constructor wiring of the dev container supports it. Setters, configurators and clones can still replace the object.
- `[unresolved]` → read the site for a target that the graph could not identify.
- `[other targets possible]` → the named target is resolved, and the same call can reach others. `symgraph dependencies` on the source shows them.
- Line that starts with `hint:` → run the command at its end as it stands to go one step further. The chain ends when a subject repeats.
- Before replaying a hint that depends on saved settings, verify that those settings still select the same Console command.
- Hint is passed on to others → remove a private `--console` value from its command first.
- Script needs a field such as a byte range → add `--json`. `start` and `end` are zero-based byte offsets of a half-open range.

### What if SymGraph reports an available update?

- When SymGraph reports an available update, continue the task without interruption.
- When SymGraph reports an available update, end the final response for that task with one brief notice naming the available version and the command `symgraph update`.
- Install a SymGraph update only with explicit user approval.

### What can be missing from an answer?

- `incomplete sources` names each source with the relations that can miss matches, for example `php (calls, dispatches)`.
- Relation that is not named there → no known gap from this source.
- `any relation` → the source can miss matches of all its relations.
- Conclusion depends on the absence or the full list of a named relation → search the text for it. `--diagnostics` helps to find a gap, but shows at most 50 gaps of each source.
- `0 total` → no indexed match. A relation under `incomplete sources` can still have some.
- Reads and writes of properties are in no answer → search the text for them.
- Code under Composer `autoload-dev`, such as tests, is only in the uses of a template → search the text for other uses there.
- `usages '<class>'` has the sites that name the class. A call names only the method → run `symgraph usages '<class>::<method>'` for each public method, inherited ones included.
- Unknown subject error → check the namespace, the prefix and the spelling.

### Which class declares the method I asked about?

- A class name works for a non-private method that the class inherits from a parent class or a trait in project or vendor PHP.
- Method that an interface inherits, or that PHP itself declares → query the declaring interface or class, or search the text.
- Calls name the declaring method, so the answer covers the calls through every class that shares the declaration → check the receiver at each place when only one class matters.

### How do I read events and messages?

- Dispatches under a listener or handler are those of the events or messages in its `listened_by` or `handled_by` lines.
- Place of a dispatch with `via` → the outer call. `via` names the wrapper method and the place of the inner dispatch.
- Dispatch paths through more than one wrapper, unknown keys and middleware are not followed → search the code for them.
- A registration, a route and a dispatch are static evidence. None of them proves that the event or message is delivered.
- Listener with `callable_type=closure` → a registered closure without a name.
- `position` and `priority` → the order in which Symfony calls the listeners or handlers.
- `transport` on `routed_to` → the configured sender name. With `attribute_fallback`, an explicit sender map overrides it.
- `from_transport` on `handled_by` → the handler receives only messages from this transport. A dispatch whose transport is not known stays in the answer, because the handler can receive it.
- `stamps` and `sending` on a dispatch → visible stamps that change the senders. A `configured_service` there applies only with `messenger.senders_locator`.

### How do I read the uses of a template?

- `loading_site` → every link of the chain gives the name to Symfony or Twig to load it. It does not prove that the code runs.
- `named` → the name is written in the code, and its load is not proved. Read where the code passes it.
- `possible` → a part of the name is unknown, or the place has a `reason` instead of a name. Read the code to decide.
- `via` → the templates between the place and the subject, the last one naming the subject.
- `routes` → these routes can run the code of the place. They do not prove that each of them renders the template.
- Place without `routes` → a route can still reach it, for example through a call on an interface.
- `0 places` → the template can still be used through a name that is not visible. Search for its file name and for its path without the extension.

### How do I narrow calls by argument?

- Add `--arg INDEX=VALUE` for each required positional string, counting from zero. The answer then has only calls.
- Every filter must match the same call exactly, including case.
- The filter reads the positional arguments before the first named or unpacked one, when Mago knows their string.
- Call without a known string at a required position → not counted, so filtered `0 total` can miss it. Read the unfiltered calls.

### When do I run the checks?

- Edited PHP, Twig templates, routes, workflows or other Symfony configuration → run `symgraph analyze` before the project's own quality tools. It reads the current files.
- The entity nullability check reads Doctrine attributes, and no XML, PHP or annotation mappings.
- The certain error check covers four shapes in application PHP: a constant of a missing class, a missing argument, a literal `null` argument and a method call on null.
- The template check counts a template that only the `autoload-dev` paths name as used.
- The deprecation check covers the `autoload-dev` paths too. The other checks skip them.
- `analyze` checks PHP for the newest version that Mago knows by default, not for the project version.
- Another target PHP version → add `--php-version X.Y` for this analysis and its snapshot.
- Other PHP type errors, missing templates and other Twig errors → use the project's own tools.

### How do I compare analyses?

- After a new analysis, run `symgraph history --diff` to compare the latest two saved runs for the current Console selection.
- Run `symgraph history` for run IDs.
- Run `symgraph history ID` to read a saved report.
- Run `symgraph history TO FROM` to compare run FROM to run TO.
- Review changes in coverage and inconclusive findings before claiming a finding disappeared or appeared.
- Check the PHP target and SymGraph version for each run.
- History works after the daemon stops.
- A saved hint runs against the snapshot or files available when replayed.
- Check the effective Console selection before replaying a saved hint.
- Keep saved reports private when they contain application paths or explicit Console commands.

### How do I act on an analyze report?

- `confirmed` → treat the finding as an error.
- `confirmed` in the `routes` or `workflows` check → fix the name at the place of the finding or the configuration.
- `workflow_not_configured`, `workflow_place_not_configured` or `workflow_transition_not_configured` → compare the event key with the workflow configuration.
- Finding whose place is a Console command → the listener has no usable PHP name.
- A `confirmed` finding contradicts other evidence → check it against the assumptions below.
- `possible` → read `doubt=` and search the code before acting on the finding.
- `route_not_loaded` with `doubt=route_method_may_be_overridden` → read the overriding `generate()`, `generateUrl()` or `redirectToRoute()` in the own router or in a descendant of the receiver's class, and find out whether it accepts the name.
- `event_class_not_constructed` → search for the named class, its descendants and dynamic `new` expressions, including in configuration, deserialization and vendor code.
- `event_class_not_constructed` and the search finds no construction → report the listener as probably unused.
- `property_rejects_null` or `getter_rejects_null` → the mapping allows a null that the native type of the property or getter rejects. Find out whether the column can hold null, then correct either the mapping or the PHP type.
- `template_not_used` or `template_used_only_by_unused` → before acting on the finding, search for the file name of the template and for its path below the template root without the extension.
- `template_used_only_by_unused` → `subject` is another unused template that names or can name this one. Follow it to the finding of that template until the reason is `template_not_used` or a template repeats.
- Template repeats while you follow `subject` → the shown chain is a cycle, and other unused templates can name its members too.
- `template possibly unused` → decide whether the template is used before fixing the finding.
- Line `place: undecided templates/reason: template` after the findings → the check could not decide whether the template is used.
- `template_name_dynamic` in such a line → the code at the place builds a name that can match. The values of its unknown part decide.
- `vendor_template_overridden` in such a line → the place is the vendor template that this template replaces. `symgraph usages 'template:./<template>'` shows the code that can load it.
- `component_template` in such a line → the template can belong to a Twig component. A search for the name of the component in templates and PHP can decide.
- `deprecated` in code that you wrote or changed → replace the deprecated use.
- `deprecated` elsewhere → leave the code and mention the finding.
- `event_class_unknown` in `undecided` → the first listener parameter has no single class type. This includes listeners without parameters.
- `mapping_nullable_unknown` in `undecided` → the mapping has an argument that Mago cannot read. Read the attribute at the listed site.
- `class_declaration_unread` in `undecided` → unread PHP can declare a class that decides. Read the listed site and search for the class and its descendants.
- `property_hook` in `undecided` → a property hook can replace null. Read the hook.
- Check line says `unavailable` → the check did not run. Report it with the reason on the next line.
- Check line says `complete` and lists `undecided` entries → the check did not cover those entries.
- `undecided` → count of references, registrations, mapped properties, expressions, templates or inputs that the check could not decide or read. They are not findings.
- `php_parse_error` or `twig_syntax_error` in `undecided` → fix the unfinished file and run `analyze` again.
- `twig_export_unavailable` in `undecided` → report that no Twig template was checked. The line `templates unavailable` has the reason.
- `template_name_unknown` in `undecided` → a call or tag loads a template with an unknown name. It leaves no template undecided.
- No `deprecations` finding → the code can still have a deprecated use. Mago misses calls whose target it cannot infer and some PHP deprecations.
- No `templates` finding → a template can still be unused. A string that equals a template name counts as a use.
- No `certain_errors` finding → the code can still have PHP errors. The check knows only its four shapes.
- A claim that no broken links exist depends on undecided entries → run `symgraph analyze --diagnostics` and inspect the listed sites.
- Output says that a Console command failed or wrote no usable JSON → run the project's Console command with the arguments that it names, and print only its stderr and the first lines of its stdout, because the full export can contain secrets.

### What does analyze assume?

- Console reads the same working copy as the local PHP files, in the dev environment.
- `debug:router` describes the router that every checked call uses. An own router can accept other names, and then the finding is `possible`.
- The route listing names every alias. Known exception: Symfony omits an alias of an alias.
- The string that Mago infers for a route name is the name used at runtime.
- Twig `path` and `url` are the stock functions.
- FrameworkBundle configuration registers every workflow, and only the Workflow component dispatches `workflow.*` events.
- The default listener export describes the application's `event_dispatcher`.
- The Composer autoload paths and the PHP stubs of Mago declare every class that application code uses.
- The full list is under "Analyze assumptions" in `docs/prototype.md` of the SymGraph repository.

### Which snapshot should I query?

- `analyze` and `rebuild` read the current files into a snapshot.
- Later daemon-backed queries can reuse the snapshot while the effective project and Console selection stays the same.
- The first daemon-backed query builds a snapshot when none exists for its selection.
- Code edited after that is not in the answers until a commit, after which the next query builds again from the current files.
- Answers have to include the edits earlier → run `symgraph analyze` or `symgraph rebuild` again.
- A new snapshot between two pages can change the list, so the pages start again at offset 0.
- `--standalone` reads the current files for one query and keeps the snapshot.
- An answer from the snapshot names the number of changed files when Git shows any. Changes in files that Git ignores, such as `vendor`, and in the container are not counted.
- After 15 minutes without a command the snapshot ends, and the next query builds again.
- Without a readable Git tree, every query and `analyze` read the current files.
- Without a usable daemon, `analyze` still reports and leaves no snapshot, and queries need `--standalone`.
