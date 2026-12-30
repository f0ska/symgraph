use std::env;
use std::io::{self, Write};
use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use project::{DEFAULT_CONSOLE, Selection};
use protocol::{Operation, Output, Query};
use serde_json::json;
use symgraph_php::TargetVersion;

mod application;
mod client;
mod daemon;
mod project;
mod protocol;
mod runtime;
#[cfg(feature = "self-update")]
mod update;

const HELP: &str = r#"SymGraph — explore PHP and Symfony dependencies

Select the local Symfony application directory and its trusted Console command.
  --project DIR   Symfony application directory (default current directory)
  --console CMD   Quoted script path or command prefix (default "php bin/console")

Use the same selection for every command.

  symgraph references <subject>     Find uses, registrations and possible dispatch origins
  symgraph dependencies <subject>   Find outgoing dependencies
  symgraph callers <callable>       Find direct PHP calls
  symgraph origins <callable>       Find dispatches for registered listeners and message handlers

  symgraph analyze                  Check current files for broken links, entity null mismatches,
                                    certain PHP errors and deprecated PHP

Use a fully qualified PHP name, 'service:<id>', 'event:<key>' or 'message:<key>'.
The 'event:<key>' subject selects the default dispatcher.
Each indexed additional dispatcher costs one extra Console export per build.
Message references show direct dispatches and possible origins through one PHP wrapper across buses.
Message dependencies show configured handlers and sender routes.
Messenger origins match registered type and wildcard keys on a confirmed bus.
Messenger facts describe dispatch sites and configuration. Runtime delivery requires separate evidence.
Use the PHP callable name to find dispatch sites for a listener or message handler.
  symgraph origins 'App\EventListener\OrderListener::onOrderCreated'
  symgraph callers 'App\Repository\OrderRepository::save' --limit 10

Query options
  --arg INDEX=VALUE  Require an exact known string at a zero-based position (callers only, repeatable)
  --limit N       Return at most N occurrences (default 50)
  --offset N      Skip the first N occurrences (default 0)
  --standalone    Read current files once without using the daemon
  --diagnostics   Show coverage and timings on stderr

A filtered result excludes sites where a required positional string is unknown.

Checks
  analyze reads current files in its own process and takes no subject or query options.
  --php-version X.Y[.Z]  Analyze PHP for this version (default the newest that Mago knows)
  The route check covers PHP calls and the path and url functions in Twig templates.
  The workflow check covers application listeners of workflow.* events.
  The event class check covers application listeners of event classes that are never constructed.
  The deprecation check covers deprecated PHP in application files.
  The entity nullability check covers Doctrine attribute mappings that allow null where PHP rejects it.
  The certain error check covers a few PHP errors that occur whenever the code runs.
  A confirmed finding names something absent from the dev exports or throws whenever it runs.
  A possible finding needs a search before you act on it.
  A deprecated finding works now and must change in a later PHP migration.
  The exit status is zero whenever a report is produced, with or without findings.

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
    Analyze(TargetVersion),
    Rebuild,
    Stop,
}

struct Invocation {
    command: Command,
    project: PathBuf,
    console: Vec<String>,
    diagnostics: bool,
}

