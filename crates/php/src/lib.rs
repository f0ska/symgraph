mod arguments;
mod certain_errors;
mod declaration_limits;
mod deprecations;
mod development;
mod di;
mod entity_nullability;
mod event_origins;
mod facts;
mod inputs;
mod local_changes;
mod messenger;
mod method_references;
mod resolution;
mod routes;
mod syntax;
mod target_version;
mod template_names;
mod value_origins;

use std::collections::BTreeMap;
use std::path::Path;

use mago_allocator::LocalArena;
use mago_analyzer::Analyzer;
use mago_analyzer::analysis_result::AnalysisResult;
use mago_analyzer::plugin::PluginRegistry;
use mago_analyzer::settings::Settings;
use mago_codex::populator::populate_codebase;
use mago_codex::scanner::scan_program;
use mago_database::file::{File, FileType};
use mago_names::resolver::NameResolver;
use mago_php_version::PHPVersion;
use mago_prelude::Prelude;
use mago_span::Span;
use mago_syntax::parser::parse_file;
use symgraph_graph::{Coverage, Evidence, Gap, Locator, Producer, SourceFailure};

use declaration_limits::DeclarationLimits;
pub use inputs::{ConfigurationPaths, configuration_paths, vendor_paths};
use method_references::MethodReferences;
pub use target_version::TargetVersion;

pub fn extract(root: &Path) -> Result<Evidence, SourceFailure> {
    extract_with_wiring(root, &Default::default())
}

pub fn extract_with_wiring(
    root: &Path,
    wiring: &symgraph_graph::ConstructorWiring,
) -> Result<Evidence, SourceFailure> {
    extract_at(root, wiring, None)
}

/// Extracts the evidence of [`extract`] for `target` instead of the project version and adds
/// the deprecated uses at that version, including those in Composer `autoload-dev` paths,
/// the mapped entity properties, the expressions that certainly throw, and the names of Twig
/// templates in application, `autoload-dev`, vendor and configuration PHP.
pub fn extract_for_analysis(root: &Path, target: TargetVersion) -> Result<Evidence, SourceFailure> {
    extract_at(root, &Default::default(), Some(target))
}

