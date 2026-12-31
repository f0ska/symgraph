//! Strings and composed strings in PHP that can name a Twig template.

mod configuration;
mod members;
mod objects;
mod sequences;
mod wrappers;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use mago_allocator::LocalArena;
use mago_analyzer::artifacts::AnalysisArtifacts;
use mago_codex::{
    identifier::method::MethodIdentifier,
    metadata::CodebaseMetadata,
    ttype::{atomic::TAtomic, union::TUnion},
};
use mago_database::file::{File, FileType};
use mago_names::{ResolvedNames, resolver::NameResolver};
use mago_php_version::PHPVersion;
use mago_span::{HasSpan, Span};
use mago_syntax::{
    cst::*,
    parser::parse_file,
    walker::{MutWalker, walk_expression_mut},
};
use symgraph_graph::{
    Evidence, Identity, Kind, Locator, NameCallers, NameOrigin, NamePart, NameText, TemplateName,
    Undecided,
};

use crate::{
    SourceLocation,
    arguments::{ArgumentTypes, CallShape, known_strings, literal, metadata_signature},
    facts,
    local_changes::{Body, LocalChanges},
    method_references::MethodReferences,
};
use objects::Classes;
use sequences::{Part, Reader, Scope, Sequence};
use wrappers::{Accesses, Given};

pub(crate) use configuration::Configuration;

/// The names of the files read so far.
#[derive(Default)]
pub(crate) struct TemplateNames {
    names: BTreeMap<Named, NameCallers>,
    undecided: BTreeSet<Undecided>,
    /// Names that need the calls of the enclosing method or the values of an object.
    wrapped: Vec<Wrapped>,
    accesses: Accesses,
    /// The project-relative directories whose files Symfony reads as configuration.
    configuration: Vec<PathBuf>,
}

/// A name at one place. Different calls can give the same one.
#[derive(Eq, Ord, PartialEq, PartialOrd)]
struct Named {
    text: NameText,
    locator: Locator,
    loading: bool,
    exact: bool,
    /// The symbol around the place when Mago analyzed it.
    source: Option<Identity>,
}

struct Wrapped {
    method: Option<MethodIdentifier>,
    sequences: Vec<Sequence>,
    site: Site,
}

/// The kind of code that a file holds.
#[derive(Clone, Copy, Eq, PartialEq)]
enum Origin {
    Application,
    Configuration,
    Vendor,
}

struct Site {
    locator: Locator,
    source: Option<Identity>,
    loading: bool,
    origin: Origin,
}

impl Site {
    /// The symbol around the place, which is not the file.
    fn symbol(&self) -> Option<&Identity> {
        self.source
            .as_ref()
            .filter(|source| source.kind != Kind::File)
    }
}

/// What Mago found in one file.
#[derive(Clone, Copy)]
pub(crate) struct Analysis<'a> {
    pub(crate) file: &'a File,
    pub(crate) artifacts: &'a AnalysisArtifacts,
    pub(crate) methods: &'a MethodReferences<'a>,
    pub(crate) metadata: &'a CodebaseMetadata,
    pub(crate) scopes: &'a [(Span, Span, Identity)],
    pub(crate) version: PHPVersion,
}

#[derive(Clone, Copy)]
struct Source<'a, 'arena> {
    names: &'a ResolvedNames<'arena>,
    analysis: Option<Analysis<'a>>,
}

impl<'a, 'arena> Source<'a, 'arena> {
    fn types(self) -> Option<ArgumentTypes<'a, 'arena>> {
        let analysis = self.analysis?;
        Some(ArgumentTypes {
            artifacts: analysis.artifacts,
            scope: Some((b"", self.names, analysis.metadata)),
        })
    }
}

impl<'arena> Source<'_, 'arena> {
    /// Every value of `expression` when Mago or the syntax shows them all.
    fn known(self, expression: &Expression<'arena>) -> Option<Vec<String>> {
        self.types()
            .and_then(|types| types.get(expression))
            .and_then(known_strings)
            .or_else(|| literal(expression).map(|text| vec![text]))
    }
}

