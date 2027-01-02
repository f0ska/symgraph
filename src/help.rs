//! Help of the program and of each command.

const INTRODUCTION: &str = r#"SymGraph — explore PHP and Symfony dependencies

Select the local Symfony application directory and its trusted Console command.
"#;

const SELECTION: &str = r#"  --project DIR   Symfony application directory (default current directory)
  --console CMD   Override the saved script path or command prefix (default "php bin/console")
  --no-config     Ignore the saved Console command for this invocation
  --save-config   Save the explicit --console value after success
"#;

const COMMANDS: &str = r#"
Use the same selection for every command.

  symgraph usages <subject>         Find everything that uses the subject
  symgraph dependencies <subject>   Find everything that the subject uses

  symgraph analyze                  Check current files for broken links, entity null mismatches,
                                    certain PHP errors, deprecated PHP and unused Twig templates

  symgraph history [ID]             List saved analyses or read a saved report
  symgraph history --diff           Compare the latest two saved runs for this selection
  symgraph history TO FROM          Compare saved runs from FROM to TO

  symgraph rebuild                  Replace the snapshot with one of the current files
  symgraph daemon stop              Finish pending work and stop the daemon

Run symgraph <command> --help for the arguments and options of one command.

A subject is a fully qualified PHP name, 'service:<id>' or, with usages, 'event:<key>',
'message:<key>' or 'template:<name>'.

What usages shows
  Method or function    Its calls, registrations and references
  Listener or handler   Also the dispatches of its events or messages
  Class, service        The places that name, extend, inject, configure or create it
  Event                 Its listeners and dispatches
  Message               Its handlers, routes and dispatches
  Twig template         The code that renders it, through other templates and with its routes

  symgraph usages 'App\EventListener\OrderListener::onOrderCreated'
  symgraph usages 'App\Repository\OrderRepository::save' --limit 10
  symgraph usages 'event:kernel.request'
  symgraph usages 'template:emails/order.html.twig'

An event is one of the default dispatcher.
Each indexed additional dispatcher costs one extra Console export per build.
A dispatch is found at its call or through one PHP wrapper.
Dispatches of a message match a handler by type and wildcard keys on a confirmed bus.
Messenger facts describe dispatch sites and configuration. Runtime delivery requires separate evidence.

Query options
"#;

const ARGUMENT_FILTER: &str = r#"  --arg INDEX=VALUE  Find only the calls of a method or function with this exact known string at a
                  zero-based position (usages only, repeatable)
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
  analyze always reads current files and takes no subject or query options.
  The following queries answer from the data of its report.
  Its text lists each template whose use is undecided after the findings.
  A hint line names a query that says more about a finding.
"#;

const PHP_VERSION: &str = r#"  --php-version X.Y[.Z]  Analyze PHP for this version (default the newest that Mago knows)
                         The following queries use it too, unless analyze runs without a daemon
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
  The exit status is zero on success, with or without findings. A failed save can
  cause a nonzero status after the report is produced.
"#;

const CLOSING: &str = r#"
The daemon starts on demand and keeps the snapshot of the last analyze, rebuild or first query.
Local edits do not refresh it. An answer says how many files changed after it.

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

const USAGES: &str = r#"Usage: symgraph usages <subject> [options]

Find everything that uses a subject, in groups by relation.

Arguments
  <subject>       What the answer shows depends on the subject
    'App\Service\Order::pay'  Calls, registrations and references of a method or function. For a
                              listener or handler, also the dispatches of its events or messages.
                              An invokable class needs '::__invoke'
    'App\Service\Order'       The places that name, extend, inject, configure or create a class
    'service:<id>'            The same for a service
    'event:<key>'             The listeners and dispatches of an event
    'message:<key>'           The handlers, routes and dispatches of a message
    'template:<name>'         The code that renders a Twig template, through other templates and
                              with its routes. Takes a loader name or a path, './' starts a path

  symgraph usages 'App\EventListener\OrderListener::onOrderCreated'
  symgraph usages 'App\Repository\OrderRepository::save' --arg 0=draft
  symgraph usages 'event:kernel.request'
  symgraph usages 'template:./templates/emails/order.html.twig'

An incomplete source names the relations that can miss matches. The other relations have no known
gap in that source.
In a template query, --limit and --offset apply to its places and to its places in project
templates.
"#;

const DEPENDENCIES: &str = r#"Usage: symgraph dependencies <subject> [options]

Find everything that a class, a method, a function or a service uses.

Arguments
  <subject>       A fully qualified PHP name or 'service:<id>'

  symgraph dependencies 'App\Service\OrderService::create'
  symgraph dependencies 'service:App\Service\OrderService'

For the listeners of an event, the handlers and routes of a message or the code that renders a
template, run symgraph usages with 'event:<key>', 'message:<key>' or 'template:<name>'.
"#;

const ANALYZE: &str = r#"Usage: symgraph analyze [options]

Check current files for broken links, entity null mismatches, certain PHP errors,
deprecated PHP and unused Twig templates, and print a report. The following queries answer from
the same data.

Arguments: none
"#;

const HISTORY: &str = r#"Usage: symgraph history [ID | TO FROM | --diff] [options]

List saved runs for the selected application and Console command, newest first.
Read a saved report or compare saved runs directly from history.
Comparisons show new, disappeared, unchanged and inconclusive findings, and coverage changes.

Arguments
  ID              A saved run ID
  TO FROM         Compare FROM to TO in that direction, for the same Console selection
  --diff          Compare the latest two runs for the current Console selection
"#;

const REBUILD: &str = r#"Usage: symgraph rebuild [options]

Replace the snapshot of the daemon with one of the current files. Prints nothing on success.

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
The exit status is zero on success, including for an empty answer. An unsuccessful save can
fail the command after the answer is produced.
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
        Some("usages") => &[
            USAGES,
            OPTIONS,
            ARGUMENT_FILTER,
            PAGE,
            SELECTION,
            OUTPUT,
            FILTERED,
            EXIT_STATUS,
        ],
        Some("dependencies") => &[DEPENDENCIES, OPTIONS, PAGE, SELECTION, OUTPUT, EXIT_STATUS],
        Some("analyze") => &[
            ANALYZE,
            OPTIONS,
            PHP_VERSION,
            SELECTION,
            OUTPUT,
            REPORT,
            CHECK_DETAILS,
        ],
        Some("history") => &control(HISTORY),
        Some("rebuild") => &control(REBUILD),
        Some("daemon") => &control(DAEMON_STOP),
        #[cfg(feature = "self-update")]
        Some("update") => &[UPDATE],
        Some(_) => return Err("unknown command"),
    };
    Ok(Some(sections.concat()))
}

fn control(usage: &'static str) -> [&'static str; 5] {
    [usage, OPTIONS, SELECTION, OUTPUT, CONTROL_EXIT_STATUS]
}

fn is_help(arg: &str) -> bool {
    matches!(arg, "-h" | "--help")
}

/// Returns the first operand, which names the command.
pub(crate) fn command(args: &[String]) -> Option<&str> {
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