fn arguments(args: impl IntoIterator<Item = String>) -> Result<Invocation, &'static str> {
    let mut operands = Vec::new();
    let mut limit = None;
    let mut offset = None;
    let mut argument_filters = Vec::new();
    let mut diagnostics = false;
    let mut standalone = false;
    let mut project = None;
    let mut console = None;
    let mut php_version = None;
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        let (option, inline) = arg.split_once('=').unwrap_or((&arg, ""));
        if let Some((slot, duplicate, missing)) = match option {
            "--project" => Some((
                &mut project,
                "duplicate --project",
                "missing or empty --project value",
            )),
            "--console" => Some((
                &mut console,
                "duplicate --console",
                "missing or empty --console value",
            )),
            "--php-version" => Some((
                &mut php_version,
                "duplicate --php-version",
                "missing or empty --php-version value",
            )),
            _ => None,
        } {
            if slot.is_some() {
                return Err(duplicate);
            }
            let value = if arg == option {
                args.next()
                    .filter(|value| !value.starts_with("--") && value != "-h")
            } else {
                Some(inline.to_owned())
            };
            *slot = Some(value.filter(|value| !value.is_empty()).ok_or(missing)?);
            continue;
        }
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
    let project = PathBuf::from(project.as_deref().unwrap_or("."));
    let console = match console {
        Some(value) => shlex::split(&value)
            .filter(|words| words.first().is_some_and(|word| !word.is_empty()))
            .ok_or("invalid --console command")?,
        None => DEFAULT_CONSOLE.map(str::to_owned).into(),
    };
    let target = php_version
        .as_deref()
        .map(str::parse::<TargetVersion>)
        .transpose()
        .map_err(|()| "--php-version must be X.Y or X.Y.Z")?;
    let command = match operands
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        ["analyze"] => Some(Command::Analyze(target.unwrap_or_default())),
        ["analyze", ..] => return Err("analyze does not accept a subject"),
        ["rebuild"] => Some(Command::Rebuild),
        ["daemon", "stop"] => Some(Command::Stop),
        _ => None,
    };
    if target.is_some() && !matches!(command, Some(Command::Analyze(_))) {
        return Err("--php-version is only accepted by analyze");
    }
    if let Some(command) = command {
        if limit.is_some() || offset.is_some() || standalone || !argument_filters.is_empty() {
            return Err(if matches!(command, Command::Analyze(_)) {
                "analyze does not accept query options"
            } else {
                "control commands do not accept query options"
            });
        }
        return Ok(Invocation {
            command,
            project,
            console,
            diagnostics,
        });
    }
    let [query, subject] = operands.as_slice() else {
        return Err(
            "usage: symgraph analyze [--php-version X.Y[.Z]] [--diagnostics] | symgraph <references|dependencies|callers|origins> <subject> [--limit N] [--offset N] [--diagnostics] [--standalone]",
        );
    };
    let query = match query.as_str() {
        "references" => Query::References,
        "dependencies" => Query::Dependencies,
        "callers" => Query::Callers,
        "origins" => Query::Origins,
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
        project,
        console,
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
            let mut stdout = io::stdout().lock();
            let written = stdout.write_all(text.as_bytes());
            #[cfg(feature = "self-update")]
            let written = written.and_then(|()| match option.as_str() {
                "-h" | "--help" => stdout.write_all(update::HELP.as_bytes()),
                _ => Ok(()),
            });
            return written.map_err(|_| "cannot write CLI information".into());
        }
    }
    if let [command, ticket, program, rest @ ..] = args.as_slice()
        && command == daemon::INVOCATION
    {
        let root = env::current_dir().map_err(|_| "application root unavailable")?;
        let selection = Selection {
            root,
            console: std::iter::once(program).chain(rest).cloned().collect(),
        };
        return daemon::run(&selection, ticket).map_err(|_| "daemon runtime failed".into());
    }
    #[cfg(feature = "self-update")]
    match args.as_slice() {
        [option] if option == update::CHECK_INVOCATION => {
            update::run_check();
            return Ok(());
        }
        [command] if command == "update" => return update::run(),
        [command, ..] if command == "update" => {
            return Err("update does not accept options or operands".into());
        }
        _ => {}
    }
    let Invocation {
        command,
        project,
        console,
        diagnostics,
    } = arguments(args)?;
    #[cfg(feature = "self-update")]
    update::on_launch();
    let result = (|| {
        let root = project
            .canonicalize()
            .map_err(|_| "application root unavailable")?;
        if !root.is_dir() {
            return Err("application root unavailable".into());
        }
        let console = project::console_command(&root, console);
        let selection = Selection { root, console };
        match command {
            Command::Query {
                operation,
                standalone: true,
            } => run_standalone(&selection, operation, None),
            Command::Query {
                operation,
                standalone: false,
            } => match client::execute(&selection, operation.clone())? {
                client::Execution::TreeUnavailable => {
                    run_standalone(&selection, operation, Some("git_tree_unavailable"))
                }
                client::Execution::Daemon(response, reason) => match response.output {
                    Output::TreeUnavailable => {
                        run_standalone(&selection, operation, Some("git_tree_unavailable"))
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
            },
            Command::Analyze(target) => run_analysis(&selection, target, diagnostics),
            Command::Rebuild => match client::execute(&selection, Operation::Rebuild)? {
                client::Execution::TreeUnavailable => Err("committed Git tree unavailable".into()),
                client::Execution::Daemon(response, reason) => present(
                    response.output,
                    response.timings,
                    diagnostics,
                    "daemon",
                    response.cache.as_deref(),
                    reason,
                ),
            },
            Command::Stop => {
                let status = client::stop(&selection)?;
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

fn run_standalone(
    selection: &Selection,
    operation: Operation,
    fallback: Option<&str>,
) -> Result<(), String> {
    let Operation::Query { diagnostics, .. } = operation else {
        unreachable!("standalone is query-only");
    };
    let mut timings = Vec::new();
    let output = match application::build(selection, &mut timings)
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

fn run_analysis(
    selection: &Selection,
    target: TargetVersion,
    diagnostics: bool,
) -> Result<(), String> {
    let mut timings = Vec::new();
    let output = match application::analyze(selection, target, &mut timings) {
        Ok(result) => Output::Query {
            stdout: result.stdout,
            diagnostics: result.diagnostics.filter(|_| diagnostics),
        },
        Err(error) => Output::Failed(error),
    };
    present(output, timings, diagnostics, "standalone", None, None)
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