impl TemplateNames {
    /// Reads a file that Mago analyzed.
    pub(crate) fn analyzed<'arena>(
        &mut self,
        program: &Program<'arena>,
        names: &ResolvedNames<'arena>,
        location: &SourceLocation,
        analysis: Analysis<'_>,
    ) {
        // The configuration of a bundle can lie in an application root.
        let is_configuration = self
            .configuration
            .iter()
            .any(|directory| Path::new(&location.path).starts_with(directory));
        let origin = if is_configuration {
            Origin::Configuration
        } else {
            Origin::Application
        };
        self.read(program, names, location, Some(analysis), origin);
    }

    /// Reads the syntax of a vendor file, which contributes only names that start with text.
    pub(crate) fn vendor<'arena>(
        &mut self,
        file: &File,
        program: &Program<'arena>,
        names: &ResolvedNames<'arena>,
        location: &SourceLocation,
    ) {
        if mentions_twig(file) {
            self.read(program, names, location, None, Origin::Vendor);
        }
    }

    /// Reads the syntax of vendor files that no other analysis needs. A file that cannot be read
    /// is skipped, like every other input that is missing in the vendor directory.
    pub(crate) fn vendor_files(&mut self, root: &Path, files: &BTreeSet<PathBuf>) {
        for path in files {
            let Ok(file) = File::read(root, path, FileType::Vendored) else {
                continue;
            };
            if !mentions_twig(&file) {
                continue;
            }
            let arena = LocalArena::new();
            let program = parse_file(&arena, &file);
            if !program.has_errors() {
                let names = NameResolver::new(&arena).resolve(program);
                self.vendor(&file, program, &names, &SourceLocation::of(&file));
            }
        }
    }

    fn read<'arena>(
        &mut self,
        program: &Program<'arena>,
        names: &ResolvedNames<'arena>,
        location: &SourceLocation,
        analysis: Option<Analysis<'_>>,
        origin: Origin,
    ) {
        let mut sites = Sites {
            source: Source { names, analysis },
            location,
            origin,
            scopes: Vec::new(),
            classes: Vec::new(),
            loading: BTreeSet::new(),
            out: self,
        };
        Walker.walk_program(program, &mut sites);
    }

    fn add(&mut self, sequences: impl IntoIterator<Item = (Sequence, Given)>, site: &Site) {
        let is_vendor = site.origin == Origin::Vendor;
        let mut is_undecided = false;
        for (sequence, given) in sequences {
            let parts = sequence.into_iter().map(|part| match part {
                Part::Literal(text) => NamePart::Literal(text),
                Part::Unknown | Part::Parameter(_) | Part::Member(_) => NamePart::Unknown,
            });
            let text = match site.origin {
                Origin::Application => NameText::of_application(parts),
                Origin::Configuration => NameText::of_configuration(parts),
                Origin::Vendor => NameText::new(parts),
            };
            let usable = if is_vendor {
                text.can_name_template_in_vendor(site.loading)
            } else {
                text.can_name_template(site.loading)
            };
            is_undecided |= !usable;
            if usable {
                let named = Named {
                    text,
                    locator: site.locator.clone(),
                    loading: site.loading,
                    exact: is_vendor,
                    source: site.symbol().cloned(),
                };
                let callers = self.names.entry(named).or_default();
                match given {
                    Given::Here => callers.called.extend(site.symbol().cloned()),
                    Given::Unseen => callers.run.extend(site.symbol().cloned()),
                    Given::Call(caller) => callers.called.extend(caller),
                }
            }
        }
        if site.loading && is_undecided && !is_vendor {
            self.undecided.insert(Undecided {
                reason: "template_name_unknown",
                locator: Some(site.locator.clone()),
                source: site.source.clone(),
            });
        }
    }

    /// Follows the parameters, getters and properties in names to their values and hands over the
    /// evidence. `metadata` holds every class whose code was read here.
    pub(crate) fn finish(
        mut self,
        metadata: &CodebaseMetadata,
        version: PHPVersion,
        evidence: &mut Evidence,
    ) {
        let mut wrappers = std::mem::take(&mut self.accesses).wrappers(metadata, version);
        for wrapped in std::mem::take(&mut self.wrapped) {
            let this = Classes::of_this(wrapped.method);
            let sequences = wrappers.given(wrapped.method, &this, &wrapped.sequences);
            self.add(sequences, &wrapped.site);
        }
        evidence.template_names = self
            .names
            .into_iter()
            .map(|(named, callers)| TemplateName {
                text: named.text,
                locator: named.locator,
                loading_site: named.loading,
                exact: named.exact,
                origin: match named.source {
                    Some(source) => NameOrigin::Symbol { source, callers },
                    None => NameOrigin::Place,
                },
            })
            .collect();
        evidence.undecided_template_names = self.undecided;
    }
}

