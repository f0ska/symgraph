//! Deprecated uses that Mago's analyzer and linter report for one PHP version.

use std::sync::Arc;

use mago_allocator::LocalArena;
use mago_analyzer::{analysis_result::AnalysisResult, code::IssueCode};
use mago_database::file::File;
use mago_linter::{
    Linter, category::Category, integration::IntegrationSet, registry::RuleRegistry, rule::AnyRule,
    settings::Settings,
};
use mago_names::ResolvedNames;
use mago_php_version::PHPVersion;
use mago_span::Span;
use mago_syntax::cst::Program;
use symgraph_graph::{Deprecation, Identity};

use crate::{SourceLocation, facts};

struct Issue {
    code: &'static str,
    message: String,
    span: Span,
}

pub(crate) struct Deprecations {
    version: PHPVersion,
    rules: Arc<RuleRegistry>,
}

impl Deprecations {
    pub(crate) fn new(version: PHPVersion) -> Self {
        let settings = Settings {
            php_version: version,
            ..Settings::default()
        };
        // Selection by code ignores the version requirement of a rule, so it is applied here.
        let codes: Vec<_> = AnyRule::get_all_for(&settings, None, true)
            .iter()
            .map(|(rule, _)| rule.meta())
            .filter(|meta| {
                meta.category == Category::Deprecation
                    && meta
                        .requirements
                        .are_met_by(version, IntegrationSet::empty())
            })
            .map(|meta| meta.code.to_owned())
            .collect();
        Self {
            version,
            rules: Arc::new(RuleRegistry::build(&settings, Some(&codes), false)),
        }
    }

    /// The deprecated uses in one analyzed file.
    pub(crate) fn uses<'arena>(
        &self,
        arena: &'arena LocalArena,
        file: &File,
        (program, names, analysis): (&Program<'arena>, &ResolvedNames<'arena>, &AnalysisResult),
        location: &SourceLocation,
        scopes: &[(Span, Span, Identity)],
    ) -> impl Iterator<Item = Deprecation> {
        self.issues(arena, file, program, names, analysis)
            .into_iter()
            .map(move |issue| {
                debug_assert_eq!(issue.span.file_id, file.id);
                let (start, end) = (issue.span.start.offset, issue.span.end.offset);
                Deprecation {
                    locator: location.span_locator(issue.span),
                    code: issue.code,
                    message: issue.message,
                    source: facts::enclosing(scopes, location, start, end),
                }
            })
    }

    /// Lints one file and adds the deprecations of its `analysis`.
    /// Suppression comments have already removed issues from both.
    fn issues<'arena>(
        &self,
        arena: &'arena LocalArena,
        file: &File,
        program: &Program<'arena>,
        names: &ResolvedNames<'arena>,
        analysis: &AnalysisResult,
    ) -> Vec<Issue> {
        let linted = Linter::from_registry(arena, self.rules.clone(), self.version)
            .lint(file, program, names);
        let linted = linted.iter().filter_map(|issue| {
            let code = issue.code.as_deref()?;
            let rule = self.rules.rules().iter().find(|rule| rule.code() == code)?;
            Some((rule.code(), issue))
        });
        let analyzed = analysis.issues.iter().filter_map(|issue| {
            let code = issue.code.as_deref()?.parse::<IssueCode>().ok()?;
            let separator = issue.primary_span().is_some_and(|span| {
                let range = span.start.offset as usize..span.end.offset as usize;
                file.contents.get(range) == Some(b";")
            });
            // The linter reports the `;` after a `case` too, also in unreachable code.
            let deprecated = match code {
                // The code also covers floats outside the int range, which PHP does not deprecate.
                IssueCode::ImplicitFloatToIntCast => {
                    self.version >= PHPVersion::PHP81
                        && issue.notes.iter().any(|note| note.contains("Deprecated:"))
                }
                code => code.as_str().starts_with("deprecated-") && !separator,
            };
            deprecated.then_some((code.as_str(), issue))
        });
        linted
            .chain(analyzed)
            .filter_map(|(code, issue)| {
                Some(Issue {
                    code,
                    message: issue.message.to_string(),
                    span: issue.primary_span()?,
                })
            })
            .collect()
    }
}
