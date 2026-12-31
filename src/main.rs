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
mod help;
mod hints;
mod project;
mod protocol;
mod runtime;
mod text;
#[cfg(feature = "self-update")]
mod update;

const SKILL: &str = include_str!("../skills/symgraph/SKILL.md");

/// The start of a subject that is a Twig template.
const TEMPLATE: &str = "template:";

enum Command {
    Query {
        operation: Operation,
        standalone: bool,
    },
    /// Finds the uses of a Twig template in the current files.
    TemplateUses {
        /// The text after `template:`.
        template: String,
        target: TargetVersion,
        limit: NonZeroUsize,
    },
    Analyze(TargetVersion),
    Rebuild,
    Stop,
}

struct Invocation {
    command: Command,
    project: PathBuf,
    console: Vec<String>,
    /// The given `--project` and `--console` options.
    selection: Vec<(&'static str, String)>,
    php_version: Option<String>,
    presentation: Presentation,
}

/// How a command prints its result.
#[derive(Clone, Copy)]
struct Presentation {
    diagnostics: bool,
    json: bool,
    /// The offset of the page in a query answer.
    offset: usize,
}

fn arguments(args: impl IntoIterator<Item = String>) -> Result<Invocation, &'static str> {
    let mut operands = Vec::new();
    let mut limit = None;
    let mut offset = None;
    let mut argument_filters = Vec::new();
    let mut diagnostics = false;
    let mut json = false;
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
        } else if arg == "--json" {
            if json {
                return Err("duplicate --json");
            }
            json = true;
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
    let presentation = Presentation {
        diagnostics,
        json,
        offset: offset.unwrap_or_default(),
    };
    let selection = [("--project", &project), ("--console", &console)]
        .into_iter()
        .filter_map(|(option, value)| Some((option, value.clone()?)))
        .collect();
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
    let template = match operands.as_slice() {
        [_, subject] if command.is_none() => subject.strip_prefix(TEMPLATE).map(str::to_owned),
        _ => None,
    };
    if target.is_some() && !matches!(command, Some(Command::Analyze(_))) && template.is_none() {
        return Err("--php-version is only accepted by analyze and references template:<name>");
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
            selection,
            php_version,
            presentation,
        });
    }
    let [query, subject] = operands.as_slice() else {
        return Err(
            "usage: symgraph analyze [--php-version X.Y[.Z]] [--diagnostics] [--json] | symgraph <references|dependencies|callers|origins> <subject> [--limit N] [--offset N] [--diagnostics] [--json] [--standalone] | symgraph references template:<name> [--php-version X.Y[.Z]] [--limit N] [--offset N] [--diagnostics] [--json]",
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
    let limit = limit.unwrap_or(NonZeroUsize::new(50).unwrap());
    if let Some(template) = template {
        if !matches!(query, Query::References) {
            return Err("only references accepts template:<name>");
        }
        return Ok(Invocation {
            command: Command::TemplateUses {
                template,
                target: target.unwrap_or_default(),
                limit,
            },
            project,
            console,
            selection,
            php_version,
            presentation,
        });
    }
    let filtered = !argument_filters.is_empty();
    let operation = Operation::Query {
        query,
        subject: subject.clone(),
        limit,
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
        selection,
        php_version,
        presentation,
    })
}

fn timing(phase: &str, elapsed: Duration) {
    eprintln!("timing {phase} {:.6}s", elapsed.as_secs_f64());
}

fn print_information(text: &str) -> Result<(), String> {
    print(text).map_err(|_| "cannot write CLI information".into())
}

/// Writes to stdout. A reader that needs no more output, such as `head`, is not a failure.
fn print(text: &str) -> io::Result<()> {
    let mut stdout = io::stdout().lock();
    match stdout
        .write_all(text.as_bytes())
        .and_then(|()| stdout.flush())
    {
        Err(error) if error.kind() == io::ErrorKind::BrokenPipe => Ok(()),
        written => written,
    }
}