/// Whether a file can hold a complete template name.
fn mentions_twig(file: &File) -> bool {
    file.contents.windows(4).any(|bytes| bytes == b"twig")
}

/// One file. Without an analysis only its syntax is known.
struct Sites<'a, 'ast, 'arena> {
    source: Source<'a, 'arena>,
    location: &'a SourceLocation,
    origin: Origin,
    scopes: Vec<Scope<'ast, 'arena>>,
    classes: Vec<Vec<u8>>,
    /// The template arguments of stock loading sites that are strings or composed strings.
    loading: BTreeSet<(u32, u32)>,
    out: &'a mut TemplateNames,
}

impl<'ast, 'arena> Sites<'_, 'ast, 'arena> {
    fn reader(&mut self) -> Reader<'_, 'ast, 'arena> {
        if let (Some(analysis), Some(scope)) = (self.source.analysis, self.scopes.last_mut())
            && scope.changes.is_none()
        {
            scope.changes = Some(LocalChanges::of(
                scope.body,
                scope.returns_reference,
                scope.captured,
                self.source.names,
                analysis.metadata,
                analysis.methods,
            ));
        }
        Reader {
            source: self.source,
            scope: self.scopes.last(),
            // The arguments of an anonymous class belong to the class of the method.
            class: self
                .scopes
                .iter()
                .rev()
                .find_map(|scope| scope.class.as_deref()),
        }
    }

    fn emit(&mut self, expression: &Expression<'arena>, loading: bool) {
        let mut sequences = self.reader().sequences(expression);
        if self.origin == Origin::Vendor
            && self
                .classes
                .last()
                .is_some_and(|class| class == ERROR_RENDERER)
        {
            sequences.extend(error_pages(&sequences));
        }
        let site = self.site(expression.span(), loading);
        let is_wrapped = sequences
            .iter()
            .flatten()
            .any(|part| matches!(part, Part::Parameter(_) | Part::Member(_)));
        if is_wrapped {
            self.out.wrapped.push(Wrapped {
                method: self.scopes.last().and_then(|scope| scope.method),
                sequences,
                site,
            });
        } else {
            self.out.add(written(sequences), &site);
        }
    }

    fn site(&self, span: Span, loading: bool) -> Site {
        Site {
            locator: self.location.span_locator(span),
            source: self.source.analysis.map(|analysis| {
                facts::enclosing(
                    analysis.scopes,
                    self.location,
                    span.start.offset,
                    span.end.offset,
                )
            }),
            loading,
            origin: self.origin,
        }
    }

    /// Whether the text of `expression` is written or composed right here.
    fn is_text(&self, expression: &Expression<'arena>) -> bool {
        match expression {
            Expression::Literal(Literal::String(_)) => true,
            Expression::CompositeString(string) => {
                !matches!(string, CompositeString::ShellExecute(_))
            }
            Expression::Binary(binary) => binary.operator.is_concatenation(),
            Expression::Assignment(assignment) => {
                matches!(assignment.operator, AssignmentOperator::Concat(_))
            }
            Expression::Call(Call::Function(call)) => Reader {
                source: self.source,
                scope: None,
                class: None,
            }
            .format(call)
            .is_some(),
            _ => false,
        }
    }

    /// Walks a part of a composed text. Its own strings are no names, but strings in the
    /// arguments of a call or in a condition are.
    fn walk_operand(&mut self, expression: &'ast Expression<'arena>) {
        match expression {
            Expression::Parenthesized(inner) => self.walk_operand(inner.expression),
            Expression::Literal(_) => {}
            Expression::Binary(binary)
                if binary.operator.is_concatenation()
                    || matches!(binary.operator, BinaryOperator::NullCoalesce(_)) =>
            {
                self.walk_operand(binary.lhs);
                self.walk_operand(binary.rhs);
            }
            Expression::UnaryPrefix(unary)
                if matches!(unary.operator, UnaryPrefixOperator::StringCast(..)) =>
            {
                self.walk_operand(unary.operand);
            }
            Expression::Conditional(conditional) => {
                match conditional.then {
                    Some(then) => {
                        Walker.walk_expression(conditional.condition, self);
                        self.walk_operand(then);
                    }
                    None => self.walk_operand(conditional.condition),
                }
                self.walk_operand(conditional.r#else);
            }
            Expression::Match(matched) => {
                Walker.walk_expression(matched.expression, self);
                for arm in &matched.arms {
                    if let MatchArm::Expression(arm) = arm {
                        for condition in &arm.conditions {
                            Walker.walk_expression(condition, self);
                        }
                    }
                    self.walk_operand(arm.expression());
                }
            }
            Expression::CompositeString(string)
                if !matches!(string, CompositeString::ShellExecute(_)) =>
            {
                for part in string.parts() {
                    match part {
                        StringPart::Literal(_) => {}
                        StringPart::Expression(value) => self.walk_operand(value),
                        StringPart::BracedExpression(part) => self.walk_operand(part.expression),
                    }
                }
            }
            Expression::Assignment(assignment)
                if matches!(assignment.operator, AssignmentOperator::Concat(_)) =>
            {
                Walker.walk_expression(assignment.lhs, self);
                self.walk_operand(assignment.rhs);
            }
            Expression::Call(Call::Function(call)) if self.is_text(expression) => {
                for argument in &call.argument_list.arguments {
                    self.walk_operand(argument.value());
                }
            }
            _ => Walker.walk_expression(expression, self),
        }
    }

    /// Records the template argument of a stock call or attribute.
    fn loads(&mut self, argument: &Expression<'arena>) {
        let argument = argument.unparenthesized();
        if self.is_text(argument) {
            self.loading.insert(argument.span().to_offset_tuple());
            return;
        }
        let elements = match argument {
            Expression::Array(array) => Some(&array.elements),
            Expression::LegacyArray(array) => Some(&array.elements),
            _ => None,
        };
        if let Some(elements) = elements {
            for value in elements.iter().filter_map(ArrayElement::get_value) {
                self.loads(value);
            }
            return;
        }
        let is_name = self
            .source
            .types()
            .and_then(|types| types.get(argument))
            .is_none_or(|ty| {
                ty.types
                    .iter()
                    .any(|atomic| !matches!(atomic, TAtomic::Object(_) | TAtomic::Null))
            });
        if is_name {
            self.emit(argument, true);
        }
    }

    fn stock_call(&mut self, call: &Call<'arena>) {
        let Some(analysis) = self.source.analysis else {
            return;
        };
        let stock = analysis
            .methods
            .at(call.span().to_offset_tuple())
            .iter()
            .find_map(|reference| {
                let method = analysis.metadata.get_method_by_id(&reference.method)?;
                Some((method, template_parameter(&reference.method)?))
            });
        let (Some((method, index)), Some(types)) = (stock, self.source.types()) else {
            return;
        };
        let (positional, shape) = CallShape::decompose(
            call.get_argument_list(),
            Some,
            Some((analysis.version, types, |_: &Expression<'_>, _: &TUnion| {
                None
            })),
        );
        let bound = metadata_signature(&method.parameters, analysis.version)
            .and_then(|signature| shape.bind(&positional, &signature));
        match bound.and_then(|bound| bound.explicit.get(index).copied().flatten().copied()) {
            Some(argument) => self.loads(argument),
            // An unpacked array hides the name.
            None => {
                let site = self.site(call.span(), true);
                self.out.add(written(vec![vec![Part::Unknown]]), &site);
            }
        }
    }

    fn class(&mut self, name: Option<&[u8]>) {
        self.classes
            .push(name.unwrap_or_default().to_ascii_lowercase());
    }

    fn named_class(&mut self, name: &LocalIdentifier<'arena>) {
        self.class(self.source.names.resolve(name));
    }

    fn function(
        &mut self,
        span: Span,
        parameters: Option<&'ast FunctionLikeParameterList<'arena>>,
        body: Body<'ast, 'arena>,
        returns_reference: bool,
        captured: Option<&'ast ClosureUseClause<'arena>>,
    ) {
        self.scopes.push(Scope {
            method: None,
            class: None,
            start: span.start.offset,
            parameters,
            body,
            returns_reference,
            captured,
            changes: None,
        });
    }
}

