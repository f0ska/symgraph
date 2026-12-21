use std::env;
use std::io::{self, Write};
use std::num::NonZeroUsize;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use symgraph_graph::{Graph, LookupError, Producer, Query, SourceFailure};

fn arguments(
    args: impl IntoIterator<Item = String>,
) -> Result<(Query, String, NonZeroUsize, bool), &'static str> {
    let mut operands = Vec::new();
    let mut limit = None;
    let mut diagnostics = false;
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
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
        } else if arg == "--diagnostics" {
            if diagnostics {
                return Err("duplicate --diagnostics");
            }
            diagnostics = true;
        } else if arg.starts_with("--") {
            return Err("unknown option");
        } else {
            operands.push(arg);
        }
    }
    let [query, subject] = operands.as_slice() else {
        return Err(
            "usage: symgraph <references|dependencies|callers> <subject> [--limit N] [--diagnostics]",
        );
    };
    let query = match query.as_str() {
        "references" => Query::References,
        "dependencies" => Query::Dependencies,
        "callers" => Query::Callers,
        _ => return Err("unknown query"),
    };
    if subject.is_empty() || subject.starts_with("--") {
        return Err("invalid subject");
    }
    Ok((
        query,
        subject.clone(),
        limit.unwrap_or(NonZeroUsize::new(50).unwrap()),
        diagnostics,
    ))
}

fn timing(phase: &str, elapsed: Duration) {
    eprintln!("timing {phase} {:.6}s", elapsed.as_secs_f64());
}

fn phase<T>(diagnostics: bool, name: &str, operation: impl FnOnce() -> T) -> T {
    let start = Instant::now();
    let value = operation();
    if diagnostics {
        timing(name, start.elapsed());
    }
    value
}

fn source_failure(failure: SourceFailure) -> String {
    let source = match failure.producer {
        Producer::Php => "PHP",
        Producer::Container => "debug:container",
        Producer::EventDispatcher => "debug:event-dispatcher",
    };
    format!("{source}: {}", failure.reason)
}

fn run(start: Instant) -> Result<(), String> {
    let args = env::args_os()
        .skip(1)
        .map(|arg| arg.into_string().map_err(|_| "arguments must be UTF-8"))
        .collect::<Result<Vec<_>, _>>()?;
    if args.as_slice() == ["--version"] {
        println!("symgraph {} (Mago 1.68.0)", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    let (query, subject, limit, diagnostics) = arguments(args)?;
    let result = query_application(query, &subject, limit, diagnostics);
    if diagnostics {
        timing("total", start.elapsed());
    }
    result
}

fn query_application(
    query: Query,
    subject: &str,
    limit: NonZeroUsize,
    diagnostics: bool,
) -> Result<(), String> {
    let root = env::current_dir().map_err(|_| "application root unavailable")?;
    let php = phase(diagnostics, "php", || symgraph_php::extract(&root)).map_err(source_failure)?;
    let console = phase(diagnostics, "console", || symgraph_console::extract(&root))
        .map_err(source_failure)?;
    let graph = phase(diagnostics, "graph", || Graph::new([php, console]));
    let answer =
        phase(diagnostics, "query", || graph.answer(query, subject, limit)).map_err(|error| {
            match error {
                LookupError::Unknown => "unknown subject".to_owned(),
                LookupError::NotCallable => "callers requires a PHP method or function".to_owned(),
                LookupError::Ambiguous(candidates) => format!(
                    "ambiguous subject: {}",
                    serde_json::to_string(&candidates).expect("identity serializes"),
                ),
            }
        })?;
    if diagnostics {
        let data = serde_json::to_string(&graph.diagnostics())
            .map_err(|_| "cannot serialize diagnostics")?;
        eprintln!("diagnostics {data}");
    }
    let mut stdout = io::stdout().lock();
    serde_json::to_writer(&mut stdout, &answer).map_err(|_| "cannot write query result")?;
    writeln!(stdout).map_err(|_| "cannot write query result")?;
    Ok(())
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
