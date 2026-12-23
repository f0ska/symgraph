//! Route names that Twig templates pass to the `path` and `url` functions.

mod inputs;
mod lexer;
mod routes;

use std::{fs, path::Path};

use symgraph_graph::{Evidence, Gap, Identity, Kind, Locator, RouteReference, TemplateRoot};

/// Reads every template of `roots` that lies in the project and outside the `vendor` directories.
/// `root` must be canonical. A root or template that cannot be read becomes a route gap.
pub fn extract(root: &Path, roots: &[TemplateRoot], vendor: &[impl AsRef<Path>]) -> Evidence {
    let vendor: Vec<_> = vendor.iter().map(AsRef::as_ref).collect();
    let inputs = inputs::discover(root, roots, &vendor);
    let mut evidence = Evidence {
        route_gaps: inputs.gaps,
        ..Evidence::default()
    };
    for file in inputs.templates {
        let path = file
            .strip_prefix(root)
            .expect("template is within project")
            .to_string_lossy()
            .into_owned();
        let locator = |line| Locator::Twig {
            path: path.clone(),
            line,
        };
        let Ok(source) = fs::read(&file) else {
            evidence
                .route_gaps
                .push(gap("twig_file_unreadable", locator(1)));
            continue;
        };
        match lexer::tokenize(&source) {
            Ok(tokens) => evidence
                .route_references
                .extend(
                    routes::references(&tokens).map(|(line, name)| RouteReference {
                        name,
                        source: Identity::new(Kind::File, path.clone()),
                        locator: locator(line),
                    }),
                ),
            Err(line) => evidence
                .route_gaps
                .push(gap("twig_syntax_error", locator(line))),
        }
    }
    evidence
}

fn gap(reason: &'static str, locator: Locator) -> Gap {
    Gap {
        reason,
        locator: Some(locator),
        owner: None,
        relation: None,
        target_kind: None,
        possible_targets: None,
        bus: None,
    }
}
