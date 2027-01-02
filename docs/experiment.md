# SymGraph experiments

The original measurements below describe cold standalone execution. Later checks cover [Console callable evidence](#console-callable-evidence), [`analyze` on real applications](#analyze-on-real-applications), [template use](#template-use-on-real-applications) and [agent behavior](#agent-trials). The [daemon and CLI specification](daemon.md) defines the current default, which can reuse an in-memory graph. The fixture linked PHP calls, event dispatches, listener registrations and service wiring. In one development container, each fresh invocation took about 9–12 seconds, with up to about 1.31 GiB of sampled process-tree RSS. Graph lookup took at most 16 ms across both passes.

## Reproduce

Build for the target container's OS and architecture. Run the fixture checks from the repository root with a compatible PHP CLI and Composer.

```sh
cargo build --release --locked
cargo test --workspace --locked
composer --working-dir=tests/fixtures/symfony install --no-interaction
python3 tests/fixture_acceptance.py target/release/symgraph
```

On Linux, make the release binary and [measurement script](../scripts/measure.py) available in the existing dev container. Run from the application root with installed vendor dependencies and a bootable dev kernel. These subjects are public Symfony names. Substitute subjects present in the target application as needed.

```sh
symgraph --version
symgraph usages 'Symfony\Component\HttpKernel\EventListener\RouterListener::onKernelRequest'
symgraph usages 'event:kernel.request'
symgraph dependencies 'Symfony\Component\HttpKernel\EventListener\RouterListener::onKernelRequest'
python3 /path/to/measure.py /path/to/symgraph usages 'event:kernel.request'
```

The measurements below used the queries of the versions named there. Later versions [replaced](prototype.md#example-invocations) three of them with `usages`. Repeat the measurement command for each query with fixed inputs. The script samples the sum of resident memory reported for the parent and its current descendants through Linux procfs. Samples are about 10 ms apart plus traversal and scheduling time. Brief peaks can fall between samples, and shared pages may be counted for multiple processes. The reported value is a sampled maximum of this sum. The script invokes SymGraph with `--standalone` and `--diagnostics` and prints phase timings, stdout answer size, occurrence counts and source coverage aggregates.

## Controlled fixture

The independent [fixture answer key](../tests/fixtures/symfony/README.md) defines the sites and wiring. All seven acceptance methods in the original run passed against that release binary. The fixed-input query scenarios compare canonical JSON across three fresh processes. The fixture used Symfony 8.2.2 and PHP 8.5.4.

The scores below apply to the hand-checked queries and sites only. Precision divides matched occurrences by returned occurrences in the scored scope. Recall divides matched occurrences by keyed occurrences in that scope. Matching includes the site and the target identity or the expected unresolved state. Possible target inclusion is scored separately.

| Edge family | Scored scope | Precision | Recall | Unresolved occurrences |
| --- | --- | ---: | ---: | ---: |
| PHP calls | Two calls to the saved method and eight distinct calls in the type probe, including the nested getter and the dynamic selector | 10/10 | 10/10 | 1 |
| PHP named references | Class-like names in the type probe, including the two uses of the inherited class name | 6/6 | 6/6 | 0 |
| Inheritance | The inherited class declaration | 1/1 | 1/1 | 0 |
| Implementations | The two implementation declarations | 2/2 | 2/2 | 0 |
| Event dispatch | Literal event name and class inferred from the event object | 2/2 | 2/2 | 0 |
| Service class binding | Two hidden store definitions and one ordinary definition | 3/3 | 3/3 | 0 |
| Service aliases | One explicit hidden alias | 1/1 | 1/1 | 0 |
| Service injection | One nested reference with exact argument path and one scalar negative control | 1/1 | 1/1 | 0 |
| Event listeners | One keyed subscriber-method registration and one keyed closure registration | 2/2 | 2/2 | 1 |

The interface and union calls included all four keyed implementation candidates across two sites. Both keyed event names appeared as possible default-dispatcher targets. There were no missed occurrences in the scored fixture. The dynamic selector and the closure had no callable target. Subscriber origin was absent from the export. Factory wiring, late registrations and broader application accuracy were outside the scored key.

From the fixture root, use the following additional lookups to reproduce the scores for named references, inheritance, implementations and both kinds of event name. Check each PHP byte range against the fixture source and count each range once per relation. In `probe`, the reference ranges cover `Operation`, `Inherited` twice, `Alternate`, `Box` and `Listener`. The nested getter and the following `run` invocation occupy separate ranges.

```sh
symgraph dependencies 'Fixture\probe'
symgraph dependencies 'Fixture\Inherited'
symgraph dependencies 'Fixture\Base'
symgraph dependencies 'Fixture\Alternate'
symgraph dependencies 'Fixture\Processor::process'
symgraph dependencies 'Fixture\Processor::processByClass'
```

## Development container

All three queries completed using SymGraph 0.1.0 with Mago 1.68.0, PHP 8.3.37 and Symfony 7.4.27 on Linux x86-64 with glibc 2.39. The container reported 16 visible processors and unlimited cgroup CPU quota and memory maximum. The existing dev cache was present. Each run rebuilt the graph, and the OS page cache and Symfony cache were retained. The release executable ran from temporary storage with existing dependencies and configuration.

| Source | Scope | Observations | Gaps |
| --- | --- | --- | ---: |
| PHP | 4,000+ files under `src/`, 350,000+ lines | 20,000+ vendor files scanned from 20,000+ PHP files present, 144 stub files, 130,000+ declarations, 130,000+ occurrences | 2,500+ |
| Ordinary container | Dev service export | 5,000+ definitions, 250+ aliases, 12,000+ typed references | 1,000+ |
| Hidden container | Dot-prefixed dev service export | 6,500+ definitions, 650+ aliases, 8,000+ typed references | 4,500+ |
| Event dispatcher | Default dispatcher | 200+ event keys, 400+ registrations | 0 |

The PHP gap count includes unresolved targets and input or parser gaps. The answer exposes a capped gap sample, so the aggregate unresolved PHP target count is unavailable. Each sampled live query returned zero unresolved matches. Live precision, recall and candidate coverage have unavailable denominators because the selected application had no independent occurrence key.

| Query | Returned occurrences | Wall seconds | PHP seconds | Console seconds | Graph seconds | Lookup ms | Peak tree RSS MiB |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Listener references | 1 | 11.858 | 8.032 | 3.201 | 0.468 | 2.69 | 1,334 |
| Event dependencies | 20 | 9.202 | 5.412 | 3.196 | 0.431 | 13.97 | 1,334 |
| Listener callers | 0 | 9.384 | 5.548 | 3.229 | 0.419 | 2.60 | 1,334 |

A second pass returned the same counts. References, dependencies and callers took 8.990, 9.164 and 9.195 seconds wall time respectively. Their uncompressed JSON answers occupied 27,275, 37,660 and 26,723 bytes, including the trailing newline. That build included coverage and gap samples even in the empty answer. The current CLI writes those diagnostics to stderr only with `--diagnostics`. The historical byte counts therefore do not describe current query output.

Event dependencies found the configured listeners for the sampled event. References found the corresponding registration for the sampled listener. Callers returned an empty answer for the listener, consistent with framework-driven invocation through that registration. The fixture demonstrates the same distinction with a known answer. The observed container gaps and unresolved PHP sites limit conclusions about complete service wiring or exhaustive PHP uses.

## Console callable evidence

At `c27991e`, a separate check compared the Symfony 8.2.2 fixture’s ordinary and hidden container exports with `dependencies` for the 81 services that contained the selected forms. All 165 occurrences matched by source pointer, target and exported details.

| Exported form | Matching occurrences |
| --- | ---: |
| Static factory methods | 18 |
| Factory functions | 2 |
| Configured method calls | 145 |

Of the 145 calls, 51 repeated a method name already used on the same service. Each position counted separately. The check also verified the anonymous event listener and sampled reverse references and direct callers. These counts describe this fixture and exclude service-based factories. The [fixture answer key](../tests/fixtures/symfony/README.md#console-callable-answer-key) lists individual queries covered by the acceptance suite.

## Analyze on real applications

On 2026-12-23, `symgraph analyze` ran against 5+ private Symfony applications in their dev containers. Every finding was compared with the current source. Route and workflow findings were also compared with a separate Console export.

| Check | Examined | Undecided | `confirmed` | `possible` | False |
| --- | ---: | ---: | ---: | ---: | ---: |
| Routes | 4,000+ | 236 | 19 | 0 | 0 |
| Workflow subscriptions | 150+ | 0 | 3 | 0 | 0 |
| Event classes | 250+ | 7 | 0 | 2 | 0 |

A `confirmed` finding counted as true when the exact name was absent from the export. A `possible` finding counted as true when a search found no construction. A text search found no use of the templates that contain 18 of these references, and no configured use for the class that contains the other one. Whether any of this code can run was not established.

| Undecided reason | Count |
| --- | ---: |
| `route_name_unknown` | 231 |
| `receiver_unresolved` | 5 |
| `event_class_unknown` | 7 |

The seven undecided listeners declare no parameters. The run did not measure missed broken links.

Seven runs on the largest application, each without another `analyze` run beside it, had two ranges. Five took 21.8–22.9 seconds, with about 12 seconds of PHP extraction and 9 seconds of Console phases. The other two took about 38 seconds, because Symfony rebuilt its dev container during the Console phase after source changes. The other applications ran three at a time in 15–25 seconds each.

## Template use on real applications

On 2026-12-30, the [template check](prototype.md#templates) ran against five private Symfony applications in their dev containers. `Used` counts the templates that a proven use reaches.

| Application | Templates | Used | Findings | Undecided |
| --- | ---: | ---: | ---: | ---: |
| A | 1,138 | 992 | 79 | 67 |
| B | 520 | 451 | 13 | 56 |
| C | 66 | 56 | 8 | 2 |
| D | 53 | 48 | 5 | 0 |
| E | 163 | 102 | 4 | 57 |

Of the 109 findings, 107 have the reason `template_not_used`. All 16 route findings of application A lie in reported templates and carry the mark.

Two text searches that did not use the evidence of the check looked for a missed use, and neither found one.

- The file name of each reported template and its path without the extension, in all project and vendor text except compiled caches. Every hit names another file, lies in another reported template, or is a comment or an unrelated word.
- Every string of the project that ends in `twig` and is not the complete name of a template. The code was read from each string to the templates that it can name. None of them is a finding.

A plain text search lists the templates whose path below `templates` ends no string in PHP, Twig or YAML. The check agrees with a third of that list.

| Application | Listed by the search | Also reported | Used through a chain | Undecided | Reported, but not listed |
| --- | ---: | ---: | ---: | ---: | ---: |
| A | 162 | 71 | 31 | 60 | 8 |
| B | 68 | 13 | 1 | 54 | 0 |
| C | 10 | 7 | 1 | 2 | 1 |
| D | 5 | 5 | 0 | 0 | 0 |
| E | 54 | 4 | 1 | 49 | 0 |

No template is undecided only through a name with just a suffix as text. The search misses nine findings. Seven of these templates share their path with a template of another namespace, and only a reported template names the other two.

A string counts as a use without proof that it is loaded. The next table shows how many used templates would lose their use if only the names at stock calls, tags and attributes counted. The last four columns count those that a string at another place names directly. A template with several such places counts in each.

| Application | Lose their use | Application PHP | Tests | YAML and XML | Vendor PHP |
| --- | ---: | ---: | ---: | ---: | ---: |
| A | 301 | 241 | 4 | 9 | 0 |
| B | 117 | 107 | 0 | 0 | 1 |
| C | 12 | 10 | 0 | 0 | 2 |
| D | 8 | 8 | 0 | 0 | 0 |
| E | 39 | 37 | 0 | 0 | 1 |

The other 59 are named only in templates that lose their use.

The whole feature added at most 0.4 seconds to a run. On application A, runs took 12.1 seconds before it and 12.4 seconds with it, with 1.49 and 1.50 GB of peak memory. The other applications took 4.4–7.8 seconds in both cases.

### Template names from getters, properties and calls

On 2026-12-31, the check ran again after it learned to compute names from getters, properties, the calls of methods and constructors, and the status codes of error pages. The same applications then had these results.

| Application | Undecided before | Undecided after | Used after | Findings |
| --- | ---: | ---: | ---: | ---: |
| A | 67 | 32 | 1,027 | 79 |
| B | 56 | 11 | 496 | 13 |
| C | 2 | 0 | 58 | 8 |
| D | 0 | 0 | 48 | 5 |
| E | 57 | 20 | 139 | 4 |

All 119 templates that left the undecided state are used. No finding of any check appeared or disappeared, and no template became undecided. A script that does not use the check composed the names of the mail, viewer and error templates from the source with regular expressions. It found 100 of the 119. The other 19 were confirmed by reading the code. Nine take the start of their name from a property with a default value, two from values that the code writes to a property, and templates that are now used include the other eight.

The [backlog](backlog.md#add-new-features) lists what keeps the other 63 undecided.

The check never takes the visible calls and writes as complete, so a parameter, getter or property also stays an unknown part beside its known values. An earlier version decided for each method and property whether every call and write was visible. Both versions gave the same findings and the same undecided templates in all five applications, because each of the 119 templates is named by a complete known name.

The entries `template_name_unknown` changed from 41 to 43 in application A, from 17 to 18 in B and from 4 to 9 in E. No place lost its entry. Seven of the eight new places are in PHP and load the template that a parameter names. The other one is a Twig `extends` that chooses between a written name and a variable. Before the change, one known name was enough to leave out the entry.

On application A, a run took 12.7–13.9 seconds and 1.56–1.60 GB of peak memory, compared with 12.1–12.4 seconds and 1.50 GB before the change. The other applications took 4.3–7.7 seconds.

### Twig lexer migration

The Twig extractor at `c957304` and the candidate extractor backed by the Mago 1.74.1 lexer ran on identical local mirrors of the five applications. The candidate uses Twig 3 literal-mode boundaries and shares Mago tokens between the route and template-name readers. The inventory covered regular `*.twig` files recursively, including `src`, skipping compiled `var/cache` output and symlinks. Each run used the project directory as a loader root and its top-level `vendor/` as a vendor root, without component configuration. This exercises vendor template names with the vendor filtering rules. Route checks and project diagnostics use the project partition.

| Application | Project files and returned templates | Vendor files and returned templates | Route references | Gaps | Template names | Undecided names |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| A | 1,138 | 222 | 998 | 0 | 2,322 | 34 |
| B | 520 | 198 | 778 | 0 | 1,260 | 15 |
| C | 66 | 183 | 76 | 0 | 374 | 0 |
| D | 53 | 150 | 56 | 0 | 359 | 0 |
| E | 163 | 193 | 123 | 0 | 585 | 1 |

Both returned template counts matched their respective partitions in every application, including templates that supplied no calls. The sorted extractor evidence matched for each application, including project and vendor template paths and names, route references, locators, loading-site status, gaps and undecided names. One project subtree in application C was inaccessible and is outside these counts and the equality result.

### Uses of one template

On 2026-12-31, the query `references 'template:<name>'` was compared with a text search in the same five applications. The search looked for the file name and the path below the template root in application PHP, Twig, YAML and XML. The table covers all 1,940 templates and counts pairs of a template and a line.

| Application | Found by both | Only the search | Only the query, direct | Only the query, through a chain |
| --- | ---: | ---: | ---: | ---: |
| A | 2,183 | 29,480 | 192 | 3,353 |
| B | 988 | 7,591 | 95 | 1,015 |
| C | 103 | 188 | 33 | 101 |
| D | 94 | 95 | 25 | 138 |
| E | 248 | 1,463 | 190 | 250 |

- Of the 38,817 lines that only the search found, 38,251 name another template with the same file name. 93 lie in the template itself, 102 are comments, and the other 371 come from 17 lines of code. Reading these 17 lines showed a partial or composed name of another template, a comment or a log message. None is a missed use.
- The lines that only the query found compose the name, take it from a constant, a property or a getter, or lie in vendor PHP and vendor templates, which the search did not read. Three lie in template directories named `public`, which the search skipped.
- 1,831 templates have a place outside project templates, and 1,692 of them have at most five. A base layout has 507. 1,269 answers name a route.
- For every template, the groups agree with the report of `analyze` about used, undecided and unused templates.

A closer look took 58 templates: base layouts, templates that only templates name, templates with a common file name, templates with only `named` places, undecided templates and reported ones. The 33 suggestions of their answers have 22 different commands. Each command ran unchanged and showed at least one place that the answer did not have. The three suggestions in the reports of `analyze` also gave answers with places.

No unknown name matched more than 20 templates, and no place had more than 21 routes. That place is one method that composes the names of several pages from what its callers pass. One mail service builds its names in several steps, so each of 20 templates lists every step as a `possible` place.

At that time, the query took as long as `analyze`, because it read the same inputs in its own process. Three runs of each took 13.3–14.5 and 13.7–14.1 seconds on application A, and 8.0–8.7 and 8.2–8.9 seconds on B. Finding the answer itself took 0.3 and 0.1 seconds. The findings, counts and undecided entries of `analyze` stayed identical in all five applications.

### One snapshot for `analyze` and queries

On 2026-12-31, `analyze` and all queries moved to one extraction and one cached snapshot. Before that, the queries had an extraction of their own with the constructor wiring and the PHP version of the project, and `analyze` extracted without the wiring in its own process. The old and the new release build ran on the same five applications.

A prototype first compared the graphs. The combined extraction with PHP 8.6 as target gave the same graph as the old one in all five applications: occurrences with call arguments and details, declarations, inherited methods, message hierarchies and gap counts. With the project version 8.3.30 as target, the graph also stayed the same on A and B.

The finished build then gave the same output as the old one.

- The reports and diagnostics of `analyze` are identical in all five applications.
- 8,636 queries on classes, functions, methods, files, services and events gave the same answers, errors and diagnostics. None of the applications uses Messenger.
- The answers for the 58 templates of the closer look above differ only in the suggested commands, which no longer have `--standalone`.

The time is the wall time of the command, including the Console exports from a development container over SSH. The memory is the resident memory of the daemon, except for the peak before, which comes from a query with `--standalone`.

| Measurement | A, before | A, now | B, before | B, now |
| --- | ---: | ---: | ---: | ---: |
| `analyze`, 4 runs | 14.2–16.7 s | 15.0–15.3 s | 7.8–8.2 s | 8.3–8.7 s |
| First query without a snapshot, 3 runs | 10.4–10.5 s | 14.1–14.5 s | 6.3–6.8 s | 8.0–8.3 s |
| `callers` from the snapshot, median of 15 | 0.02 s | 0.04 s | 0.02 s | 0.02 s |
| Template query from the snapshot, median of 15 | as `analyze` | 0.33 s | as `analyze` | 0.15 s |
| Memory after the build | 1,431 MB | 777 MB | 993 MB | 394 MB |
| Peak memory of the build | 1,522 MB | 1,703 MB | 1,018 MB | 1,069 MB |

- A first query and `rebuild` now cost as much as an extraction for `analyze`. A session pays this once for each committed tree.
- The snapshot needs about half of the peak. The daemon returns the rest with `malloc_trim(0)`, which took at most 65 ms. Without this call the resident memory stays near the peak.
- The graph alone needed 558 MB on A and 302 MB on B. The rest of the snapshot is the evidence for the checks and the template query.
- The call of `git status` that finds changed files took 0.02 s on A and at most 0.01 s on B.

## Agent trials

These exploratory runs used fresh `gpt-6-luna` contexts at low reasoning effort and one small Symfony fixture. In first-choice trials, the agent saw a skill catalog and could read the skill before choosing a command. Each first-choice task allowed one inspection without a retry. The agent trials were separate from the automated acceptance suite.

### First command

Each run used 12 questions three times across Messenger, events, service wiring, direct calls and source reading. A successful SymGraph command here means the process exited with status zero. Answer correctness requires a separate check.

| Build | Selected SymGraph | Successful SymGraph commands | Successful subjects with doubled backslashes |
| --- | ---: | ---: | ---: |
| `05f9117` | 15/36 | 7/15 | 0/6 |
| `638478a` | 15/36 | 12/15 | 7/7 |

Replaying the six original doubled-backslash commands on the updated CLI recovered five. The sixth passed a class to `origins`. That query requires a method or function. Fresh agents chose different commands across runs.

In a separate nine-trial event comparison, agents chose SymGraph seven times with the previous description and issued four valid queries. With command names in the catalog description, all five SymGraph choices were valid. Two agents chose Symfony Console and two chose `rg`. The questions covered listeners for an event, dispatches of an event and dispatches reaching a listener.

### After the first answer

At `c1c08e9`, agents received the skill and a recorded first query result. They could stop or run one more command. Each of six questions ran twice with the original JSON and twice with only `incomplete_sources` removed from a test copy.

| Observation | Field visible | Field omitted |
| --- | ---: | ---: |
| Additional commands | 3/12 | 1/12 |
| Additional `rg` searches | 2/12 | 0/12 |
| All four default-dispatcher paths reported | 2/2 | 0/2 |
| Correctly declined to infer absence from an empty result | 2/2 | 2/2 |

Both `rg` searches checked event dispatch paths. The sample is too small to attribute the difference in answers to the field. Supplying the initial result also bypassed tool selection.

The listener question asked which callable had priority -3 for `fixture.named`. At `c1c08e9`, none of four agents identified the closure. Repeating the same question and masking conditions at `c27991e`, all four identified it as a closure and acknowledged the missing target identity. All eight stopped after the supplied result. Both the skill and the JSON changed between runs.

The [matched evaluation](backlog.md#agent-evaluation) with and without graph access on a representative application remains open.

## Suggested queries on sampled application findings

Before implementing the PHP suggestions, we compared queries on subjects from saved findings against short-name text searches in application `src/**/*.php` files. The standalone queries used empty Console exports, without Symfony registration or container inference. The sample probed current code for leads from saved findings. It did not recheck the findings or measure how often a lead is available.

- The trial matched reports from two applications. Four methods from certain errors in one of them had 0, 1, 1 and 0 graph calls. Short-name substring searches matched 439, 2, 1 and 1 files respectively.
- Queries for three workflow listener methods and two event listener methods found no PHP uses. Previously captured results for the three workflow methods and one event method showed only their listener registration.
- The class queries for two event findings returned four and two references. Both included the reported listener method and a file reference. One revealed two other methods, including one in another file. The short class names matched two PHP files each.
- In the largest matched report, a deprecation source method had two calls and the literal `->name(` pattern for its name matched two files. An entity getter had one call and the corresponding pattern matched 35 files. These methods were selected by the number of files matching that pattern. An exploratory method lookup also failed.

The results supported method calls and references outside reported listener declarations as leads. They establish neither runtime coverage nor event production.
