# Deferred work

Graph coverage remains the current priority. These items are future investigations.

## Performance

- [ ] Measure how much memory the published graph retains separately from temporary PHP analysis allocations.
- [ ] Compare in-process indexing with a short-lived child process that builds and transfers the graph. Measure indexing time, transfer overhead, combined peak memory and idle daemon memory on the same inputs.
- [ ] Measure concurrent project usage before deciding whether a shared daemon or a memory limit is warranted.

## Correctness and deprecations

Prioritize upgrade risks. Combine PHP and Twig analysis with Symfony configuration and graph evidence. Exclude formatting, style checks and team conventions.

- [ ] Trace deprecated PHP symbols, Symfony services and aliases, configuration options and Twig functions, filters and tags to application code. Distinguish direct uses from potential exposure through wrappers.
- [ ] Report the affected package, deprecation version, removal version and replacement when supported by evidence. Keep unknown versions explicit. Evaluate filtering by package and target version.
- [ ] Distinguish static findings from deprecations observed at runtime. Preserve source locations and coverage limits when grouping duplicate reports.
- [ ] Detect broken service references, incompatible arguments, invalid listener or handler registrations, and missing routes, templates or Twig callables. Require sufficient coverage before reporting a missing dependency as an error.
