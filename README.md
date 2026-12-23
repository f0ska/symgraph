# SymGraph

SymGraph is a Linux CLI for exploring a Symfony application before changing it. It combines PHP analysis from Mago with service wiring and event registrations from Symfony Console in the **dev** environment. Queries return relationships and source locations as JSON. Event references include possible origins through a PHP wrapper.

## Build and run

Build in this checkout with the [pinned Rust toolchain](rust-toolchain.toml).

~~~sh
cargo build --release --locked
~~~

Put `target/release/symgraph` on the development container's PATH. Run it from the root of a trusted Symfony application with Composer dependencies installed, PHP CLI available and a writable dev cache. Indexing runs the application's Console commands.

~~~sh
symgraph callers 'App\Repository\OrderRepository::save' --limit 10 --offset 10
symgraph references 'service:app.order_repository'
symgraph origins 'App\EventListener\OrderListener::onOrderCreated'
symgraph references 'event:kernel.request'
symgraph dependencies 'event:kernel.request'
symgraph dependencies 'message:App\Message\ShipOrder'
symgraph origins 'App\MessageHandler\ShipOrderHandler::__invoke'
~~~

Run from another directory with `--project DIR`. Choose the local Symfony application directory, whether it is the Git repository root or a subdirectory. SymGraph analyzes local PHP and Composer inputs in that directory.

The default Console command is `php bin/console`. Use `--console "'bin/custom console'"` for a PHP script path containing spaces or pass a trusted command prefix such as `--console 'docker exec container php /app/bin/console'`. A trusted local or remote Console supplies the dev exports. Use the same selection options with queries, `rebuild` and `daemon stop`.

If a subject is unknown, SymGraph retries once with each doubled backslash (`\\`) replaced by a single backslash (`\`). Exact service, event and message keys take priority.

Queries default to `--offset 0` and `--limit 50`. The JSON field `total` counts all matching occurrences, and `truncated` indicates whether another page remains.

Use `origins` to find indexed PHP dispatch sites for a listener. Match each dispatch target to a Console registration in `registrations` by exact dispatcher scope and event key. Queries using `event:<key>` select the default dispatcher. Indexing runs one extra Console listener export for each confirmed additional dispatcher available through the stock command locator. A possible origin describes a static call path. Runtime delivery requires separate evidence.

Use `message:<key>` with the exact, case-sensitive Messenger key. `references` finds direct PHP dispatches and possible paths through one PHP method wrapper across buses, including dispatches of types that match a configured parent, interface or wildcard key. `dependencies` shows configured handlers and sender routes. Use `origins` on a handler to find dispatches that match the registered message key on the confirmed bus. `callers` still shows only direct PHP calls. Messenger routes and registrations describe configuration. Runtime delivery requires separate evidence.

## Snapshot lifetime

The first query starts a local daemon over a Unix socket. It keeps one graph per user, canonical Symfony directory, effective Console command and dev environment in RAM. Local edits alone leave the cached graph unchanged. The daemon exits after 15 minutes of inactivity, and the next daemon-backed operation extracts the current working files. A change to `HEAD^{tree}` triggers a blocking rebuild. Without a readable Git tree, queries run standalone.

| Need | Command |
| --- | --- |
| Include local edits in subsequent queries with a readable committed `HEAD^{tree}` | `symgraph rebuild` |
| Read current files once without changing the cache | `symgraph --standalone dependencies 'event:kernel.request'` |
| Inspect coverage and timings on stderr | `symgraph --diagnostics dependencies 'event:kernel.request'` |
| Release the graph before changing the environment | `symgraph daemon stop` |

## Agent integration

Run `symgraph --help` or `symgraph -h` for a command summary. For coding agents, `symgraph --skill` prints the full [SKILL.md](skills/symgraph/SKILL.md) embedded in this build. These commands work offline outside an application.

For automatic discovery, copy the [symgraph skill directory](skills/symgraph/) to your agent's skills directory. See the [query contract](docs/prototype.md#output), [daemon lifecycle](docs/daemon.md) and [acceptance tests](tests/fixtures/symfony/README.md).