fn extract_at(
    root: &Path,
    wiring: &symgraph_graph::ConstructorWiring,
    target: Option<TargetVersion>,
) -> Result<Evidence, SourceFailure> {
    let root = root
        .canonicalize()
        .map_err(|_| failure("php_root_unavailable"))?;
    let mut coverage = Coverage {
        producer: Producer::Php,
        roots: Vec::new(),
        counts: BTreeMap::new(),
        gaps: Vec::new(),
    };
    let sources = inputs::discover(&root, target.is_some(), &mut coverage)
        .map_err(|_| failure("php_discovery_failed"))?;
    let version = target.map_or_else(
        || {
            sources
                .manifest
                .pointer("/config/platform/php")
                .and_then(serde_json::Value::as_str)
                .and_then(|version| version.parse().ok())
                .unwrap_or(PHPVersion::PHP85)
        },
        |target| target.0,
    );
    let deprecations = target.map(|target| deprecations::Deprecations::new(target.0));
    let Prelude {
        mut metadata,
        mut symbol_references,
        database,
    } = Prelude::decode(include_bytes!(concat!(env!("OUT_DIR"), "/prelude.bin")))
        .map_err(|_| failure("php_stubs_unavailable"))?;
    use mago_database::DatabaseReader;
    coverage
        .counts
        .insert("stub_files".into(), database.files().count());
    drop(database);

    let mut application = Vec::new();
    let mut application_gaps = sources.application_gaps;
    let mut locations = BTreeMap::new();
    let mut clone_overrides = di::CloneOverrides::default();
    let mut limits = DeclarationLimits::default();
    if sources.unread {
        limits.unread();
    }
    let mut template_names = template_names::TemplateNames::default();
    if target.is_some() {
        template_names::Configuration {
            root: &root,
            directories: &sources.configuration,
            vendor: &vendor_paths(&root),
            analyzed: &[&sources.application, &sources.development],
            analyzed_roots: &sources.php_roots,
        }
        .read(&mut template_names);
    }
    for (paths_to_scan, file_type) in [
        (sources.vendor, FileType::Vendored),
        (sources.application, FileType::Host),
    ] {
        for path in paths_to_scan {
            let file =
                File::read(&root, &path, file_type).map_err(|_| failure("php_file_unreadable"))?;
            let path = String::from_utf8_lossy(&file.name).into_owned();
            let arena = LocalArena::new();
            let program = parse_file(&arena, &file);
            if program.has_errors() {
                limits.parse_error(&file);
                let gap = parse_error(path, &file);
                if file_type == FileType::Host {
                    application_gaps.push(gap.clone());
                }
                coverage.gaps.push(gap);
            } else {
                let names = NameResolver::new(&arena).resolve(program);
                if !wiring.bindings.is_empty() {
                    clone_overrides.scan(program, &names);
                }
                if target.is_some() {
                    limits.declarations(program.statements.as_slice(), &names);
                }
                metadata.extend(scan_program(&arena, &file, program, &names, version));
                let location = SourceLocation::of(&file);
                if target.is_some() && file_type == FileType::Vendored {
                    template_names.vendor(&file, program, &names, &location);
                }
                locations.insert(file.id, location);
                if file_type == FileType::Host {
                    application.push(file);
                }
            }
        }
    }
    populate_codebase(
        &mut metadata,
        &mut symbol_references,
        Default::default(),
        Default::default(),
    );

    let mut evidence = Evidence {
        application_gaps,
        application_files: application
            .iter()
            .map(|file| locations[&file.id].path.clone())
            .collect(),
        ..Evidence::default()
    };
    let scopes = facts::declarations(&metadata, &locations, &mut evidence);
    let mut origins = event_origins::EventOrigins::new(version);
    let mut messenger = messenger::MessengerOrigins::default();
    let mut signatures = BTreeMap::new();
    let mut errors = certain_errors::Candidates::default();
    let mut getters = entity_nullability::Getters::default();
    let plugins = PluginRegistry::with_library_providers();
    let bindings = di::Bindings::new(&metadata, wiring, clone_overrides);
    for file in application {
        let arena = LocalArena::new();
        let program = parse_file(&arena, &file);
        let names = NameResolver::new(&arena).resolve(program);
        let mut result = AnalysisResult::new(Default::default());
        let analyzer = Analyzer::new(
            &arena,
            &file,
            &names,
            &metadata,
            &plugins,
            Settings::new(version),
        )
        .with_editor_artifacts();
        let artifacts = analyzer
            .analyze_with_artifacts(program, &mut result)
            .map_err(|_| failure("php_analysis_failed"))?;
        if let Some(deprecations) = &deprecations {
            getters.scan(program);
            evidence.deprecations.extend(deprecations.uses(
                &arena,
                &file,
                (program, &names, &result),
                &locations[&file.id],
                scopes.get(&file.id).map(Vec::as_slice).unwrap_or_default(),
            ));
        }
        let editor = artifacts
            .editor_data(&file.contents, &metadata)
            .unwrap_or_default();
        let methods = MethodReferences::new(&editor);
        if target.is_some() {
            errors.collect(
                &certain_errors::AnalyzedFile {
                    file: &file,
                    program,
                    names: &names,
                    analysis: &result,
                    methods: &methods,
                    location: &locations[&file.id],
                    scopes: scopes.get(&file.id).map(Vec::as_slice).unwrap_or_default(),
                },
                &metadata,
                &limits,
                &locations,
                &evidence.application_files,
            );
            template_names.analyzed(
                program,
                &names,
                &locations[&file.id],
                template_names::Analysis {
                    file: &file,
                    artifacts: &artifacts,
                    methods: &methods,
                    metadata: &metadata,
                    scopes: scopes.get(&file.id).map(Vec::as_slice).unwrap_or_default(),
                    version,
                },
            );
        }
        let first_occurrence = evidence.occurrences.len();
        let first_gap = coverage.gaps.len();
        facts::extract_file(
            program,
            &names,
            &metadata,
            (&editor, &artifacts, &methods),
            (
                &locations[&file.id],
                scopes.get(&file.id).map(Vec::as_slice).unwrap_or_default(),
            ),
            (&mut evidence, &mut coverage.gaps),
            (&mut origins, &mut messenger, &mut signatures, version),
        );
        let sites = bindings.sites(program, &names);
        if let Some(refined_plugins) = sites.plugins() {
            let analyzer = Analyzer::new(
                &arena,
                &file,
                &names,
                &metadata,
                &refined_plugins,
                Settings::new(version),
            )
            .with_editor_artifacts();
            if let Ok(artifacts) = analyzer
                .analyze_with_artifacts(program, &mut AnalysisResult::new(Default::default()))
                && let Some(refined) = artifacts.editor_data(&file.contents, &metadata)
            {
                sites.annotate(
                    &metadata,
                    &methods,
                    &MethodReferences::new(&refined),
                    &mut evidence.occurrences[first_occurrence..],
                    &mut coverage.gaps[first_gap..],
                );
            }
        }
    }

    messenger.extend(&mut evidence, &signatures, &metadata);
    origins.extend(&mut evidence, &mut coverage.gaps, &signatures);
    if let Some(deprecations) = &deprecations {
        evidence.mapped_properties = entity_nullability::mapped_properties(
            &metadata,
            &getters,
            &locations,
            &evidence.application_files,
        );
        evidence.development_gaps = sources.development_gaps;
        let loaded = development::extract(
            &root,
            sources.development,
            (version, &plugins, deprecations),
            (metadata, symbol_references),
            &mut limits,
            &mut template_names,
            &mut evidence,
        );
        template_names.vendor_files(&root, &sources.dependency_helpers);
        template_names.finish(&root, &loaded.0, &locations, version, &mut evidence);
        errors.decide(
            &root,
            sources.dependency_helpers,
            version,
            loaded,
            limits,
            &mut evidence,
        );
    }

    coverage
        .counts
        .insert("declarations".into(), evidence.declarations.len());
    coverage
        .counts
        .insert("occurrences".into(), evidence.occurrences.len());
    coverage.gaps.sort();
    evidence.coverage.push(coverage);
    Ok(evidence)
}

fn failure(reason: &'static str) -> SourceFailure {
    SourceFailure {
        producer: Producer::Php,
        reason: reason.into(),
    }
}

fn parse_error(path: String, file: &File) -> Gap {
    Gap {
        bus: None,
        reason: "php_parse_error",
        locator: Some(Locator::Php {
            path,
            line: 1,
            start: 0,
            end: file.size,
        }),
        owner: None,
        relation: None,
        target_kind: None,
        possible_targets: None,
    }
}

struct SourceLocation {
    path: String,
    lines: Vec<u32>,
}

impl SourceLocation {
    fn of(file: &File) -> Self {
        Self {
            path: String::from_utf8_lossy(&file.name).into_owned(),
            lines: file.lines.clone(),
        }
    }

    fn locator(&self, start: u32, end: u32) -> Locator {
        Locator::Php {
            path: self.path.clone(),
            start,
            end,
            line: self.lines.partition_point(|&offset| offset <= start) as u32,
        }
    }

    fn span_locator(&self, span: Span) -> Locator {
        self.locator(span.start.offset, span.end.offset)
    }
}
