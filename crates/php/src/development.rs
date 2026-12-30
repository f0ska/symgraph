//! Deprecated uses and template names in the PHP of the Composer `autoload-dev` paths, such as tests.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use mago_allocator::LocalArena;
use mago_analyzer::{
    Analyzer, analysis_result::AnalysisResult, plugin::PluginRegistry, settings::Settings,
};
use mago_codex::{
    metadata::CodebaseMetadata, populator::populate_codebase, reference::SymbolReferences,
    scanner::scan_program,
};
use mago_database::file::{File, FileType};
use mago_names::resolver::NameResolver;
use mago_php_version::PHPVersion;
use mago_syntax::parser::parse_file;
use symgraph_graph::Evidence;

use crate::{
    SourceLocation,
    declaration_limits::DeclarationLimits,
    deprecations::Deprecations,
    facts,
    inputs::unread,
    method_references::MethodReferences,
    parse_error,
    template_names::{Analysis, TemplateNames},
};

/// Adds the deprecated uses in `files` to `evidence` and their strings to `template_names`, and
/// nothing else about them.
/// It takes over the metadata of the application because these classes must not change
/// any other evidence, and returns the metadata with them. Call it when the rest of the
/// extraction from application PHP is finished.
/// A file that cannot be read or analyzed is a gap, so the other evidence stays usable.
pub(crate) fn extract(
    root: &Path,
    files: BTreeSet<PathBuf>,
    (version, plugins, deprecations): (PHPVersion, &PluginRegistry, &Deprecations),
    (mut metadata, mut symbol_references): (CodebaseMetadata, SymbolReferences),
    limits: &mut DeclarationLimits,
    template_names: &mut TemplateNames,
    evidence: &mut Evidence,
) -> (CodebaseMetadata, SymbolReferences) {
    let mut readable = Vec::new();
    let mut locations = BTreeMap::new();
    for path in files {
        let Ok(file) = File::read(root, &path, FileType::Host) else {
            limits.unread();
            let gap = unread("php_file_unreadable", root, &path);
            evidence.development_gaps.push(gap);
            continue;
        };
        let path = String::from_utf8_lossy(&file.name).into_owned();
        let arena = LocalArena::new();
        let program = parse_file(&arena, &file);
        if program.has_errors() {
            limits.parse_error(&file);
            evidence.development_gaps.push(parse_error(path, &file));
            continue;
        }
        let names = NameResolver::new(&arena).resolve(program);
        limits.declarations(program.statements.as_slice(), &names);
        metadata.extend(scan_program(&arena, &file, program, &names, version));
        locations.insert(file.id, SourceLocation::of(&file));
        readable.push(file);
    }
    if readable.is_empty() {
        return (metadata, symbol_references);
    }
    populate_codebase(
        &mut metadata,
        &mut symbol_references,
        Default::default(),
        Default::default(),
    );
    let scopes = facts::declarations(&metadata, &locations, &mut Evidence::default());
    for file in readable {
        let arena = LocalArena::new();
        let program = parse_file(&arena, &file);
        let names = NameResolver::new(&arena).resolve(program);
        let mut result = AnalysisResult::new(Default::default());
        let analyzed = Analyzer::new(
            &arena,
            &file,
            &names,
            &metadata,
            plugins,
            Settings::new(version),
        )
        .with_editor_artifacts()
        .analyze_with_artifacts(program, &mut result);
        let Ok(artifacts) = analyzed else {
            let path = root.join(&locations[&file.id].path);
            let gap = unread("php_analysis_failed", root, &path);
            evidence.development_gaps.push(gap);
            continue;
        };
        let editor = artifacts
            .editor_data(&file.contents, &metadata)
            .unwrap_or_default();
        template_names.analyzed(
            program,
            &names,
            &locations[&file.id],
            Analysis {
                file: &file,
                artifacts: &artifacts,
                methods: &MethodReferences::new(&editor),
                metadata: &metadata,
                scopes: scopes.get(&file.id).map(Vec::as_slice).unwrap_or_default(),
                version,
            },
        );
        evidence.development_files += 1;
        evidence.deprecations.extend(deprecations.uses(
            &arena,
            &file,
            (program, &names, &result),
            &locations[&file.id],
            scopes.get(&file.id).map(Vec::as_slice).unwrap_or_default(),
        ));
    }
    (metadata, symbol_references)
}