fn run(start: Instant) -> Result<(), String> {
    let mut args = env::args_os();
    let program = args.next().map_or_else(
        || "symgraph".into(),
        |program| program.to_string_lossy().into_owned(),
    );
    let args = args
        .map(|arg| arg.into_string().map_err(|_| "arguments must be UTF-8"))
        .collect::<Result<Vec<_>, _>>()?;
    if let [option] = args.as_slice() {
        let text = match option.as_str() {
            "--skill" => Some(SKILL),
            "--version" => Some(concat!(
                "symgraph ",
                env!("CARGO_PKG_VERSION"),
                " (Mago 1.68.0)\n"
            )),
            _ => None,
        };
        if let Some(text) = text {
            return print_information(text);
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
    if let Some(text) = help::requested(&args)? {
        return print_information(&text);
    }
    #[cfg(feature = "self-update")]
    match args.as_slice() {
        [option] if option == update::CHECK_INVOCATION => {
            update::run_check();
            return Ok(());
        }
        [command] if command == "update" => return update::run(),
        [command, option] if command == "update" && option == "--check" => {
            return update::run_requested_check();
        }
        [command, ..] if command == "update" => {
            return Err("update accepts only --check".into());
        }
        _ => {}
    }
    let Invocation {
        command,
        project,
        console,
        selection: given,
        php_version,
        presentation,
    } = arguments(args)?;
    let hinted = hints::Command {
        program,
        selection: given,
        php_version,
    };
    let diagnostics = presentation.diagnostics;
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
            } => run_standalone(&selection, operation, presentation, None),
            Command::Query {
                operation,
                standalone: false,
            } => match client::execute(&selection, operation.clone())? {
                client::Execution::TreeUnavailable => run_standalone(
                    &selection,
                    operation,
                    presentation,
                    Some("git_tree_unavailable"),
                ),
                client::Execution::Daemon(response, reason) => match response.output {
                    Output::TreeUnavailable => run_standalone(
                        &selection,
                        operation,
                        presentation,
                        Some("git_tree_unavailable"),
                    ),
                    output => present(
                        output,
                        response.timings,
                        presentation,
                        "daemon",
                        response.cache.as_deref(),
                        reason,
                    ),
                },
            },
            Command::Analyze(target) => run_current(presentation, |timings| {
                application::analyze(&selection, target, &hinted, timings)
            }),
            Command::TemplateUses {
                template,
                target,
                limit,
            } => run_current(presentation, |timings| {
                let query = (template.as_str(), limit, presentation.offset);
                application::template_uses(&selection, target, query, &hinted, timings)
            }),
            Command::Rebuild => match client::execute(&selection, Operation::Rebuild)? {
                client::Execution::TreeUnavailable => Err("committed Git tree unavailable".into()),
                client::Execution::Daemon(response, reason) => present(
                    response.output,
                    response.timings,
                    presentation,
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
                        presentation,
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
    presentation: Presentation,
    fallback: Option<&str>,
) -> Result<(), String> {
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
        presentation,
        "standalone",
        Some("bypassed"),
        fallback,
    )
}

/// Runs an operation that always reads the current files in this process.
fn run_current(
    presentation: Presentation,
    operation: impl FnOnce(&mut application::Timings) -> Result<application::QueryResult, String>,
) -> Result<(), String> {
    let mut timings = Vec::new();
    let output = match operation(&mut timings) {
        Ok(result) => Output::Query {
            stdout: result.stdout,
            diagnostics: result.diagnostics.filter(|_| presentation.diagnostics),
        },
        Err(error) => Output::Failed(error),
    };
    present(output, timings, presentation, "standalone", None, None)
}

fn present(
    output: Output,
    timings: impl IntoIterator<Item = (impl AsRef<str>, Duration)>,
    presentation: Presentation,
    mode: &str,
    cache: Option<&str>,
    reason: Option<&str>,
) -> Result<(), String> {
    if presentation.diagnostics {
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
                print_diagnostics(data, presentation, cache, reason);
            }
            let stdout = if presentation.json {
                stdout
            } else {
                let result = serde_json::from_str(&stdout).map_err(|_| "invalid query result")?;
                text::result(&result, presentation.offset)
            };
            print(&stdout).map_err(|_| "cannot write query result".into())
        }
        Output::Rebuilt => {
            if presentation.diagnostics {
                print_diagnostics(
                    json!({ "execution_mode": mode }),
                    presentation,
                    cache,
                    reason,
                );
            }
            Ok(())
        }
        Output::TreeUnavailable => Err("committed Git tree unavailable".into()),
        Output::Failed(error) => Err(error),
    }
}

fn print_diagnostics(
    mut data: serde_json::Value,
    presentation: Presentation,
    cache: Option<&str>,
    reason: Option<&str>,
) {
    if let Some(cache) = cache {
        data["cache_outcome"] = json!(cache);
    }
    if let Some(reason) = reason {
        data["reason"] = json!(reason);
    }
    if presentation.json {
        eprintln!("diagnostics {data}");
    } else {
        eprint!("{}", text::diagnostics(&data));
    }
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
