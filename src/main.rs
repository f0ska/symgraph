use std::env;
use std::io::{self, Write};
use std::num::NonZeroUsize;
use std::path::Path;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use protocol::{Operation, Output, Query};
use serde_json::json;

mod application;
mod client;
mod daemon;
mod project;
mod protocol;
mod runtime;

const HELP: &str = r#"SymGraph — explore PHP and Symfony dependencies

Run queries from the Symfony application root.
  symgraph references <subject>     Find direct uses and registrations
  symgraph dependencies <subject>   Find outgoing dependencies
  symgraph callers <callable>       Find direct PHP calls

Use a fully qualified PHP name, 'service:<id>' or 'event:<key>'.
  symgraph callers 'App\Repository\OrderRepository::save' --limit 10

Query options
  --arg INDEX=VALUE  Require an exact known string at a zero-based position (callers only, repeatable)
  --limit N       Return at most N occurrences (default 50)
  --offset N      Skip the first N occurrences (default 0)
  --standalone    Read current files once without using the daemon
  --diagnostics   Show coverage and timings on stderr

A filtered result excludes sites where a required positional string is unknown.

The daemon starts on demand. Local edits do not refresh the graph.
  symgraph rebuild       Refresh the graph from current files
  symgraph daemon stop   Finish pending work and stop the daemon

  -h, --help      Show this help
  --version       Show version information

For coding agents, run symgraph --skill to print the embedded SKILL.md.
"#;
const SKILL: &str = include_str!("../skills/symgraph/SKILL.md");

enum Command {
    Query {
        operation: Operation,
        standalone: bool,
    },
    Rebuild,
    Stop,
}

struct Invocation {
    command: Command,
    diagnostics: bool,
}

fn arguments(args: impl IntoIterator<Item = String>) -> Result<Invocation, &'static str> {
    let mut operands = Vec::new();
    let mut limit = None;
    let mut offset = None;
    let mut argument_filters = Vec::new();
    let mut diagnostics = false;
    let mut standalone = false;
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        let filter = if arg == "--arg" {
            Some(args.next().ok_or("missing --arg value")?)
        } else {
            arg.strip_prefix("--arg=").map(str::to_owned)
        };
        if let Some(filter) = filter {
            let (index, value) = filter.split_once('=').ok_or("--arg requires INDEX=VALUE")?;
            if index.is_empty() || !index.bytes().all(|byte| byte.is_ascii_digit()) {
                return Err("--arg index must be a nonnegative decimal integer");
            }
            let index = index.parse().map_err(|_| "--arg index is out of range")?;
            argument_filters.push((index, value.to_owned()));
            continue;
        }
        let value = if arg == "--limit" {
            Some(args.next().ok_or("missing --limit value")?)
        } else {
            arg.strip_prefix("--limit=").map(str::to_owned)
        };
        if let Some(value) = value {
            if limit.is_some() {
                return Err("duplicate --limit");
            }
            limit = Some(
                value
                    .parse()
                    .map_err(|_| "--limit must be a positive integer")?,
            );
            continue;
        }
        let value = if arg == "--offset" {
            Some(args.next().ok_or("missing --offset value")?)
        } else {
            arg.strip_prefix("--offset=").map(str::to_owned)
        };
        if let Some(value) = value {
            if offset.is_some() {
                return Err("duplicate --offset");
            }
            offset = Some(
                value
                    .parse()
                    .map_err(|_| "--offset must be a nonnegative integer")?,
            );
        } else if arg == "--diagnostics" {
            if diagnostics {
                return Err("duplicate --diagnostics");
            }
            diagnostics = true;
        } else if arg == "--standalone" {
            if standalone {
                return Err("duplicate --standalone");
            }
            standalone = true;
        } else if arg.starts_with("--") {
            return Err("unknown option");
        } else {
            operands.push(arg);
        }
    }
    let command = match operands
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        ["rebuild"] => Some(Command::Rebuild),
        ["daemon", "stop"] => Some(Command::Stop),
        _ => None,
    };
    if let Some(command) = command {
        if limit.is_some() || offset.is_some() || standalone || !argument_filters.is_empty() {
            return Err("control commands accept only --diagnostics");
        }
        return Ok(Invocation {
            command,
            diagnostics,
        });
    }
    let [query, subject] = operands.as_slice() else {
        return Err(
            "usage: symgraph <references|dependencies|callers> <subject> [--limit N] [--offset N] [--diagnostics] [--standalone]",
        );
    };
    let query = match query.as_str() {
        "references" => Query::References,
        "dependencies" => Query::Dependencies,
        "callers" => Query::Callers,
        _ => return Err("unknown query"),
    };
    if !matches!(query, Query::Callers) && !argument_filters.is_empty() {
        return Err("--arg is only accepted by callers");
    }
    if subject.is_empty() || subject.starts_with("--") {
        return Err("invalid subject");
    }
    let filtered = !argument_filters.is_empty();
    let operation = Operation::Query {
        query,
        subject: subject.clone(),
        limit: limit.unwrap_or(NonZeroUsize::new(50).unwrap()),
        offset: offset.unwrap_or_default(),
        argument_filters,
        diagnostics,
    };
    if filtered {
        // Allow either supported Git object ID size without inspecting the project.
        let request = protocol::Request::new("0".repeat(64), operation.clone());
        let bytes = serde_json::to_vec(&request).map_err(|_| "cannot encode query request")?;
        if bytes.len() > daemon::REQUEST_LIMIT as usize {
            return Err("filtered query exceeds the request size limit");
        }
    }
    Ok(Invocation {
        command: Command::Query {
            operation,
            standalone,
        },
        diagnostics,
    })
}

