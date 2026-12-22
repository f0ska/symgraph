# Project conventions

- When completing a functional block, update [the backlog](docs/backlog.md) in the same change to record the delivered scope and remaining priorities.

## Code organization

### Finding related code

- Name modules and files after the behavior they own, using the terms contributors would search for in a task.
- Keep code that usually changes together close together.
- Keep the path from a feature’s entry point to its implementation and tests easy to follow.

### Module boundaries

- Make each module’s contract clear enough for callers to use it without tracing its implementation.
- Avoid layers that only forward calls.
- Never split a file solely to meet a line count.

## PHP analysis

- Before adding or changing PHP analysis, check what the [pinned Mago version](crates/php/Cargo.toml) already provides through its APIs, analysis artifacts and hooks.
- Reuse Mago’s results where available.
- Limit custom analysis to confirmed gaps.
