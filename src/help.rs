//! Help of the program and of each command.

const INTRODUCTION: &str = r#"SymGraph — explore PHP and Symfony dependencies

Select the local Symfony application directory and its trusted Console command.
"#;

const SELECTION: &str = r#"  --project DIR   Symfony application directory (default current directory)
  --console CMD   Quoted script path or command prefix (default "php bin/console")
"#;

const COMMANDS: &str = r#"
Use the same selection for every command.

  symgraph references <subject>     Find uses, registrations and possible dispatch origins
  symgraph dependencies <subject>   Find outgoing dependencies
  symgraph callers <callable>       Find direct PHP calls
  symgraph origins <callable>       Find dispatches for registered listeners and message handlers

  symgraph analyze                  Check current files for broken links, entity null mismatches,
                                    certain PHP errors, deprecated PHP and unused Twig templates

  symgraph rebuild                  Refresh the graph from current files
  symgraph daemon stop              Finish pending work and stop the daemon

Run symgraph <command> --help for the arguments and options of one command.

Use a fully qualified PHP name, 'service:<id>', 'event:<key>', 'message:<key>' or, with references,
'template:<name>'.
The 'event:<key>' subject selects the default dispatcher.
Each indexed additional dispatcher costs one extra Console export per build.
Message references show direct dispatches and possible origins through one PHP wrapper across buses.
Message dependencies show configured handlers and sender routes.
Messenger origins match registered type and wildcard keys on a confirmed bus.
Messenger facts describe dispatch sites and configuration. Runtime delivery requires separate evidence.
Use the PHP callable name to find dispatch sites for a listener or message handler.
  symgraph origins 'App\EventListener\OrderListener::onOrderCreated'
  symgraph callers 'App\Repository\OrderRepository::save' --limit 10
A 'template:<name>' query reads current files in its own process, as analyze does.
  symgraph references 'template:emails/order.html.twig'

Query options
"#;

const ARGUMENT_FILTER: &str = r#"  --arg INDEX=VALUE  Require an exact known string at a zero-based position (callers only, repeatable)
"#;

const PAGE: &str = r#"  --limit N       Return at most N occurrences (default 50)
  --offset N      Skip the first N occurrences (default 0)
  --standalone    Read current files once without using the daemon
"#;

const OUTPUT: &str = r#"  --json          Print JSON with every field instead of text
  --diagnostics   Show coverage and timings on stderr
"#;

const FILTERED: &str = r#"
A filtered result excludes sites where a required positional string is unknown.
"#;

const CHECKS: &str = r#"
Checks
  analyze reads current files in its own process and takes no subject or query options.
  A hint line in its text names a query that says more about a finding or an undecided template.
"#;

const PHP_VERSION: &str = r#"  --php-version X.Y[.Z]  Analyze PHP for this version (default the newest that Mago knows)
"#;

const CHECK_DETAILS: &str = r#"  The route check covers PHP calls and the path and url functions in Twig templates.
  The workflow check covers application listeners of workflow.* events.
  The event class check covers application listeners of event classes that are never constructed.
  The deprecation check covers deprecated PHP in application files.
  The entity nullability check covers Doctrine attribute mappings that allow null where PHP rejects it.
  The certain error check covers a few PHP errors that occur whenever the code runs.
  The template check covers Twig templates that no visible PHP, template or configuration uses.
  A confirmed finding names something absent from the dev exports or throws whenever it runs.
  A possible finding needs a search before you act on it.
  A deprecated finding works now and must change in a later PHP migration.
  The exit status is zero whenever a report is produced, with or without findings,
  and nonzero when no report is produced.
"#;

const CLOSING: &str = r#"
The daemon starts on demand. Local edits do not refresh the graph.

  -h, --help      Show this help, or the help of a command
  --version       Show version information

For coding agents, run symgraph --skill to print the embedded SKILL.md.
"#;

#[cfg(feature = "self-update")]
const UPDATES: &str = r#"
Updates
  symgraph update          Install the latest release over this executable
  symgraph update --check  Ask GitHub now whether a newer release exists, without installing it

At most once a day, a command starts a background check for a newer release on GitHub.
While one is known, each command names it in one line on stderr.
Set SYMGRAPH_NO_UPDATE_CHECK=1 to disable the check and this line.
"#;

const REFERENCES: &str = r#"Usage: symgraph references <subject> [options]

Find uses, registrations and possible dispatch origins of a subject.
For a Twig template, find the code that leads to it, through other templates and with its routes.

Arguments
  <subject>       A fully qualified PHP name, 'service:<id>', 'event:<key>', 'message:<key>'
                  or 'template:<name>' with a loader name or a path, where './' starts a path

  symgraph references 'App\Repository\OrderRepository'
  symgraph references 'event:kernel.request'
  symgraph references 'template:emails/order.html.twig'
  symgraph references 'template:./templates/emails/order.html.twig'

A template query always reads current files in its own process, as analyze does. It uses neither the
daemon nor its graph, and only this query accepts --php-version. --limit and --offset apply to
its places and to its places in project templates.
"#;