fn timing(phase: &str, elapsed: Duration) {
    eprintln!("timing {phase} {:.6}s", elapsed.as_secs_f64());
}

fn run(start: Instant) -> Result<(), String> {
    let args = env::args_os()
        .skip(1)
        .map(|arg| arg.into_string().map_err(|_| "arguments must be UTF-8"))
        .collect::<Result<Vec<_>, _>>()?;
    if let [option] = args.as_slice() {
        let text = match option.as_str() {
            "-h" | "--help" => Some(HELP),
            "--skill" => Some(SKILL),
            "--version" => Some(concat!(
                "symgraph ",
                env!("CARGO_PKG_VERSION"),
                " (Mago 1.68.0)\n"
            )),
            _ => None,
        };
        if let Some(text) = text {
            return io::stdout()
                .lock()
                .write_all(text.as_bytes())
                .map_err(|_| "cannot write CLI information".into());
        }
    }
    if let [command, ticket] = args.as_slice()
        && command == daemon::INVOCATION
    {
        let root = env::current_dir().map_err(|_| "application root unavailable")?;
        return daemon::run(&root, ticket).map_err(|_| "daemon runtime failed".into());
    }
    let Invocation {
        command,
        diagnostics,
    } = arguments(args)?;
    let result = (|| {
        let root = env::current_dir().map_err(|_| "application root unavailable")?;
        match command {
            Command::Query {
                operation,
                standalone: true,
            } => run_standalone(&root, operation, None),
            Command::Query {
                operation,
                standalone: false,
            } => {
                let root = root
                    .canonicalize()
                    .map_err(|_| "application root unavailable")?;
                match client::execute(&root, operation.clone())? {
                    client::Execution::TreeUnavailable => {
                        run_standalone(&root, operation, Some("git_tree_unavailable"))
                    }
                    client::Execution::Daemon(response, reason) => match response.output {
                        Output::TreeUnavailable => {
                            run_standalone(&root, operation, Some("git_tree_unavailable"))
                        }
                        output => present(
                            output,
                            response.timings,
                            diagnostics,
                            "daemon",
                            response.cache.as_deref(),
                            reason,
                        ),
                    },
                }
            }
            Command::Rebuild => {
                let root = root
                    .canonicalize()
                    .map_err(|_| "application root unavailable")?;
                match client::execute(&root, Operation::Rebuild)? {
                    client::Execution::TreeUnavailable => {
                        Err("committed Git tree unavailable".into())
                    }
                    client::Execution::Daemon(response, reason) => present(
                        response.output,
                        response.timings,
                        diagnostics,
                        "daemon",
                        response.cache.as_deref(),
                        reason,
                    ),
                }
            }
            Command::Stop => {
                let root = root
                    .canonicalize()
                    .map_err(|_| "application root unavailable")?;
                let status = client::stop(&root)?;
                if diagnostics {
                    print_diagnostics(
                        json!({ "execution_mode": "daemon", "daemon_status": status }),
                        None,
                        None,
                    );
                }
                Ok(())
            }
        }
    })();
    if diagnostics {
        timing("total", start.elapsed());
    }
    result
}

fn run_standalone(root: &Path, operation: Operation, fallback: Option<&str>) -> Result<(), String> {
    let Operation::Query { diagnostics, .. } = operation else {
        unreachable!("standalone is query-only");
    };
    let mut timings = Vec::new();
    let output = match application::build(root, &mut timings)
        .and_then(|graph| application::query(&graph, &operation, &mut timings))
    {
        Ok(result) => Output::Query {
            stdout: result.stdout,
            diagnostics: result.diagnostics,
        },
        Err(error) => Output::Failed(error),
    };
    present(
        output,
        timings,
        diagnostics,
        "standalone",
        Some("bypassed"),
        fallback,
    )
}

fn present(
    output: Output,
    timings: impl IntoIterator<Item = (impl AsRef<str>, Duration)>,
    diagnostics: bool,
    mode: &str,
    cache: Option<&str>,
    reason: Option<&str>,
) -> Result<(), String> {
    if diagnostics {
        for (phase, elapsed) in timings {
            timing(phase.as_ref(), elapsed);
        }
    }
    match output {
        Output::Query {
            stdout,
            diagnostics: data,
        } => {
            if let Some(data) = data {
                let mut data: serde_json::Value =
                    serde_json::from_str(&data).map_err(|_| "invalid query diagnostics")?;
                data["execution_mode"] = json!(mode);
                print_diagnostics(data, cache, reason);
            }
            io::stdout()
                .lock()
                .write_all(stdout.as_bytes())
                .map_err(|_| "cannot write query result".into())
        }
        Output::Rebuilt => {
            if diagnostics {
                print_diagnostics(json!({ "execution_mode": mode }), cache, reason);
            }
            Ok(())
        }
        Output::TreeUnavailable => Err("committed Git tree unavailable".into()),
        Output::Failed(error) => Err(error),
    }
}

fn print_diagnostics(mut data: serde_json::Value, cache: Option<&str>, reason: Option<&str>) {
    if let Some(cache) = cache {
        data["cache_outcome"] = json!(cache);
    }
    if let Some(reason) = reason {
        data["reason"] = json!(reason);
    }
    eprintln!("diagnostics {data}");
}

fn main() -> ExitCode {
    match run(Instant::now()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("{message}");
            ExitCode::FAILURE
        }
    }
}
