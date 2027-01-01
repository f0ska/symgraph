//! Twig templates with the names of routes and templates in their code, and the template names in
//! YAML and XML configuration.

mod calls;
mod configuration;
mod inputs;
mod lexer;
mod loader_names;
mod routes;
mod template_names;

use std::{collections::BTreeSet, fs, path::Path};

use symgraph_graph::{
    ComponentTemplates, Evidence, Gap, Identity, Kind, Locator, NameOrigin, RouteReference,
    RouterSource, Template, TemplateName, TemplateRoot, Undecided,
};

pub use configuration::{Configuration, extract_configuration};

/// Reads every template of `roots` that lies in the project and outside the `vendor` directories,
/// and the template names in vendor templates. `root` must be canonical. A root or project
/// template that cannot be read becomes a route gap.
pub fn extract(
    root: &Path,
    roots: &[TemplateRoot],
    vendor: &[impl AsRef<Path>],
    components: Option<&ComponentTemplates>,
) -> Evidence {
    let vendor: Vec<_> = vendor.iter().map(AsRef::as_ref).collect();
    let inputs = inputs::discover(root, roots, &vendor);
    let mut loader = loader_names::read(root, roots, &vendor, &inputs.templates);
    let mut evidence = Evidence {
        route_gaps: inputs.gaps,
        other_template_names: loader.others,
        ..Evidence::default()
    };
    let component_finder = |names: &BTreeSet<String>| {
        components
            .filter(|components| {
                names
                    .iter()
                    .any(|name| is_component(name, &components.directory))
            })
            .map(|components| components.locator.clone())
    };
    for file in inputs.templates {
        let path = relative(root, &file).expect("template is within project");
        let names = loader.templates.remove(&file).unwrap_or_default();
        evidence.templates.insert(Template {
            path: path.clone(),
            component_finder: component_finder(&names.names),
            replaces: names.replaces.map(|file| Locator::Twig {
                path: vendor_path(root, &file, &loader.vendor[&file].path),
                line: 1,
            }),
            names: names.names,
        });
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
            Ok(tokens) => {
                let calls = calls::classify(&tokens);
                evidence
                    .route_references
                    .extend(routes::references(&tokens, &calls).map(|(line, name)| {
                        RouteReference {
                            name,
                            source: Identity::new(Kind::File, path.clone()),
                            locator: locator(line),
                            routers: [RouterSource::Service("router".to_owned())].into(),
                        }
                    }));
                add_names(&tokens, &calls, &path, false, &mut evidence);
            }
            Err(line) => evidence
                .route_gaps
                .push(gap("twig_syntax_error", locator(line))),
        }
    }
    for (file, vendor) in loader.vendor {
        let path = vendor_path(root, &file, &vendor.path);
        if Path::new(&path).is_relative() {
            evidence.vendor_templates.insert(Template {
                path: path.clone(),
                component_finder: component_finder(&vendor.names),
                replaces: None,
                names: vendor.names,
            });
        }
        if let Ok(source) = fs::read(file)
            && let Ok(tokens) = lexer::tokenize(&source)
        {
            add_names(
                &tokens,
                &calls::classify(&tokens),
                &path,
                true,
                &mut evidence,
            );
        }
    }
    evidence
}

/// Whether the component finder opens the name. `<twig:Shop:Button>` is a template in `components`
/// of the namespace `Shop`, whatever the configured directory is.
fn is_component(name: &str, directory: &str) -> bool {
    name.starts_with(directory)
        || name
            .strip_prefix('@')
            .and_then(|name| name.split_once('/'))
            .is_some_and(|(_, path)| path.starts_with("components/"))
}

/// Records what the code of one template can name.
fn add_names(
    tokens: &[lexer::Located<'_>],
    calls: &[Option<calls::Call<'_>>],
    path: &str,
    vendor: bool,
    evidence: &mut Evidence,
) {
    let (sites, ambiguous_calls) = template_names::sites(tokens, calls);
    if !vendor {
        for line in ambiguous_calls {
            evidence.undecided_template_names.insert(Undecided {
                reason: "twig_guard_unknown",
                locator: Some(Locator::Twig {
                    path: path.to_owned(),
                    line,
                }),
                source: Some(Identity::new(Kind::File, path)),
            });
        }
    }
    for site in sites {
        let locator = Locator::Twig {
            path: path.to_owned(),
            line: site.line,
        };
        let mut is_undecided = false;
        for text in site.values {
            let usable = if vendor {
                text.can_name_template_in_vendor(site.loading)
            } else {
                text.can_name_template(site.loading)
            };
            is_undecided |= !usable;
            if usable {
                evidence.template_names.insert(TemplateName {
                    loading_site: site.loading && (!site.ambiguous || text.complete().is_none()),
                    text,
                    locator: locator.clone(),
                    exact: vendor,
                    origin: NameOrigin::Place,
                });
            }
        }
        if site.loading && !site.ambiguous && is_undecided && !vendor {
            evidence.undecided_template_names.insert(Undecided {
                reason: "template_name_unknown",
                locator: Some(locator),
                source: Some(Identity::new(Kind::File, path)),
            });
        }
    }
}

fn relative(root: &Path, path: &Path) -> Option<String> {
    path.strip_prefix(root)
        .ok()
        .map(|path| path.to_string_lossy().into_owned())
}

/// The path of a vendor template in the project. A vendor directory can be a link to a place
/// outside it, so `logical` is the path that the loader uses.
fn vendor_path(root: &Path, file: &Path, logical: &Path) -> String {
    relative(root, file)
        .or_else(|| relative(root, logical))
        .unwrap_or_else(|| logical.to_string_lossy().into_owned())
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