/// Values without a parameter or a member.
fn written(sequences: Vec<Sequence>) -> impl Iterator<Item = (Sequence, Given)> {
    sequences
        .into_iter()
        .map(|sequence| (sequence, Given::Here))
}

const ERROR_RENDERER: &[u8] = b"symfony\\bridge\\twig\\errorrenderer\\twigerrorrenderer";

/// The names that the stock error renderer composes from an HTTP status code. An exception can
/// have a code outside this range, so the unknown part has to stay beside them.
fn error_pages(sequences: &[Sequence]) -> Vec<Sequence> {
    let [sequence] = sequences else {
        return Vec::new();
    };
    match sequence.as_slice() {
        [Part::Literal(start), Part::Unknown, Part::Literal(end)]
            if start == "@Twig/Exception/error" && end == ".html.twig" =>
        {
            (100..600)
                .map(|code| vec![Part::Literal(format!("{start}{code}{end}"))])
                .collect()
        }
        _ => Vec::new(),
    }
}

/// The position of the template name in a stock method that loads a template.
fn template_parameter(method: &MethodIdentifier) -> Option<usize> {
    const CONTROLLER: &[&[u8]] = &[
        b"render",
        b"renderView",
        b"renderBlock",
        b"renderBlockView",
        b"renderForm",
        b"stream",
    ];
    const SITES: [(&[u8], &[&[u8]]); 4] = [
        (
            b"Twig\\Environment",
            &[
                b"render",
                b"display",
                b"load",
                b"resolveTemplate",
                b"getTemplateClass",
                b"isTemplateFresh",
            ],
        ),
        (
            b"Symfony\\Bundle\\FrameworkBundle\\Controller\\AbstractController",
            CONTROLLER,
        ),
        (
            b"Symfony\\Bundle\\FrameworkBundle\\Controller\\ControllerHelper",
            CONTROLLER,
        ),
        (
            b"Symfony\\Bridge\\Twig\\Mime\\TemplatedEmail",
            &[b"textTemplate", b"htmlTemplate"],
        ),
    ];
    let class = method.get_class_name();
    let name = method.get_method_name();
    let (class, name) = (class.as_ref(), name.as_ref());
    if class.eq_ignore_ascii_case(b"Twig\\Environment")
        && name.eq_ignore_ascii_case(b"loadTemplate")
    {
        return Some(1);
    }
    SITES
        .iter()
        .any(|(stock, methods)| {
            class.eq_ignore_ascii_case(stock)
                && methods.iter().any(|stock| name.eq_ignore_ascii_case(stock))
        })
        .then_some(0)
}

