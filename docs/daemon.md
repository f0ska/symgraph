# SymGraph daemon and CLI

Run SymGraph on Linux with an installed executable and the prerequisites in the [CLI specification](prototype.md). The binary serves as both CLI and daemon. Queries preserve the CLI’s extraction, lookup and result contracts. `symgraph analyze` leaves its data in the daemon, and the following queries answer from it.

```sh
symgraph usages 'App\EventListener\OrderListener::onOrderCreated'
symgraph usages 'event:App\Event\OrderCreated' --diagnostics
symgraph dependencies 'App\Service\OrderService::process' --standalone
symgraph rebuild
symgraph daemon stop
```

## Application selection

Pass `--project DIR` to select the local Symfony application directory, which can be a Git repository root or a subdirectory. The default is the caller's current directory. SymGraph canonicalizes the selection and uses it for PHP and Composer inputs, Git discovery and the Console process working directory.

Pass `--console CMD` as one CLI argument to select a trusted Console invocation. An explicit command overrides the saved command for the project. With no explicit or applicable saved command, SymGraph uses `php bin/console`. Pass `--no-config` to skip the settings read for this run. A single parsed word containing a slash is treated as a script path. SymGraph runs the script with `php`, unless its first line is a shebang that names another interpreter. Such a script, for example a Bash wrapper passed as `--console ./console`, is executed directly and must be executable. Without a shebang, name the interpreter, as in `--console 'bash ./console'`. Keep the inner quotation marks for paths containing spaces, as in `--console "'bin/custom console'"`. Otherwise, SymGraph executes the split words directly as a command prefix and appends the dev export arguments. Bare executables resolve through PATH and relative executable paths containing a slash resolve from the selected Symfony directory. Prefix arguments are passed literally. A prefix such as `docker exec container php /app/bin/console` or `ssh host php /app/bin/console` can supply the dev exports while PHP analysis runs on the local files selected by `--project`.

The client looks up `~/.config/symgraph/<project-hash>.json` after canonicalizing the project directory. The hash is the full lowercase BLAKE3 digest of the canonical path bytes. Aliases of one directory share settings, and distinct worktrees have distinct settings. The file holds only the original Console string in the JSON field `console`. A missing file or unavailable absolute home directory falls back to the default. An explicit `--console` or `--no-config` skips the lookup entirely.

Saved settings contain executable input. Use a trusted home configuration directory and save only trusted commands. The client accepts a regular file owned by the current user and writable only by that user. Unreadable, unsafe or invalid saved input produces a sanitized error before dispatch. Saved commands follow the same parsing and script rules as explicit commands.

Pass `--save-config` with an explicit `--console` to save it after the operation and output succeed. `--no-config` can be used with a save. The client publishes the settings by atomic replacement with mode `0600`. Concurrent reads see a complete file or initial absence, and the last successful replacement wins. An operation failure leaves the previous settings in place. If the save fails, the previous settings stay in place and the client returns a sanitized error and a nonzero status. Any output already delivered and any completed daemon action remain in effect. A successful `daemon stop` can save the selection even if the daemon was absent.

