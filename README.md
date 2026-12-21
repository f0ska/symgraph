# SymGraph

SymGraph is a Linux CLI for exploring a Symfony application before changing it. It combines PHP analysis from Mago with service wiring and event registrations from Symfony Console in the **dev** environment. Queries return direct relationships and source locations as JSON.

## Build and run

Build in this checkout with the [pinned Rust toolchain](rust-toolchain.toml).

~~~sh
cargo build --release --locked
~~~

Put `target/release/symgraph` on the development container's PATH. Run it from the root of a trusted Symfony application with Composer dependencies installed, PHP CLI available and a writable dev cache. Indexing runs the application's Console commands.

~~~sh
symgraph callers 'App\Repository\OrderRepository::save' --limit 10 --offset 10
symgraph references 'service:app.order_repository'
symgraph dependencies 'event:kernel.request'
~~~

Queries default to `--offset 0` and `--limit 50`. The JSON field `total` counts all matching occurrences, and `truncated` indicates whether another page remains.

## Snapshot lifetime

The first query starts a local daemon over a Unix socket. It keeps one graph per user and application root in RAM. Local edits alone leave the cached graph unchanged. A change to `HEAD^{tree}` triggers a blocking rebuild. Without a readable Git tree, queries run standalone.

| Need | Command |
| --- | --- |
| Include local edits in subsequent queries with a readable committed `HEAD^{tree}` | `symgraph rebuild` |
| Read current files once without changing the cache | `symgraph --standalone dependencies 'event:kernel.request'` |
| Inspect coverage and timings on stderr | `symgraph --diagnostics dependencies 'event:kernel.request'` |
| Release the graph before changing the environment | `symgraph daemon stop` |

## Agent integration

Run `symgraph --help` or `symgraph -h` for a command summary. For coding agents, `symgraph --skill` prints the full [SKILL.md](skills/symgraph/SKILL.md) embedded in this build. These commands work offline outside an application.

For automatic discovery, copy the [symgraph skill directory](skills/symgraph/) to your agent's skills directory. See the [query contract](docs/prototype.md#output), [daemon lifecycle](docs/daemon.md) and [acceptance tests](tests/fixtures/symfony/README.md).
