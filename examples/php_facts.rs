//! Prints every fact that SymGraph reads from the PHP of a project, one per line.
//! `scripts/compare_php_facts.py` compares the output of two revisions.
//!
//! The words after the project are its Console command. Without them, the facts that depend on the
//! container, such as the bus of a dispatch, stay unknown.
//!
//! A line is `kind`, `path:line`, `key` and `value`, separated by tabs. Facts of two revisions with
//! the same kind and key are about the same thing.

use std::{
    fmt::{self, Debug},
    io::{self, BufWriter, Write},
    path::Path,
    process::ExitCode,
    time::Instant,
};

use symgraph_graph::{ConstructorWiring, Evidence, Locator};

struct Printer<W>(W);

impl<W: Write> Printer<W> {
    fn fact(
        &mut self,
        kind: &str,
        locator: Option<&Locator>,
        key: impl Debug,
        value: impl Debug,
    ) -> io::Result<()> {
        writeln!(self.0, "{kind}\t{}\t{key:?}\t{value:?}", Place(locator))
    }

    /// Facts whose place and `key` tell them apart.
    fn at_places<'a, T: Debug + 'a, K: Debug>(
        &mut self,
        kind: &str,
        facts: impl IntoIterator<Item = &'a T>,
        describe: impl Fn(&'a T) -> (Option<&'a Locator>, K),
    ) -> io::Result<()> {
        for fact in facts {
            let (locator, key) = describe(fact);
            self.fact(kind, locator, (locator, key), fact)?;
        }
        Ok(())
    }
}

struct Place<'a>(Option<&'a Locator>);

impl fmt::Display for Place<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            Some(
                Locator::Php { path, line, .. }
                | Locator::Twig { path, line }
                | Locator::Config { path, line },
            ) => write!(formatter, "{}:{line}", path.escape_debug()),
            Some(Locator::Console { .. }) | None => Ok(()),
        }
    }
}

fn print(evidence: &Evidence, output: impl Write) -> io::Result<()> {
    // Every field is named here, so that a new one cannot be forgotten.
    let Evidence {
        message_hierarchies,
        declarations,
        inherited_methods,
        occurrences,
        coverage,
        route_references,
        routers,
        application_gaps,
        application_files,
        first_parameter_classes,
        constructed_classes,
        development_files,
        development_gaps,
        deprecations,
        mapped_properties,
        certain_errors,
        undecided_errors,
        template_names,
        undecided_template_names,
        // Console and Twig files supply these.
        messenger_senders: _,
        route_gaps: _,
        workflows: _,
        workflow_failure: _,
        templates: _,
        vendor_templates: _,
        routes: _,
        other_template_names: _,
        component_templates: _,
        twig_failure: _,
    } = evidence;
    let mut printer = Printer(output);
    for class in message_hierarchies {
        printer.fact("message_hierarchy", None, &class.name, class)?;
    }
    for declaration in declarations {
        let locator = declaration.locator.as_ref();
        printer.fact("declaration", locator, &declaration.identity, locator)?;
    }
    for method in inherited_methods {
        printer.fact(
            "inherited_method",
            None,
            &method.receiver,
            &method.declaration,
        )?;
    }
    printer.at_places("occurrence", occurrences, |fact| {
        (Some(&fact.locator), fact.relation)
    })?;
    for part in coverage {
        printer.fact("coverage", None, &part.roots, &part.counts)?;
        printer.at_places("gap", &part.gaps, |gap| (gap.locator.as_ref(), gap.reason))?;
    }
    printer.at_places("route_reference", route_references, |fact| {
        (Some(&fact.locator), ())
    })?;
    printer.fact("routers", None, (), routers)?;
    printer.at_places("application_gap", application_gaps, |gap| {
        (gap.locator.as_ref(), gap.reason)
    })?;
    for file in application_files {
        printer.fact("application_file", None, file, ())?;
    }
    for (callable, class) in first_parameter_classes {
        printer.fact("first_parameter_class", None, callable, class)?;
    }
    for class in constructed_classes {
        printer.fact("constructed_class", None, class, ())?;
    }
    printer.fact("development_files", None, (), development_files)?;
    printer.at_places("development_gap", development_gaps, |gap| {
        (gap.locator.as_ref(), gap.reason)
    })?;
    printer.at_places("deprecation", deprecations, |issue| {
        (Some(&issue.locator), issue.code)
    })?;
    for property in mapped_properties {
        let key = (&property.class, &property.property);
        printer.fact("mapped_property", Some(&property.locator), key, property)?;
    }
    printer.at_places("certain_error", certain_errors, |issue| {
        (Some(&issue.locator), issue.code)
    })?;
    printer.at_places("undecided_error", undecided_errors, |entry| {
        (entry.locator.as_ref(), ())
    })?;
    printer.at_places("template_name", template_names, |name| {
        (Some(&name.locator), ())
    })?;
    printer.at_places(
        "undecided_template_name",
        undecided_template_names,
        |entry| (entry.locator.as_ref(), ()),
    )?;
    printer.0.flush()
}

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let Some(project) = args.next() else {
        eprintln!("usage: php_facts <project> [<console command>...]");
        return ExitCode::from(2);
    };
    let project = Path::new(&project);
    let console: Vec<_> = args.collect();
    let wiring = if console.is_empty() {
        Ok(ConstructorWiring::default())
    } else {
        symgraph_console::extract(project, &console).map(|(_, wiring)| wiring)
    };
    let start = Instant::now();
    let evidence =
        wiring.and_then(|wiring| symgraph_php::extract(project, &wiring, Default::default()));
    match evidence {
        Ok(evidence) => {
            eprintln!("{:.1}", start.elapsed().as_secs_f32());
            match print(&evidence, BufWriter::new(io::stdout().lock())) {
                Ok(()) => ExitCode::SUCCESS,
                Err(error) => {
                    eprintln!("{error}");
                    ExitCode::FAILURE
                }
            }
        }
        Err(failure) => {
            eprintln!("{}", failure.reason);
            ExitCode::FAILURE
        }
    }
}
