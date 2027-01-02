# SymGraph

SymGraph is a Linux CLI for tracing PHP calls, service wiring, events and Messenger dispatches in a Symfony application. It combines the PHP analysis of [Mago](https://github.com/carthage-software/mago) with Symfony Console exports from the **dev** environment. Each query returns the relationships and their source locations as text, one per line, or as JSON. The `analyze` command checks route names in PHP and Twig, and workflow event names of listeners, against the loaded configuration. It also reports listeners of event classes that the application never constructs, entity properties and getters that reject a null their Doctrine mapping allows, application PHP that throws an error whenever it runs, deprecated PHP, and Twig templates that nothing visible uses.

## Install and run

[GitHub Releases](https://github.com/f0ska/symgraph/releases) provide an executable for x86-64 Linux with glibc 2.36 or newer, such as Debian 12 or Ubuntu 24.04. Download it together with its checksum, verify it and make it executable.

~~~sh
curl -fLO https://github.com/f0ska/symgraph/releases/latest/download/symgraph-x86_64-unknown-linux-gnu
curl -fLO https://github.com/f0ska/symgraph/releases/latest/download/symgraph-x86_64-unknown-linux-gnu.sha256
sha256sum -c symgraph-x86_64-unknown-linux-gnu.sha256 &&
  install -D -m 755 symgraph-x86_64-unknown-linux-gnu ~/.local/bin/symgraph
~~~

This executable tells you about new releases and installs them with `symgraph update`. See [Updates](#updates).

For another architecture, an older glibc or a musl system, build in a checkout with the [pinned Rust toolchain](rust-toolchain.toml).

~~~sh
cargo build --release --locked
~~~

A build from source does not include updates: it has no update check and no `update` command.

Put `symgraph` from the release or from `target/release` on the development container's PATH. Run it from the root of a trusted Symfony application with Composer dependencies installed, PHP CLI available and a writable dev cache. Indexing runs the application's Console commands.

## Choose a query

Substitute your project's fully qualified PHP names and exact Symfony keys. Application code can use any Composer namespace.

| Question | Command |
| --- | --- |
| Where is this method called or used? | `symgraph usages 'App\Repository\OrderRepository::save'` |
| Which calls pass this string as the first argument? | `symgraph usages 'App\Repository\OrderRepository::save' --arg 0=paid` |
| Which services use this service? | `symgraph usages 'service:app.order_repository'` |
| Which factory creates this service and which methods are configured? | `symgraph dependencies 'service:app.order_repository'` |
| What does this method call and dispatch? | `symgraph dependencies 'App\Service\Checkout::confirm'` |
| Which listeners react to an event, and where is it dispatched? | `symgraph usages 'event:kernel.request'` |
| Which events does a listener receive, and which dispatches could reach it? | `symgraph usages 'App\EventListener\OrderListener::onPaid'` |
| Which handlers and transports does a message have, and where is it dispatched? | `symgraph usages 'message:App\Message\ShipOrder'` |
| Which dispatches could reach a handler on its bus? | `symgraph usages 'App\MessageHandler\ShipOrderHandler::__invoke'` |
| Which code and routes lead to a Twig template? | `symgraph usages 'template:emails/order.html.twig'` |

`usages` finds everything that uses the subject, and `dependencies` everything that the subject uses. An event, a message or a template has only usages.

Run from another directory with `--project DIR`. Choose the local Symfony application directory, whether it is the Git repository root or a subdirectory. SymGraph analyzes local PHP and Composer inputs in that directory.

SymGraph uses an explicit `--console` first, then the saved command for the selected worktree, then `php bin/console`. Use `--console "'bin/custom console'"` for a script path containing spaces or pass a trusted command prefix such as `--console 'docker exec container php /app/bin/console'`. A trusted local or remote Console supplies the dev exports. Verify that it reads the same working tree as the local PHP analysis, especially in a shared container.

Add `--save-config` with an explicit `--console` to save the command after success. Use `--no-config` to skip saved settings for one run. The selection options apply to queries, `analyze`, `rebuild` and `daemon stop`. See [application selection](docs/daemon.md#application-selection) for storage and trust rules.

If a subject is unknown, SymGraph retries once with each doubled backslash (`\\`) replaced by a single backslash (`\`). Exact service, event and message keys take priority.

## Read the result

The output is text for people and coding agents. The first line has the totals, and each occurrence is one line that starts with its place, so `grep` works on paths and names.

~~~text
usages App\Repository\OrderRepository::save (src/Repository/OrderRepository.php:24): 2 total (2 calls)

src/Service/Checkout.php:41: App\Service\Checkout::confirm calls App\Repository\OrderRepository::save
src/Service/Refund.php:18: App\Service\Refund::run calls App\Repository\OrderRepository::save [possible]
~~~

A place is a PHP `path:line`, or a Console export command and a JSON Pointer into its output. The `path:line` in parentheses is a declaration.

Add `--json` to any command to get one JSON object with every field, such as byte offsets. Scripts should use it, because the text can change between versions.

For service dependencies, `created_by` identifies a factory service, static method or function. Each `configured_call` records a position in the service’s method list. Use `usages` on the factory service ID or PHP callable to find its consumers. The group `calls` has only direct PHP invocations.

Read a target without a mark as resolved within the scope of its source. A `[possible]` target is a candidate. An `[unresolved]` occurrence can still carry useful details. For example, an anonymous event listener can have `callable_type=closure` and a known priority even when it has no named PHP target.

Queries default to `--offset 0` and `--limit 50`. The total counts all matching occurrences, and the second line names the offset of the next page when one remains. `incomplete sources` names each source that can miss matches, with the relations concerned. Check that source before you rely on a complete list or on the absence of one of these relations.

### Events and Messenger

The usages of an event or a listener have the registrations first and then the dispatches.

~~~text
usages App\EventListener\OrderListener::onPaid (src/EventListener/OrderListener.php:9): 3 total (1 listened_by, 2 dispatches)

listened_by:
debug:event-dispatcher /order.paid/0: event:order.paid listened_by App\EventListener\OrderListener::onPaid; priority=11, position=0

dispatches:
src/Service/Checkout.php:42: App\Service\Checkout::confirm dispatches event:order.paid [possible]
src/Service/Import.php:18: App\Service\Import::run dispatches event:order.paid [possible]
~~~

Each dispatch names its event, and a registration of the listener has the same event and dispatcher. Queries using `event:<key>` select the default dispatcher. Indexing runs one extra Console listener export for each confirmed additional dispatcher available through the stock command locator. A possible dispatch describes a static call path. Runtime delivery requires separate evidence.

Use `message:<key>` with the exact, case-sensitive Messenger key. Its usages are the configured handlers and sender routes, and the direct PHP dispatches and possible paths through one PHP method wrapper across buses. They include dispatches of types that match a configured parent, interface or wildcard key. The usages of a handler have its registrations and the dispatches that match the registered message key on the confirmed bus. Messenger routes and registrations describe configuration. Runtime delivery requires separate evidence.

### Twig templates

Use `template:<name>` with a loader name or a project path. The answer follows the template through the templates that include, extend or embed it to the code outside project templates, and names the routes that can run this code.

~~~text
usages template:./templates/shop/_price.html.twig: 2 places (1 loading_site, 1 named, 0 possible), 1 place in project templates

src/Controller/CartController.php:31: loading_site in App\Controller\CartController::show; routes cart_show; via templates/cart/show.html.twig:12
src/Grid/ProductGrid.php:18: named in App\Grid\ProductGrid::columns

in project templates:
templates/cart/show.html.twig:12: loading_site
~~~

At a `loading_site` the code gives the name to Symfony or Twig to load it. A `named` place only contains the name, and a `possible` place can name the template with an unknown part.

A line that starts with `hint:` ends with a command that is ready to run. In this answer it leads one step up, to the code behind a vendor template or to the usages of a method without a route.

## Check the current files

Run `symgraph analyze` after editing PHP, Twig templates or Symfony configuration. It always reads the current files and reports three kinds of broken links, entity properties and getters that reject a null their mapping allows, PHP that throws an error whenever it runs, deprecated PHP and unused Twig templates.

- Route names in PHP and Twig that are missing from the loaded routes
- Listeners for workflows, places or transitions that are not configured
- Listeners whose application event class is never constructed
- Doctrine attribute mappings that allow null where the native type of the property or its getter rejects it
- PHP symbols, functions and syntax that Mago reports as deprecated, also in tests under the Composer `autoload-dev` paths
- Constants of missing classes, missing or null arguments of application methods and method calls on null, only where PHP certainly throws
- Twig templates that no visible code uses, also when other unused templates name them

The PHP analysis targets the newest PHP version that Mago knows, whatever version the project uses. Pass `--php-version 8.4` to target another version for this analysis. The first line of the report states it.

| Level | Action |
| --- | --- |
| `confirmed` | Treat it as an error. The exact name is absent from the dev exports, or PHP throws whenever it runs the expression, under the [documented assumptions](docs/prototype.md#analyze-assumptions). |
| `possible` | Search the code before acting on it. `template possibly unused` at the end of any finding means that it lies in a template that the report lists as unused. |
| `deprecated` | The code works now and must change in a later PHP migration. Replace it in code you write or change. |

Before relying on an empty result, check that the line of each check says `complete` and read its `undecided` counts. The report lists every template whose use is undecided after the findings, with the place that prevents the decision. Add `--diagnostics` to list the other undecided entries on stderr. A line that starts with `hint:` ends with a query for additional graph uses of a method, event class or unused template. It repeats an explicit `--console` value or a `--no-config` flag. When the Console selection is implicit, replay depends on the saved selection staying unchanged. The exit status is zero after a successful analysis, even with findings. If a requested save fails, the exit status is nonzero even if the report was already printed. See the [report contract](docs/prototype.md#analyze).

## Compare saved analyses

`symgraph analyze` prints the run ID when it saves the report to history. If the history write fails, it still prints the report and warns on stderr. The history failure leaves the exit status unchanged. Use `symgraph history` to list runs, `symgraph history 4` to read one, and `symgraph history --diff` to compare the latest two for the current Console selection. Use `symgraph history 5 3` to compare run 3 to run 5. Add `--json` for structured output.

Review new and disappeared findings alongside coverage changes and inconclusive results. Saved reports live in [private temporary storage](docs/prototype.md#analysis-history) and can be read after the daemon stops. Saved hints run queries against the snapshot or current files available when you replay them.

## Snapshot lifetime

The first query or `analyze` starts a local daemon over a Unix socket. It keeps one snapshot per user, canonical Symfony directory, effective Console command and dev environment in RAM, and queries answer from it. Every daemon-backed `analyze` replaces the snapshot for its selection with one built from the current files. Follow-up queries reuse that snapshot with the same effective selection. Local edits alone leave it unchanged, and an answer then has a line with the number of files that changed after the snapshot. The daemon exits after 15 minutes of inactivity, and the next query extracts the current working files. A change to `HEAD^{tree}` triggers a blocking rebuild. Without a readable Git tree, queries and `analyze` run standalone. When the daemon cannot run, `analyze` still reports, and queries need `--standalone`.

| Need | Command |
| --- | --- |
| Include local edits in subsequent queries with a readable committed `HEAD^{tree}` | `symgraph rebuild` or `symgraph analyze` |
| Read current files once without changing the cache | `symgraph --standalone usages 'event:kernel.request'` |
| Inspect coverage and timings on stderr | `symgraph --diagnostics usages 'event:kernel.request'` |
| Release the snapshot | `symgraph daemon stop` |

## Updates

Release executables can update themselves. Executables built from source have no `update` command, no update check and no notice, unless they are built with `--features self-update`.

Run `symgraph update` to install the latest release. It verifies the checksum, tries whether the new executable runs on your system and replaces the old one in place, so it needs write access to its directory. It needs no Symfony application and changes nothing when the program is up to date or the update fails. Run `symgraph update --check` to ask GitHub whether a newer release exists without installing it.

At most once a day, a command starts a separate background process that asks GitHub for the latest release. The command does not wait for it, and a failed check is silent. While a newer release is known, each command names it in one line on stderr. The check keeps its state in `$XDG_STATE_HOME/symgraph`, by default `~/.local/state/symgraph`. Set `SYMGRAPH_NO_UPDATE_CHECK=1` to disable the check and the notice. `symgraph update` still works.

## Agent integration

Run `symgraph --help` or `symgraph -h` for a command summary, and add either option to a command, as in `symgraph analyze --help`, for its arguments, options and exit status. For coding agents, `symgraph --skill` prints the full [SKILL.md](skills/symgraph/SKILL.md) embedded in this build. These commands work offline outside an application.

For automatic discovery, copy the [symgraph skill directory](skills/symgraph/) to your agent's skills directory. Refresh that copy when updating the binary. You can compare the installed skill with `symgraph --skill`.

See the [query contract](docs/prototype.md#output), [daemon lifecycle](docs/daemon.md), [fixture answer key](tests/fixtures/symfony/README.md) and [agent trials](docs/experiment.md#agent-trials).

## Development

[CI](.github/workflows/ci.yml) runs these checks on every push and pull request, with and without `--features self-update`. Prepare the [acceptance fixture](tests/fixtures/symfony/README.md) first.

~~~sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo build --release --locked
python3 tests/fixture_acceptance.py target/release/symgraph
~~~

With `--shard 1/4`, the acceptance script runs only the first of four parts. CI runs the parts in parallel.

After an upgrade of Mago or a change of the PHP analysis, compare the PHP facts of the working tree with those of a Git revision on real applications. The script only reads their files, but the Console command can refresh the `dev` cache of Symfony. It prints the facts that differ with their places, which contain names from the application. Without `--console`, it takes several projects, but leaves out the facts that depend on the container. The first comparison with a commit takes a few minutes, because it builds that commit.

~~~sh
python3 scripts/compare_php_facts.py --revision HEAD --console 'php bin/console' ~/projects/shop
~~~

To publish a release, follow these steps.

1. Set `version` in [Cargo.toml](Cargo.toml) to the new `X.Y.Z` and run `cargo update --workspace` to record it in `Cargo.lock`.
2. Commit both files and push the commit.
3. Tag that commit `vX.Y.Z` and push the tag.

When all checks of the tag pass, CI publishes the tested `self-update` executable and its checksum as a GitHub release. It publishes nothing when a check fails or the tag differs from the package version. Installed release executables then offer the new version.

## License

SymGraph is available under the [MIT License](LICENSE-MIT) or the [Apache License 2.0](LICENSE-APACHE), at your option.