/// Mago's walkers must be `Sync`, which the analysis is not, so the state is the context.
struct Walker;

impl<'ast, 'arena> MutWalker<'ast, 'arena, Sites<'_, 'ast, 'arena>> for Walker {
    fn walk_expression(
        &mut self,
        expression: &'ast Expression<'arena>,
        sites: &mut Sites<'_, 'ast, 'arena>,
    ) {
        if sites.is_text(expression) {
            let loading = sites.loading.contains(&expression.span().to_offset_tuple());
            sites.emit(expression, loading);
            sites.walk_operand(expression);
        } else {
            walk_expression_mut(self, expression, sites);
        }
    }

    fn walk_in_attribute(
        &mut self,
        attribute: &'ast Attribute<'arena>,
        sites: &mut Sites<'_, 'ast, 'arena>,
    ) {
        if !sites
            .source
            .names
            .get(&attribute.name)
            .eq_ignore_ascii_case(b"Symfony\\Bridge\\Twig\\Attribute\\Template")
        {
            return;
        }
        let template = attribute.argument_list.as_ref().and_then(|list| {
            list.arguments
                .iter()
                .enumerate()
                .find(|(index, argument)| match argument {
                    PartialArgument::Positional(_) => *index == 0,
                    PartialArgument::Named(argument) => argument.name.value == b"template",
                    _ => false,
                })?
                .1
                .value()
        });
        if let Some(template) = template {
            sites.loads(template);
        }
    }

    fn walk_in_call(&mut self, call: &'ast Call<'arena>, sites: &mut Sites<'_, 'ast, 'arena>) {
        if !matches!(call, Call::Function(_)) {
            sites.stock_call(call);
            sites.method_call(call);
        }
    }

    fn walk_in_instantiation(
        &mut self,
        new: &'ast Instantiation<'arena>,
        sites: &mut Sites<'_, 'ast, 'arena>,
    ) {
        sites.construction(new);
    }

    fn walk_in_assignment(
        &mut self,
        assignment: &'ast Assignment<'arena>,
        sites: &mut Sites<'_, 'ast, 'arena>,
    ) {
        sites.property_write(assignment);
    }

    fn walk_in_return(
        &mut self,
        r#return: &'ast Return<'arena>,
        sites: &mut Sites<'_, 'ast, 'arena>,
    ) {
        if let Some(value) = r#return.value {
            sites.returned(value);
        }
    }

    fn walk_in_class(&mut self, class: &'ast Class<'arena>, sites: &mut Sites<'_, 'ast, 'arena>) {
        sites.named_class(&class.name);
    }

    fn walk_out_class(&mut self, _: &'ast Class<'arena>, sites: &mut Sites<'_, 'ast, 'arena>) {
        sites.classes.pop();
    }

    fn walk_in_trait(
        &mut self,
        declared: &'ast Trait<'arena>,
        sites: &mut Sites<'_, 'ast, 'arena>,
    ) {
        sites.named_class(&declared.name);
    }

    fn walk_out_trait(&mut self, _: &'ast Trait<'arena>, sites: &mut Sites<'_, 'ast, 'arena>) {
        sites.classes.pop();
    }

    fn walk_in_enum(&mut self, declared: &'ast Enum<'arena>, sites: &mut Sites<'_, 'ast, 'arena>) {
        sites.named_class(&declared.name);
    }

    fn walk_out_enum(&mut self, _: &'ast Enum<'arena>, sites: &mut Sites<'_, 'ast, 'arena>) {
        sites.classes.pop();
    }

    fn walk_in_interface(
        &mut self,
        declared: &'ast Interface<'arena>,
        sites: &mut Sites<'_, 'ast, 'arena>,
    ) {
        sites.named_class(&declared.name);
    }

    fn walk_out_interface(
        &mut self,
        _: &'ast Interface<'arena>,
        sites: &mut Sites<'_, 'ast, 'arena>,
    ) {
        sites.classes.pop();
    }

    fn walk_in_anonymous_class(
        &mut self,
        class: &'ast AnonymousClass<'arena>,
        sites: &mut Sites<'_, 'ast, 'arena>,
    ) {
        let name = sites
            .source
            .analysis
            .and_then(|analysis| {
                analysis
                    .metadata
                    .get_anonymous_class(analysis.file, class.span())
            })
            .map(|class| class.name);
        sites.class(name.as_ref().map(AsRef::as_ref));
        sites.anonymous_construction(class);
    }

    fn walk_out_anonymous_class(
        &mut self,
        _: &'ast AnonymousClass<'arena>,
        sites: &mut Sites<'_, 'ast, 'arena>,
    ) {
        sites.classes.pop();
    }

    fn walk_in_function(
        &mut self,
        function: &'ast mago_syntax::cst::Function<'arena>,
        sites: &mut Sites<'_, 'ast, 'arena>,
    ) {
        sites.function(
            function.span(),
            Some(&function.parameter_list),
            Body::Statements(function.body.statements.as_slice()),
            function.ampersand.is_some(),
            None,
        );
    }

    fn walk_out_function(
        &mut self,
        _: &'ast mago_syntax::cst::Function<'arena>,
        sites: &mut Sites<'_, 'ast, 'arena>,
    ) {
        sites.scopes.pop();
    }

    fn walk_in_method(
        &mut self,
        method: &'ast Method<'arena>,
        sites: &mut Sites<'_, 'ast, 'arena>,
    ) {
        let statements = match &method.body {
            MethodBody::Concrete(body) => body.statements.as_slice(),
            MethodBody::Abstract(_) => &[],
        };
        sites.function(
            method.span(),
            Some(&method.parameter_list),
            Body::Statements(statements),
            method.ampersand.is_some(),
            None,
        );
        if let (Some(analysis), Some(class)) = (sites.source.analysis, sites.classes.last())
            && let Some(class) = analysis.metadata.get_class_like(class)
            && let Some(declared) = analysis
                .metadata
                .get_method(class.name.as_ref(), method.name.value)
        {
            sites.scopes.last_mut().unwrap().method =
                Some(MethodIdentifier::new(class.name, declared.name));
        }
        sites.scopes.last_mut().unwrap().class = sites.classes.last().cloned();
        if method.name.value.eq_ignore_ascii_case(b"__construct") {
            sites.promoted_properties(&method.parameter_list);
        }
    }

    fn walk_out_method(&mut self, _: &'ast Method<'arena>, sites: &mut Sites<'_, 'ast, 'arena>) {
        sites.scopes.pop();
    }

    fn walk_in_closure(
        &mut self,
        closure: &'ast Closure<'arena>,
        sites: &mut Sites<'_, 'ast, 'arena>,
    ) {
        sites.function(
            closure.span(),
            Some(&closure.parameter_list),
            Body::Statements(closure.body.statements.as_slice()),
            closure.ampersand.is_some(),
            closure.use_clause.as_ref(),
        );
    }

    fn walk_out_closure(&mut self, _: &'ast Closure<'arena>, sites: &mut Sites<'_, 'ast, 'arena>) {
        sites.scopes.pop();
    }

    fn walk_in_arrow_function(
        &mut self,
        function: &'ast ArrowFunction<'arena>,
        sites: &mut Sites<'_, 'ast, 'arena>,
    ) {
        sites.function(
            function.span(),
            Some(&function.parameter_list),
            Body::Expression(function.expression),
            function.ampersand.is_some(),
            None,
        );
    }

    fn walk_out_arrow_function(
        &mut self,
        _: &'ast ArrowFunction<'arena>,
        sites: &mut Sites<'_, 'ast, 'arena>,
    ) {
        sites.scopes.pop();
    }

    fn walk_in_property_hook(
        &mut self,
        hook: &'ast PropertyHook<'arena>,
        sites: &mut Sites<'_, 'ast, 'arena>,
    ) {
        let body = match &hook.body {
            PropertyHookBody::Concrete(PropertyHookConcreteBody::Block(block)) => {
                Body::Statements(block.statements.as_slice())
            }
            PropertyHookBody::Concrete(PropertyHookConcreteBody::Expression(body)) => {
                Body::Expression(body.expression)
            }
            PropertyHookBody::Abstract(_) => Body::Statements(&[]),
        };
        sites.function(
            hook.span(),
            hook.parameter_list.as_ref(),
            body,
            hook.ampersand.is_some(),
            None,
        );
        sites.scopes.last_mut().unwrap().class = sites.classes.last().cloned();
    }

    fn walk_out_property_hook(
        &mut self,
        _: &'ast PropertyHook<'arena>,
        sites: &mut Sites<'_, 'ast, 'arena>,
    ) {
        sites.scopes.pop();
    }
}
