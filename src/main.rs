use std::env;
use std::io::{self, Write};
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};

use application::Snapshot;
use project::{DEFAULT_CONSOLE, Selection};
use protocol::{Operation, Output, Query};
use serde_json::json;
use symgraph_graph::TEMPLATE_PREFIX as TEMPLATE;
use symgraph_php::TargetVersion;

mod application;
mod client;
mod daemon;
mod help;
mod hints;
mod history;
mod project;
mod project_config;
mod protocol;
mod runtime;
mod text;
#[cfg(feature = "self-update")]
mod update;

const SKILL: &str = include_str!("../skills/symgraph/SKILL.md");

const DEFAULT_QUERY_LIMIT: usize = 50;

/// Returns the error for a command that this version replaces with another one.
fn replacement(command: &str) -> Option<&'static str> {
    match command {
        "references" => Some("references is now: symgraph usages <subject>"),
        "callers" => Some("callers is now: symgraph usages <callable>"),
        "origins" => Some("origins is now part of: symgraph usages <callable>"),
        _ => None,
    }
}

enum Command {
    Run {
        operation: Operation,
        standalone: bool,
    },
    Stop,
    History(history::Query),
}

struct Invocation {
    command: Command,
    project: PathBuf,
    console: Option<Vec<String>>,
    save_console: Option<String>,
    no_config: bool,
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

/// Reads the arguments of `program`, which is the program as it was called.
fn arguments(
    program: String,
    args: impl IntoIterator<Item = String>,
) -> Result<Invocation, &'static str> {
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
    let mut save_config = false;
    let mut no_config = false;
    let mut diff = false;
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
        } else if arg == "--save-config" {
            if save_config {
                return Err("duplicate --save-config");
            }
            save_config = true;
        } else if arg == "--no-config" {
            if no_config {
                return Err("duplicate --no-config");
            }
            no_config = true;
        } else if arg == "--diff" {
            if diff {
                return Err("duplicate --diff");
            }
            diff = true;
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
    let current = hints::Command {
        program,
        project: project.clone(),
        console: console.clone(),
        standalone,
        no_config,
    };
    let project = PathBuf::from(project.as_deref().unwrap_or("."));
    if save_config && console.is_none() {
        return Err("--save-config requires explicit --console");
    }
    let parsed_console = console
        .as_deref()
        .map(|value| project::parse_console(value).ok_or("invalid --console command"))
        .transpose()?;
    let save_console = console.filter(|_| save_config);
    let target = php_version
        .as_deref()
        .map(str::parse::<TargetVersion>)
        .transpose()
        .map_err(|()| "--php-version must be X.Y or X.Y.Z")?;
    let words: Vec<_> = operands.iter().map(String::as_str).collect();
    if target.is_some() && words.first() != Some(&"analyze") {
        return Err("--php-version is only accepted by analyze");
    }
    if diff && words.first() != Some(&"history") {
        return Err("--diff is only accepted by history");
    }
    let command = match words.as_slice() {
        ["analyze"] => Some(Command::Run {
            operation: Operation::Analyze {
                target: target.unwrap_or_default(),
                command: current.clone(),
                diagnostics,
            },
            standalone: false,
        }),
        ["analyze", ..] => return Err("analyze does not accept a subject"),
        ["history"] => Some(Command::History(if diff {
            history::Query::Latest
        } else {
            history::Query::List
        })),
        ["history", ..] if diff => return Err("--diff cannot be combined with history run IDs"),
        ["history", id] => Some(Command::History(history::Query::Read(parse_run_id(id)?))),
        ["history", to, from] => Some(Command::History(history::Query::Compare {
            to: parse_run_id(to)?,
            from: parse_run_id(from)?,
        })),
        ["history", ..] => return Err("history accepts at most two run IDs"),
        ["rebuild"] => Some(Command::Run {
            operation: Operation::Rebuild,
            standalone: false,
        }),
        ["daemon", "stop"] => Some(Command::Stop),
        _ => None,
    };
    if let Some(command) = command {
        if limit.is_some() || offset.is_some() || standalone || !argument_filters.is_empty() {
            return Err(if words[0] == "analyze" {
                "analyze does not accept query options"
            } else {
                "control commands do not accept query options"
            });
        }
        return Ok(Invocation {
            command,
            project,
            console: parsed_console,
            save_console,
            no_config,
            presentation,
        });
    }
    let [query, subject] = operands.as_slice() else {
        return Err(
            "usage: symgraph analyze [--php-version X.Y[.Z]] [--diagnostics] [--json] | symgraph history [ID | TO FROM | --diff] | symgraph usages <subject> [--arg INDEX=VALUE]... | symgraph dependencies <subject>, both with [--limit N] [--offset N] [--diagnostics] [--json] [--standalone]",
        );
    };
    let query = match query.as_str() {
        "usages" => Query::Usages,
        "dependencies" => Query::Dependencies,
        _ => return Err("unknown query"),
    };
    let is_filtered = !argument_filters.is_empty();
    if is_filtered && !matches!(query, Query::Usages) {
        return Err("--arg is only accepted by usages");
    }
    if subject.is_empty() || subject.starts_with("--") {
        return Err("invalid subject");
    }
    let has_prefix = |prefixes: &[&str]| prefixes.iter().any(|prefix| subject.starts_with(prefix));
    if matches!(query, Query::Dependencies) && has_prefix(&["event:", "message:", TEMPLATE]) {
        return Err(
            "dependencies does not accept event:, message: or template:. Run symgraph usages <subject> for the listeners and dispatches of an event, the handlers, routes and dispatches of a message, or the code that renders a template",
        );
    }
    if is_filtered && has_prefix(&["service:", "event:", "message:", TEMPLATE]) {
        return Err(application::FILTER_NEEDS_CALLABLE);
    }
    let limit = limit.unwrap_or(NonZeroUsize::new(DEFAULT_QUERY_LIMIT).unwrap());
    let offset = presentation.offset;
    let operation = if let Some(template) = subject.strip_prefix(TEMPLATE) {
        Operation::TemplateUses {
            template: template.to_owned(),
            limit,
            offset,
            command: current,
            diagnostics,
        }
    } else {
        Operation::Query {
            query,
            subject: subject.clone(),
            limit,
            offset,
            argument_filters,
            diagnostics,
        }
    };
    if is_filtered {
        // Allow either supported Git object ID size without inspecting the project.
        let request = protocol::Request::new("0".repeat(64), operation.clone());
        let bytes = serde_json::to_vec(&request).map_err(|_| "cannot encode query request")?;
        if bytes.len() > daemon::REQUEST_LIMIT as usize {
            return Err("filtered query exceeds the request size limit");
        }
    }
    Ok(Invocation {
        command: Command::Run {
            operation,
            standalone,
        },
        project,
        console: parsed_console,
        save_console,
        no_config,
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
                " (Mago 1.74.1)\n"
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
    if let Some(error) = help::command(&args).and_then(replacement) {
        return Err(error.into());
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
        save_console,
        no_config,
        presentation,
    } = arguments(program, args)?;
    let diagnostics = presentation.diagnostics;
    #[cfg(feature = "self-update")]
    update::on_launch();
    let result = (|| -> Result<_, String> {
        let root = project
            .canonicalize()
            .map_err(|_| "application root unavailable")?;
        if !root.is_dir() {
            return Err("application root unavailable".into());
        }
        let restrict_selection = console.is_some() || no_config;
        let selection = || -> Result<Selection, String> {
            let console = match console {
                Some(explicit) => explicit,
                None => {
                    let saved = if no_config {
                        None
                    } else {
                        project_config::load(&root)?
                    };
                    saved.unwrap_or_else(|| DEFAULT_CONSOLE.map(str::to_owned).into())
                }
            };
            let console = project::console_command(&root, console);
            Ok(Selection {
                root: root.clone(),
                console,
            })
        };
        match command {
            Command::History(query) => {
                let digest = if query.requires_selection() || restrict_selection {
                    Some(history::selection(&selection()?.console))
                } else {
                    None
                };
                read_history(&root, query, digest.as_deref(), presentation.json)?;
            }
            command => execute(command, &selection()?, presentation)?,
        }
        Ok(root)
    })();
    if diagnostics {
        timing("total", start.elapsed());
    }
    let root = result?;
    if let Some(value) = save_console {
        project_config::save(&root, &value)?;
    }
    Ok(())
}

fn execute(
    command: Command,
    selection: &Selection,
    presentation: Presentation,
) -> Result<(), String> {
    match command {
        Command::Run {
            operation,
            standalone: true,
        } => run_standalone(selection, &operation, presentation, None),
        Command::Run {
            mut operation,
            standalone: false,
        } => {
            let reason = match client::execute(selection, operation.clone())? {
                client::Execution::Daemon(response, reason)
                    if !matches!(response.output, Output::TreeUnavailable) =>
                {
                    return present(
                        selection,
                        response.output,
                        response.timings,
                        presentation,
                        "daemon",
                        response.cache.as_deref(),
                        reason,
                    );
                }
                client::Execution::DaemonUnavailable => {
                    // The suggested queries cannot use a daemon either.
                    if let Operation::Analyze { command, .. } = &mut operation {
                        command.standalone = true;
                    }
                    "daemon_unavailable"
                }
                _ if matches!(operation, Operation::Rebuild) => {
                    return Err("committed Git tree unavailable".into());
                }
                _ => "git_tree_unavailable",
            };
            run_standalone(selection, &operation, presentation, Some(reason))
        }
        Command::Stop => {
            let status = client::stop(selection)?;
            if presentation.diagnostics {
                print_diagnostics(
                    json!({ "execution_mode": "daemon", "daemon_status": status }),
                    presentation,
                    None,
                    None,
                );
            }
            Ok(())
        }
        Command::History(_) => unreachable!("history is served locally"),
    }
}

/// Runs `operation` in this process on a snapshot of its own.
fn run_standalone(
    selection: &Selection,
    operation: &Operation,
    presentation: Presentation,
    fallback: Option<&str>,
) -> Result<(), String> {
    let mut timings = Vec::new();
    let target = operation.fresh_target().unwrap_or_default();
    let output = match Snapshot::build(
        selection,
        target,
        matches!(operation, Operation::Analyze { .. }),
        &mut timings,
    ) {
        Ok(snapshot) => snapshot.run(operation, 0, &mut timings),
        Err(error) => Output::Failed(error),
    };
    present(
        selection,
        output,
        timings,
        presentation,
        "standalone",
        Some("bypassed"),
        fallback,
    )
}

fn present(
    selection: &Selection,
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
            present_diagnostics(data, presentation, mode, cache, reason)?;
            let stdout = if presentation.json {
                stdout
            } else {
                let result = serde_json::from_str(&stdout).map_err(|_| "invalid query result")?;
                text::result(&result, presentation.offset)
            };
            print(&stdout).map_err(|_| "cannot write query result".into())
        }
        Output::Analyze(analysis) => {
            let protocol::Analysis {
                mut report,
                diagnostics,
                provenance,
                lost_inputs,
            } = *analysis;
            match history::save(
                &selection.root,
                history::selection(&selection.console),
                provenance,
                &report,
                lost_inputs,
            ) {
                Ok((id, pruned)) => {
                    report["run_id"] = json!(id);
                    if !pruned {
                        eprintln!("warning: cannot prune analysis history");
                    }
                }
                Err(_) => eprintln!("warning: cannot save analysis history"),
            }
            present_diagnostics(diagnostics, presentation, mode, cache, reason)?;
            let stdout = if presentation.json {
                format!("{report}\n")
            } else {
                text::result(&report, presentation.offset)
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

fn present_diagnostics(
    data: Option<String>,
    presentation: Presentation,
    mode: &str,
    cache: Option<&str>,
    reason: Option<&str>,
) -> Result<(), String> {
    if let Some(data) = data {
        let mut data: serde_json::Value =
            serde_json::from_str(&data).map_err(|_| "invalid query diagnostics")?;
        data["execution_mode"] = json!(mode);
        print_diagnostics(data, presentation, cache, reason);
    }
    Ok(())
}

fn parse_run_id(id: &str) -> Result<history::RunId, &'static str> {
    history::parse_id(id).ok_or("history run ID must be a positive decimal integer")
}

fn read_history(
    root: &Path,
    query: history::Query,
    selection: Option<&str>,
    json: bool,
) -> Result<(), String> {
    let project = root.to_string_lossy();
    let stdout = match query {
        history::Query::Read(id) => {
            let mut run = history::read(root, id, selection)?;
            let metadata = run.metadata();
            run.report["run_id"] = json!(run.id);
            if json {
                run.report["project"] = json!(project);
                run.report["metadata"] = metadata;
                format!("{}\n", run.report)
            } else {
                text::history_report(&project, &run.report, &metadata)
            }
        }
        history::Query::List => {
            let runs = history::list(root, selection.expect("listing requires a selection"))?;
            let runs: Vec<_> = runs
                .iter()
                .map(|run| {
                    let mut summary = run.metadata();
                    summary["run_id"] = json!(run.id);
                    summary["total"] = run.report["total"].clone();
                    summary
                })
                .collect();
            if json {
                format!("{}\n", json!({ "project": project, "runs": runs }))
            } else {
                text::history_list(&project, &runs)
            }
        }
        history::Query::Latest | history::Query::Compare { .. } => {
            let comparison = history::compare(root, query, selection)?;
            if json {
                format!("{comparison}\n")
            } else {
                text::history_comparison(&comparison)
            }
        }
    };
    print(&stdout).map_err(|_| "cannot write analysis history".into())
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
