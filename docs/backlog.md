# SymGraph backlog

Checks that find broken links between PHP and Symfony configuration, mismatches between entity mappings and PHP types, PHP that certainly throws, deprecated PHP, and unused Twig templates are the current priority. The [component inventory](feasibility.md#component-inventory) describes the available evidence and its limits.

## Next in priority order

Incorrect behavior of existing features comes first. New features come after it. The order follows a review of the agent sessions that used SymGraph on real applications from 2026-12-23 to 2026-12-30.

### Fix existing features

No known defect is open.

### Add new features

1. [ ] **Analysis history and comparison** — Automatically save each report that `symgraph analyze` produces. One application repeats 90 old findings on every run. Filtering by changed files misses a call in an unchanged file when a method signature changes. Compare saved reports without preparing a baseline, checking out a commit, rebuilding the Symfony cache or repeating the analysis.
   - Keep the full structured report without the graph in a private per-user directory such as `/tmp/symgraph-history-<uid>/<project-hash>/<id>.json`. Hash the canonical project path to separate worktrees. Keep runs with different effective Console commands separate within each worktree.
   - Keep a bounded history across daemon restarts, initially around 50 runs per project. Clearing temporary storage may erase it.
   - Record the run ID, time, worktree, branch, commit and local change status when available, PHP target and SymGraph version. Give concurrent runs distinct IDs and return the ID with each saved analysis.
   - Show the canonical project path in the heading. List runs newest first with the ID, time, branch at the time of analysis and counts by finding level in each row. Keep the commit in the metadata.
   - Let users read a saved report or compare any two runs in text or JSON. Default the comparison to the latest two runs for the current selection so agents need no IDs in the usual case.
   - Show new and disappeared findings and count unchanged ones. Match findings across line shifts. Flag changes in check coverage so a check becoming unavailable cannot make its findings look fixed.
   - Possible commands are `symgraph history` to list runs, `symgraph history 4` to read one, `symgraph history --diff` to compare the latest two and `symgraph history 5 3` to show changes from run 3 to run 5.
2. [ ] **Saved project options** — Let users save a project's Symfony Console command so each session can reuse it.
   - Save only an explicit `--console` value when the user passes `--save-config` and the command succeeds.
   - Store it in `~/.config/symgraph/<project-hash>.json` with permissions `0600`. Hash the canonical path of the selected project, as for analysis history, so worktrees never inherit each other's settings.
   - An explicit `--console` overrides the saved command. Use `--no-config` to ignore saved settings for one run. Fall back to `php bin/console` when neither supplies a command.
   - Keep `--php-version` local to each invocation. Default to the newest PHP version Mago supports so deprecations in upcoming versions stay visible.
   - Remind agents in the SymGraph skill to check that Console reads the same working tree as the local analysis. A shared container may still use the main checkout.
3. [ ] **Use of graph queries** — See [agent evaluation](#agent-evaluation). `analyze` already suggests the [uses of a template](prototype.md#uses-of-a-template) at template findings. Let it suggest the query that continues the investigation of other findings too, such as `usages` for a method that throws or for an event without a producer. Show a command that is ready to run, once for each group of similar findings, and only where it adds something to the finding. In JSON it is a separate field. Check on real findings first which queries give a useful answer.
4. [ ] **Undecided templates** — The [template check](prototype.md#templates) leaves 63 of 1,940 templates in [five applications](experiment.md#template-names-from-getters-properties-and-calls) undecided. These parts of their names are unknown.
   - A Twig variable or an attribute of one, 36 templates. Its value comes from data.
   - A property of an entity that a PHP method passes to a mail template name, 20 templates
   - A route parameter in PHP, 4 templates
   - A parameter of a public PHP method, 3 templates. The calls of a method are never taken as complete. No call that names one of the three templates was found, so they are probably unused.
5. [ ] **Template names followed to their load** — Decide first whether this is worth its cost. A string that names a template counts as a use without proof that it is loaded. Of 1,649 used templates in the five applications, 477 would lose their use if only the names at stock calls, tags and attributes counted. Most of them are named by setters of a bundle that includes the name later, so proving these uses means following a string through setters, properties and Twig attributes.

### Maintain the checks

Maintain the checks of the [`analyze` command](prototype.md#analyze). The [certain error check](prototype.md#certain-errors) reports a Mago issue only when native declarations and control flow prove that PHP throws. Every other PHP type error remains the responsibility of Mago. Each finding has one of three levels.

- `confirmed` means that the code is wrong under the [documented assumptions](prototype.md#analyze-assumptions). The exact route, workflow, place or transition name is absent from the stock Symfony exports, or the PHP expression throws whenever it runs. It can be wrong in an atypical application.
- `possible` means that an agent must check the finding by search first. The check does not see everything that decides the case. Every event class, entity nullability and template finding has this level, and its `doubt` names what was not checked.
- `deprecated` means that the code works now and must change in a later PHP migration. Every deprecation finding has this level.

Add an exception for a case under these assumptions only after a real false finding.

Add a new check only when it does at least one of the following.

- It compares two sources, such as an entity mapping and a PHP type.
- It reduces Mago's noise to a few exact findings.

Two proposals were rejected.

- A ranking of the declarations that cause `mixed` types.
- The opposite nullability direction, where the mapping forbids null and the PHP type allows it.

The planned route, workflow, event class, deprecation, entity nullability, certain error and template checks are implemented. The [first run on real applications](experiment.md#analyze-on-real-applications) covered the first three. It found no false finding, so no exception was added. No further check has a priority yet.

Later use on a Symfony bundle and its demo application found one false finding, for `simple_array` columns, and it became an exception of the entity nullability check.

The certain error check stays. In the reviewed sessions its six findings on work applications were all correct. One of them stopped a call that the agent had just broken and that no test covered.

Two defects in those sessions were found by other means. A return type named a concrete Symfony class that debug mode decorates, and a form passed null to a setter that rejects it. Each is a single case, so neither justifies a new check yet.

## Implemented

The [CLI specification](prototype.md) describes the supported queries, checks and coverage limits.

- [x] **Analyze command** — Check current files and report findings, undecided references and unavailable checks.
- [x] **PHP route references** — Report route names passed to the Symfony URL generator and controller helpers that are missing from the loaded routes.
- [x] **Twig route references** — Report route names passed to the Twig functions `path` and `url` that are missing from the loaded routes.
- [x] **Twig lexing with Mago** — Tokenize templates with Mago 1.74.1. Exclude `apply` filter heads and visible imported macros from stock calls, keep ambiguous guarded imports undecided and normalize CRLF and CR in string text. Recheck Twig literal-mode corrections on Mago upgrades. The [extractor comparison](experiment.md#twig-lexer-migration) covers the observable templates in all five applications.
- [x] **Workflow subscriptions** — Report application listeners for workflows, places or transitions that are not configured, on the default and additional dispatchers.
- [x] **Event classes** — Report application listeners whose application event class is never constructed, as `possible` findings.
- [x] **PHP deprecations** — Report deprecated symbols, functions and syntax in application PHP and Composer `autoload-dev` paths at the newest PHP version that Mago knows or at a chosen one, using Mago’s analyzer and linter rules.
- [x] **Entity nullability** — Report native property and getter types in application PHP that reject a null their Doctrine attribute mapping allows, as `possible` findings. A `simple_array` column is excluded, because Doctrine converts its null to an empty array.
- [x] **Certain errors** — Report constants of missing classes, rejected arguments of application methods and method calls on null that throw whenever they run, as `confirmed` findings decided from Mago’s issues.
- [x] **Twig template use** — Report templates that nothing visible uses, as `possible` findings, by following template names from PHP, configuration and Console exports through the templates that they reach. Mark the findings of other checks in these templates, and keep templates with a dynamic name undecided.
- [x] **Undecided templates in the report** — List every template whose use is undecided in the report of `analyze`, with the place that prevents the decision, instead of only their number and a query for the first one. In a trial on 2026-12-31, five of six agents that had to clean up templates ran `analyze` again with `--diagnostics` to see them. The report also gives the reason for an unavailable check.
- [x] **Template names from getters, properties and calls** — Compute known values for the unknown part of a template name from getters, properties, constructors and the calls of methods, and from the status codes of error pages. The part also stays unknown, because no code proves that these are all values. This decided 119 of 182 undecided templates in five applications.
- [x] **Uses of one template** — Show the code and routes that lead to a template, through the templates that include it, with `usages 'template:<name>'`. Keep a stock load, a written name and a possible name apart. Print the command that goes one step up from a vendor template or from a method without a route, and let `analyze` print the query at template findings.
- [x] **Descendants as possible targets** — Name the concrete descendants of a dispatched event or message class, and the methods that only descendants of a receiver's class declare. Mago 1.74.1 reduces a union of a class and its descendant to the class, so the descendant would otherwise be missing without a notice. In five applications, about 680 calls without a target got candidates.
- [x] **Own routers in the route check** — Report a missing route as `possible` when an own router can accept the name. The router service in the container decides, also for controller helpers and Twig.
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
- [x] **Query subjects** — Accept doubled namespace separators on lookup misses while preserving exact Symfony keys, and resolve a method that a class inherits from a parent or a trait.
- [x] **Console wrapper scripts** — Execute a script passed to `--console` directly when its shebang names an interpreter other than PHP.
- [x] **Command help** — Explain the arguments, options and exit status of every command through `-h` or `--help`, without an application.
- [x] **Console failures** — Name the exit status or signal of a failed Console command and the arguments that reproduce it, without showing its output.
- [x] **Text output** — Print answers, reports and diagnostics as text with one record per line and the totals first, and as JSON with `--json`.
- [x] **CLI and daemon** — Run graph queries and reuse cached snapshots through the [daemon](daemon.md).
- [x] **Queries on the data of analyze** — Build one snapshot for every check and query, leave the one of `analyze` in the daemon, and answer the following queries from it, including `usages 'template:<name>'`. Return the memory of the extraction to the system, and say in an answer how many files changed after the build.
- [x] **Two graph queries** — Replace `references`, `callers` and `origins` with `usages`, and keep `dependencies` for what a class, a callable or a service uses. The listeners of an event, the handlers and routes of a message and the dispatches that reach a listener or handler are usages. Count each relation in the first line, group the answer by it, and name the relations that an incomplete source can miss.
- [x] **PHP source coordinates** — Return one-based source lines alongside project-relative paths and byte ranges.
- [x] **Symfony query guidance** — Map PHP, service, event and Messenger questions to CLI commands and explain how to read their evidence.
- [x] **AI agents** — Expose the embedded [SymGraph skill](../skills/symgraph/SKILL.md) through `--skill`.
- [x] **Self-update** — Check daily for a newer GitHub release in the background, name it on stderr and install it with `symgraph update` after a trial run on the system. Ask for a newer release at once with `symgraph update --check`. All of this is only in builds with the [`self-update` feature](daemon.md#update-check-and-self-update).
- [x] **Comparison of PHP facts** — Compare every PHP fact of two revisions on real applications, with their container data, with `scripts/compare_php_facts.py`, to see what an upgrade of Mago changes. A test keeps the Mago version in `--version` equal to the locked one.
- [x] **CI and releases** — Run the lint, Rust and acceptance checks of both builds on every push and pull request, and publish the tested `self-update` executable for x86-64 Linux with its checksum for each version tag.

## Maintained without further development

Keep these features working and fix defects. Extend them only for a real application that needs it.

- **Messenger** — None of the 17 applications checked uses it. Middleware effects such as trusted redispatch and outbox forwarding stay untraced.
- **DI type refinement** — It marked a supported candidate at 38 of about 132,000 call sites across seven applications. Messenger and EventDispatcher rely on it to confirm buses and dispatchers.

## Deferred investigations

### Graph coverage

In trials on a representative application, agents without SymGraph answered 12 of 12 Workflow and 9 of 9 Twig navigation questions correctly. Reconsider these areas when a real task shows a gap.

- [ ] **Twig** — Follow a chain through a vendor template in one answer, and follow calls through an interface to the [routes of a place](prototype.md#routes-of-a-place).
- [ ] **Routing** — Answer queries for a route name or for the routes of a controller. Only the [uses of a template](prototype.md#uses-of-a-template) link routes to controller methods, and not for a controller that the export gives as an array.
- [ ] **Workflow** — Connect workflows, places and transitions to enabled events.
- [ ] **Doctrine** — Link mapped entities to associations and repositories for each entity manager.
- [ ] **Console** — Resolve registered command names and lazy loader entries to handler methods.
- [ ] **Security** — Map firewalls, authenticators and access rules, and identify candidate voters.

### EventDispatcher

- [ ] Resolve keys of local events configured through chained setters and dispatched from arrow functions.

### Agent evaluation

- [ ] Extend the [fixture trials](experiment.md#agent-trials) to matched investigations with and without SymGraph on a representative application. Compare answer completeness, unsupported conclusions, tool calls, token use and elapsed time. The fixture is too small for this: in a trial on 2026-12-31, the agents that used only a text search answered correctly too.
- [ ] Find out why agents skip the graph queries. In the reviewed sessions, 21 of 74 ran `analyze`, one ran `callers`, and none ran `references`, `dependencies` or `origins`. The applications included large ones with many routes, events and workflows. About 44 assignments to search agents concerned calls or listeners, and none mentioned SymGraph. Check first whether those agents know about the skill.

### Performance

- [ ] Reduce the [memory of a snapshot](experiment.md#one-snapshot-for-analyze-and-queries). It holds PHP and container occurrences and declarations twice, in the evidence and in the graph.
- [ ] Compare in-process indexing with a short-lived child process that builds and transfers the snapshot. Measure indexing time, transfer overhead, combined peak memory and idle daemon memory on the same inputs.
- [ ] Measure concurrent project usage before deciding whether a shared daemon or a memory limit is warranted.

### Correctness and deprecations

Prioritize upgrade risks. Combine PHP and Twig analysis with Symfony configuration and graph evidence. Exclude formatting, style checks and team conventions.

- [ ] Trace deprecated Symfony services and aliases, configuration options and Twig functions, filters and tags to application code. The [deprecation check](prototype.md#deprecations) covers PHP symbols and syntax. Distinguish direct uses from potential exposure through wrappers.
- [ ] Report the affected package, deprecation version, removal version and replacement when supported by evidence. Keep unknown versions explicit. Evaluate filtering by package and target version.
- [ ] Distinguish static findings from deprecations observed at runtime. Preserve source locations and coverage limits when grouping duplicate reports.
- [ ] Detect broken service references, incompatible arguments, invalid listener or handler registrations, and missing templates or Twig callables. Require sufficient coverage before reporting a missing dependency as an error.