Each selection option may appear once. Pass values to `--project` and `--console` in either `--option value` or `--option=value` form. Pass `--no-config` and `--save-config` without values. The selection options apply to both queries, `analyze`, `rebuild` and `daemon stop`. Use matching effective selections on those commands. Results, diagnostics and errors omit the selected root and Console command. The [commands](prototype.md#suggested-commands) that `analyze` and a template query suggest are the exception and show only explicit selection values.

## Cache and working files

Queries, `analyze` and `rebuild` start the daemon on demand. A daemon holds one snapshot in RAM for its canonical Symfony directory, effective Console arguments and the fixed dev environment. The snapshot has all PHP, Twig and Console evidence of one build, the graph joined from it and its PHP target. `analyze` and both queries, [template subjects](prototype.md#uses-of-a-template) included, read nothing else. At admission, the client resolves the committed Git `HEAD^{tree}` independently of the index and working files. A query reuses the snapshot of a matching tree, whatever its PHP target. Different commits with the same tree can share it.

An extraction indexes the working files. Subsequent edits, including staged changes, do not invalidate a cached snapshot. PHP line numbers and byte ranges refer to the indexed files and can drift from the working copy. After local edits, run `symgraph analyze` or `symgraph rebuild` to publish the current working files for subsequent queries, or use `--standalone` to index and query them for one invocation. Standalone queries bypass Git, daemon coordination and cache state. Standalone analysis also bypasses daemon coordination and cache state and samples best-effort Git metadata for its saved report. Rebuild succeeds only after publication.

`symgraph analyze` reads the current working files on every run, so it needs no rebuild after an edit. It replaces the daemon, publishes a new snapshot and reports from exactly this one. It therefore uses the environment of its caller, and so do the queries after it. Its `--php-version` applies to its snapshot. Every other build has the [default target](prototype.md#php-version). An investigation that starts at a finding stays on its data while the effective selection stays the same and until one of these events. If a follow-up query relies on saved settings, changing the effective Console command can select a different daemon and snapshot.

- `analyze` or `rebuild` runs again.
- The committed tree changes. The next query then builds from the current files.
- The daemon ends, for example after its [idle time](#lifecycle). The next query then builds from the current files.

Missing Git or an unavailable committed tree, including an unborn HEAD, sends queries and `analyze` through standalone and makes rebuild fail with a sanitized error. This also applies when the admitted tree becomes unavailable at the daemon's recheck. Automatic fallback is reported on success only with `--diagnostics`.

`analyze` does not depend on the daemon. When the daemon cannot be reached or started, for example because its runtime directory is not permitted, `analyze` runs through standalone, with the reason `daemon_unavailable`. Queries and rebuild fail with a sanitized error in this case, and queries need `--standalone`.

Without a Git tree or a daemon, `analyze` leaves no snapshot, so later queries read the files themselves.

### Changed files

Immediately before an extraction, the daemon records the files under the application directory that Git reports as changed or untracked, each with modification time and size. For each query it asks Git again and counts the files that differ. Only PHP, Twig, YAML and XML files and the Composer manifest of the application count. A staged edit counts like an unstaged one, and staging alone does not count.

When the count is not zero, the answer has the field `changed_files` with it, and the text has a line with the count and the advice to run `symgraph rebuild` or `symgraph analyze`. A failed lookup adds the same advice to its error, because a new class is unknown to the snapshot. Standalone answers and `analyze` read the current files and have neither.

A missing notice proves nothing about these cases.

- Files that Git ignores, such as `vendor`
- The state of the container and of the environment
- A file that was already changed at the build and changed again with the same size and modification time
- A failed Git call

## Admission and indexing

Matching warm queries run concurrently while no replacement is pending. Cold queries, a changed tree and manual rebuild block new reads until earlier readers finish. The daemon releases the old snapshot before extraction. After it, the daemon returns the memory that only the extraction needed to the system. Only the GNU C library supports this. The daemon uses its startup environment for Git calls and extraction. Keep Git, PATH and Symfony environment variables stable across clients. To change the environment, run `symgraph analyze` from the new one, or stop the daemon before the next command. The Console command has no terminal, so it must not ask for input such as a password.

Build groups run in admission order. Queries share the last pending or active group when its tree matches. Rebuild joins a last group with its tree and PHP target only before that group's pre-extraction tree recheck starts. A rebuild arriving between extraction and publication queues another build. For A/B/A, the final A waits behind B and builds its own graph.

The daemon rechecks the admitted tree after reader drain and the release of the old snapshot, immediately before extraction. Keep trusted working inputs stable from this recheck through extraction. If the tree changed, the group fails with a sanitized error before extraction. A failed build fails all its waiters and leaves the cache empty. Later work can retry. Only a complete snapshot is published, and lookup failures leave it available. A failed router or Twig export does not fail a build. It has an effect only on `analyze` and the template query.

## Lifecycle

A private owner-only runtime directory contains a stable Unix socket endpoint per user, canonical Symfony directory, effective Console arguments and dev environment. The default Console arguments retain the legacy root-only endpoint, including when supplied explicitly. Client coordination serializes startup, comparison, replacement, stop and admission for each selection. The client rechecks the endpoint under coordination, resolves the committed tree again after it has started a daemon, and releases coordination before waiting for query or build results.

The framed protocol begins with a stable compatibility and drain exchange. Both the protocol version and an embedded build ID sensitive to binary, graph, producer, embedded skill, locked dependency and `self-update` feature changes must match before application traffic. On mismatch, and for every `analyze`, one client drains the previous daemon, waits for ownership release, starts the current executable with detached user streams and verifies readiness. Queries and builds that the previous daemon has admitted therefore finish before `analyze` extracts, and two `analyze` runs for one selection follow each other. Before initiating such a drain or a startup, that client verifies that its running executable still matches the installed executable. An inconclusive check fails without taking the lifecycle action, and `analyze` then runs through standalone. This prevents a delayed client from displacing the daemon after an atomic binary update. Stale endpoint recovery requires establishing that no live daemon owns it.

Stop drains the daemon for the selected application and Console command even when Git is unavailable and succeeds if the daemon is absent. Drain closes admission and waits for all admitted work, including queued builds, through response delivery before cleaning up the endpoint. Startup and transport failures return sanitized errors without replaying an operation that may already have been dispatched. Only `analyze` runs through standalone instead when the failure precedes the dispatch.

The daemon exits after 15 continuous minutes of idle time. The interval begins at readiness and starts again after the last admitted work finishes, including queued builds and response delivery attempts. The daemon defers expiry while a client holds coordination for the selection. The next daemon-backed operation starts a new daemon and extracts the current working files.

The CLI is the agent interface. This release excludes service installation, MCP, file watching, local change tracking and persistent cache storage. Run `symgraph --skill` to read the [embedded agent instructions](../skills/symgraph/SKILL.md) without starting a daemon.

## Command output

Version display, help and argument validation run before project or daemon work. `-h` or `--help` anywhere in the arguments prints the help of the named command, or of the program when none is named, and nothing else is validated or run. Control commands accept the selection options and one optional `--diagnostics` and `--json` flag each. `daemon stop` and `rebuild` produce empty stdout. `history` lists, reads or compares [saved reports](prototype.md#analysis-history) locally and uses `--diagnostics` to report total timing. `analyze` accepts the same options and `--php-version X.Y[.Z]`, and rejects query options and operands. The PHP target is local to the analysis and its snapshot. Only `analyze` accepts `--php-version`. Its [report](prototype.md#analyze) goes to stdout. Query operands, `--limit`, `--offset` and `--standalone` are query-only. Only `usages` of a method or function accepts `--arg INDEX=VALUE` or `--arg=INDEX=VALUE`. A [replaced command](prototype.md#example-invocations) fails with the name of its successor, also with `--help`. In all execution modes, filtered queries must fit the 1 MiB encoded request limit, accounting for a 64-character Git tree ID. Validation happens before project work. Successful commands are silent on stderr by default, except for the [update notice](#update-check-and-self-update) of a `self-update` build or a warning when automatic history publication or pruning fails. Successful diagnostics of queries and `analyze` preserve the existing JSON fields and add execution mode, cache outcome and applicable startup, restart or fallback reason. Timings cover only phases that ran, with the client measuring total time. The client renders the text from the JSON answer, so the daemon and the protocol do not depend on the output format. The same snapshot yields the same analysis report and query results through the socket and in standalone mode, apart from query `changed_files` and its text line or error advice. Each saved analysis run gets its own history ID.

## Update check and self-update

The Cargo feature `self-update` adds the `update` command, the update check and its notice. It is off by default and on in release executables.

Every command that passes argument validation, except `update`, reads the state record in `$XDG_STATE_HOME/symgraph`, by default `~/.local/state/symgraph`. When the record names a release newer than the running version, the command prints one line on stderr with that version and `symgraph update`. Stdout, the exit status and the other stderr lines stay the same. `--help`, `--skill`, `--version` and the daemon neither check nor print the notice.

When the last attempt is 24 hours old, the command starts a detached check process and does not wait for it. That process is the only writer of the record. It holds an exclusive lock while it rereads the record, stores the attempt time, sends one request to GitHub and stores the result. Failed attempts count, and a failed request keeps the release already known. If the attempt time cannot be stored, no request is sent. A missing or unreadable record or an attempt time in the future makes a check due. Setting the clock back can therefore cause an earlier request. The request ends within 30 seconds, and every failure is silent. A non-empty `SYMGRAPH_NO_UPDATE_CHECK` disables the check and the notice.

`symgraph update` accepts only the option `--check`. Without it, the command downloads the executable for its own target and the checksum from the tag of the latest release, and installs them only when that release is newer. Before the atomic rename it verifies the checksum, that the new executable runs on this system with `--version`, and that the installed executable is still the running one. The permission mode and symbolic links to the executable are kept. A failure prints the reason on stderr, exits with a nonzero status and leaves the executable unchanged. The command contacts no daemon. The next daemon-backed command restarts a running daemon through the build ID mismatch.

`symgraph update --check` sends one request for the latest release and prints on stdout whether it is newer. The exit status is zero in both cases. It installs nothing, and it neither reads nor writes the state record, so `SYMGRAPH_NO_UPDATE_CHECK` and the daily interval do not apply to it. The request ends within 30 seconds, and a failure is reported like one of `symgraph update`.

Requests honor the standard proxy variables such as `HTTPS_PROXY`. No option or variable changes the release origin.

## Acceptance

- Compare cold, warm and standalone query results and errors on synthetic roots.
- Verify same-tree reuse, ignored local edits, forced rebuild, changed-tree invalidation and recovery from failed extraction.
- Rebuild after extraction but before publication and check that the rebuild and subsequent query see fresh facts.
- Verify concurrent readers, reader drain and shared build success and failure, including retries.
- Change or remove the tree while a build waits for readers and verify recheck behavior. In A/B/A, verify that the final A builds fresh even when B fails.
- Verify root isolation, standalone fallback without Git and stop without Git.
- Exercise concurrent startup, protocol and build mismatches, single replacement, active work draining and stale endpoint recovery through real local processes and sockets.
- Delay an old client across atomic binary replacement and verify that it cannot displace the replacement daemon.
- Stop and restart, and run `analyze`, with a changed environment and verify that Console extraction and the next query use the new environment.
- Run `analyze` after an edit and verify that the following queries are cache hits that show the edit.
- Run `analyze` without a usable daemon and verify the same report. End the daemon during an `analyze` and verify the error.
- Commit while `analyze` waits for the previous daemon and verify that it reports from the new tree.
- Change files after a build and verify the count of changed files in answers and errors.
- Verify silent normal success, exact query stdout, empty control stdout and opt-in diagnostics.
- Check dependency directions across the binary, graph and producer crates.
