# SymGraph daemon and CLI

Run SymGraph on Linux with an installed executable and the prerequisites in the [CLI specification](prototype.md). The binary serves as both CLI and daemon. Queries preserve the CLI’s extraction, lookup and result contracts. `symgraph analyze` and `symgraph references 'template:<name>'` run without the daemon.

```sh
symgraph references 'App\EventListener\OrderListener::onOrderCreated'
symgraph dependencies 'event:App\Event\OrderCreated' --diagnostics
symgraph callers 'App\Repository\OrderRepository::save' --standalone
symgraph rebuild
symgraph daemon stop
```

## Application selection

Pass `--project DIR` to select the local Symfony application directory, which can be a Git repository root or a subdirectory. The default is the caller's current directory. SymGraph canonicalizes the selection and uses it for PHP and Composer inputs, Git discovery and the Console process working directory.

Pass `--console CMD` as one CLI argument to select a trusted Console invocation. The default is `php bin/console`. A single parsed word containing a slash is treated as a script path. SymGraph runs the script with `php`, unless its first line is a shebang that names another interpreter. Such a script, for example a Bash wrapper passed as `--console ./console`, is executed directly and must be executable. Without a shebang, name the interpreter, as in `--console 'bash ./console'`. Keep the inner quotation marks for paths containing spaces, as in `--console "'bin/custom console'"`. Otherwise, SymGraph executes the split words directly as a command prefix and appends the dev export arguments. Bare executables resolve through PATH and relative executable paths containing a slash resolve from the selected Symfony directory. Prefix arguments are passed literally. A prefix such as `docker exec container php /app/bin/console` or `ssh host php /app/bin/console` can supply the dev exports while PHP analysis runs on the local files selected by `--project`.

Each selection option may appear once, in either `--option value` or `--option=value` form. The selection options also apply to `analyze`. Use matching selections on queries, rebuild and daemon stop. The selected root and Console command are omitted from results, diagnostics and errors, except in the [commands](prototype.md#suggested-commands) that `analyze` and a template query suggest.

## Cache and working files

The default query starts the daemon on demand. A daemon holds one graph in RAM for its canonical Symfony directory, effective Console arguments and the fixed dev environment. At admission, the client resolves the committed Git `HEAD^{tree}` independently of the index and working files. A matching tree can reuse the graph. Different commits with the same tree can share it.

An extraction indexes the working files. Subsequent edits, including staged changes, do not invalidate a cached graph. PHP line numbers and byte ranges refer to the indexed files and can drift from the working copy. After local edits, run `symgraph rebuild` to publish the current working files for subsequent queries, or use `--standalone` to index and query them for one invocation. Standalone bypasses Git, daemon coordination and cache state. Rebuild succeeds only after publication.

`symgraph analyze` reads the current working files on every run, so it needs no rebuild after an edit. It extracts PHP, Twig and Console facts in its own process, contacts no daemon, reads no Git state and leaves the cached graph unchanged. `symgraph references 'template:<name>'` works in the same way, because the cached graph has no template names, Twig files or routes. It accepts `--standalone` without effect.

Missing Git or an unavailable committed tree, including an unborn HEAD, sends queries through standalone and makes rebuild fail with a sanitized error. This also applies when the admitted tree becomes unavailable at the daemon's recheck. Automatic fallback is reported on successful queries only with `--diagnostics`.

## Admission and indexing

Matching warm queries run concurrently while no replacement is pending. Cold queries, a changed tree and manual rebuild block new reads until earlier readers finish. The daemon releases the old graph before extraction. It uses its startup environment for Git rechecks and extraction. Keep Git, PATH and Symfony environment variables stable across clients. To change the environment, stop the daemon before running the next command from the new environment.

Build groups run in admission order. Queries share the last pending or active group when its tree matches. Rebuild joins a matching last group only before that group's pre-extraction tree recheck starts. A rebuild arriving between extraction and publication queues another build. For A/B/A, the final A waits behind B and builds its own graph.

The daemon rechecks the admitted tree after reader drain and graph release, immediately before extraction. Keep trusted working inputs stable from this recheck through extraction. If the tree changed, the group fails with a sanitized error before extraction. A failed build fails all its waiters and leaves the cache empty. Later work can retry. Only a complete graph is published, and lookup failures leave the published graph available.

## Lifecycle

A private owner-only runtime directory contains a stable Unix socket endpoint per user, canonical Symfony directory, effective Console arguments and dev environment. The default Console arguments retain the legacy root-only endpoint, including when supplied explicitly. Client coordination serializes startup, comparison, replacement, stop and admission for each selection. The client rechecks the endpoint under coordination and releases coordination before waiting for query or build results.

The framed protocol begins with a stable compatibility and drain exchange. Both the protocol version and an embedded build ID sensitive to binary, graph, producer, embedded skill, locked dependency and `self-update` feature changes must match before application traffic. On mismatch, one client drains the previous daemon, waits for ownership release, starts the current executable with detached user streams and verifies readiness. Before initiating a mismatch drain or startup, that client verifies that its running executable still matches the installed executable. An inconclusive check fails without taking the lifecycle action. This prevents a delayed client from displacing the daemon after an atomic binary update. Stale endpoint recovery requires establishing that no live daemon owns it.

Stop drains the daemon for the selected application and Console command even when Git is unavailable and succeeds if the daemon is absent. Drain closes admission and waits for all admitted work, including queued builds, through response delivery before cleaning up the endpoint. Startup and transport failures return sanitized errors without replaying an operation that may already have been dispatched.

The daemon exits after 15 continuous minutes of idle time. The interval begins at readiness and starts again after the last admitted work finishes, including queued builds and response delivery attempts. The daemon defers expiry while a client holds coordination for the selection. The next daemon-backed operation starts a new daemon and extracts the current working files.

The CLI is the agent interface. This release excludes service installation, MCP, file watching, local change tracking and persistent cache storage. Run `symgraph --skill` to read the [embedded agent instructions](../skills/symgraph/SKILL.md) without starting a daemon.

## Command output

Version display, help and argument validation run before project or daemon work. `-h` or `--help` anywhere in the arguments prints the help of the named command, or of the program when none is named, and nothing else is validated or run. Control commands accept the selection options and one optional `--diagnostics` and `--json` flag each. They produce empty stdout. `analyze` accepts the same options and `--php-version X.Y[.Z]`, and rejects query options and operands. The only other command that accepts `--php-version` is `references` with a `template:` subject. Its [report](prototype.md#analyze) goes to stdout. Query operands, `--limit`, `--offset` and `--standalone` are query-only. Only `callers` accepts `--arg INDEX=VALUE` or `--arg=INDEX=VALUE`. In all execution modes, filtered queries must fit the 1 MiB encoded request limit, accounting for a 64-character Git tree ID. Validation happens before project work. Successful commands are silent on stderr by default, except for the [update notice](#update-check-and-self-update) of a `self-update` build. Successful query diagnostics preserve the existing JSON fields and add execution mode, cache outcome and applicable startup, restart or fallback reason. Timings cover only phases that ran, with the client measuring total time. The client renders the text from the JSON answer, so the daemon and the protocol do not depend on the output format. Query output is identical for the same graph whether the client receives the answer through the socket or produces it standalone.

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
- Stop and restart with a changed environment and verify that Console extraction uses the new environment.
- Verify silent normal success, exact query stdout, empty control stdout and opt-in diagnostics.
- Check dependency directions across the binary, graph and producer crates.