const DEPENDENCIES: &str = r#"Usage: symgraph dependencies <subject> [options]

Find the outgoing dependencies of a subject. For an event, these are its listeners.
For a message, these are its handlers and sender routes.

Arguments
  <subject>       A fully qualified PHP name, 'service:<id>', 'event:<key>' or 'message:<key>'

  symgraph dependencies 'App\Service\OrderService::create'
  symgraph dependencies 'event:kernel.request'
"#;

const CALLERS: &str = r#"Usage: symgraph callers <callable> [options]

Find direct PHP calls of a function or method.

Arguments
  <callable>      A fully qualified PHP function or method name

  symgraph callers 'App\Repository\OrderRepository::save' --limit 10
"#;

const ORIGINS: &str = r#"Usage: symgraph origins <callable> [options]

Find the dispatch sites of the events or messages that a listener or handler is registered for.

Arguments
  <callable>      The fully qualified PHP method or function name of a listener or message handler,
                  with '::__invoke' for an invokable class

  symgraph origins 'App\EventListener\OrderListener::onOrderCreated'
"#;

const ANALYZE: &str = r#"Usage: symgraph analyze [options]

Check current files for broken links, entity null mismatches, certain PHP errors,
deprecated PHP and unused Twig templates, and print a report. Reads the files without the daemon.

Arguments: none
"#;

const REBUILD: &str = r#"Usage: symgraph rebuild [options]

Refresh the graph of the daemon from current files. Prints nothing on success.

Arguments: none
"#;

const DAEMON_STOP: &str = r#"Usage: symgraph daemon stop [options]

Finish pending work and stop the daemon of the selected application and Console command.
Prints nothing on success, also when no daemon runs.

Arguments: none
"#;

#[cfg(feature = "self-update")]
const UPDATE: &str = r#"Usage: symgraph update [--check]

Install the latest release over this executable.
Changes nothing when the program is up to date or the update fails.

Arguments: none

Options
  --check         Only print whether a newer release exists, and install nothing

The exit status is zero when the latest release is installed, and nonzero when the update fails.
With --check it is zero when GitHub answers, also when a newer release exists.
"#;

const OPTIONS: &str = "\nOptions\n";

const EXIT_STATUS: &str = r#"
The exit status is zero when an answer is produced, even an empty one, and nonzero on an error.
"#;

const CONTROL_EXIT_STATUS: &str = r#"
The exit status is zero on success and nonzero on an error.
"#;

const REPORT: &str = "\nReport\n";

/// Returns the help that `-h` or `--help` anywhere in the arguments asks for.
pub(crate) fn requested(args: &[String]) -> Result<Option<String>, &'static str> {
    if !args.iter().any(|arg| is_help(arg)) {
        return Ok(None);
    }
    let sections: &[&str] = match command(args) {
        None => &[
            INTRODUCTION,
            SELECTION,
            COMMANDS,
            ARGUMENT_FILTER,
            PAGE,
            OUTPUT,
            FILTERED,
            CHECKS,
            PHP_VERSION,
            CHECK_DETAILS,
            CLOSING,
            #[cfg(feature = "self-update")]
            UPDATES,
        ],
        Some("references") => &[
            REFERENCES,
            OPTIONS,
            PAGE,
            PHP_VERSION,
            SELECTION,
            OUTPUT,
            EXIT_STATUS,
        ],
        Some("dependencies") => &query(DEPENDENCIES),
        Some("origins") => &query(ORIGINS),
        Some("callers") => &[
            CALLERS,
            OPTIONS,
            ARGUMENT_FILTER,
            PAGE,
            SELECTION,
            OUTPUT,
            FILTERED,
            EXIT_STATUS,
        ],
        Some("analyze") => &[
            ANALYZE,
            OPTIONS,
            PHP_VERSION,
            SELECTION,
            OUTPUT,
            REPORT,
            CHECK_DETAILS,
        ],
        Some("rebuild") => &control(REBUILD),
        Some("daemon") => &control(DAEMON_STOP),
        #[cfg(feature = "self-update")]
        Some("update") => &[UPDATE],
        Some(_) => return Err("unknown command"),
    };
    Ok(Some(sections.concat()))
}

fn query(usage: &'static str) -> [&'static str; 6] {
    [usage, OPTIONS, PAGE, SELECTION, OUTPUT, EXIT_STATUS]
}

fn control(usage: &'static str) -> [&'static str; 5] {
    [usage, OPTIONS, SELECTION, OUTPUT, CONTROL_EXIT_STATUS]
}

fn is_help(arg: &str) -> bool {
    matches!(arg, "-h" | "--help")
}

/// Returns the first operand, which names the command.
fn command(args: &[String]) -> Option<&str> {
    let mut args = args.iter().map(String::as_str).peekable();
    while let Some(arg) = args.next() {
        match arg {
            "--project" | "--console" | "--php-version" | "--arg" | "--limit" | "--offset" => {
                // A help option is never the value of another option.
                args.next_if(|value| !is_help(value));
            }
            _ if arg.starts_with('-') => {}
            _ => return Some(arg),
        }
    }
    None
}
