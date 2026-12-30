//! Issues of Mago's analyzer at expressions that throw a PHP `Error` whenever they run.
//!
//! Mago reports what its types forbid. Only native declarations, the control flow of one
//! function and the absence of a class prove that PHP throws.

mod null_receiver;
mod rejected_call;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use mago_allocator::LocalArena;
use mago_analyzer::{analysis_result::AnalysisResult, code::IssueCode};
use mago_codex::{
    metadata::{
        CodebaseMetadata, class_like::ClassLikeMetadata, function_like::FunctionLikeMetadata,
    },
    populator::populate_codebase,
    reference::SymbolReferences,
    scanner::scan_program,
};
use mago_database::file::{File, FileId, FileType};
use mago_names::{ResolvedNames, resolver::NameResolver};
use mago_php_version::PHPVersion;
use mago_span::{HasSpan, Span};
use mago_syntax::{
    cst::*,
    parser::parse_file,
    walker::{
        MutWalker, walk_arrow_function_mut, walk_class_mut, walk_closure_mut, walk_enum_mut,
        walk_function_mut, walk_interface_mut, walk_method_mut, walk_property_hook_mut,
    },
};
use symgraph_graph::{Evidence, Identity, MagoIssue, Undecided};

use crate::{
    SourceLocation,
    declaration_limits::DeclarationLimits,
    facts,
    local_changes::{Body, LocalChanges},
    method_references::MethodReferences,
    resolution::function_candidates,
};
use rejected_call::RejectedCall;

/// The issues that throw as far as application and vendor PHP shows.
#[derive(Default)]
pub(crate) struct Candidates(Vec<(Candidate, MagoIssue)>);

enum Candidate {
    /// A constant is read from a class with this name.
    MissingClass(Vec<u8>),
    RejectedCall(RejectedCall),
    /// This method is called on a value that is null or, when `falsy` is set, only falsy.
    NullReceiver {
        method: Vec<u8>,
        falsy: bool,
    },
}

enum Verdict {
    Throws,
    /// PHP that was not read can declare a class that decides.
    ClassUnread,
    Dismissed,
}

impl Candidate {
    fn verdict(&self, metadata: &CodebaseMetadata, limits: &DeclarationLimits) -> Verdict {
        match self {
            Self::MissingClass(name) => {
                let declared = metadata.get_class_like(name).is_some()
                    || metadata
                        .class_like_alias_declarations()
                        .any(|(alias, ..)| alias.as_ref().eq_ignore_ascii_case(name));
                if declared {
                    Verdict::Dismissed
                } else if limits.can_hide(std::iter::once(name.as_slice())) {
                    Verdict::ClassUnread
                } else {
                    Verdict::Throws
                }
            }
            Self::RejectedCall(call) => call.verdict(metadata, limits),
            Self::NullReceiver { falsy: false, .. } => Verdict::Throws,
            Self::NullReceiver { method, .. } => {
                null_receiver::falsy_object_verdict(method, metadata, limits)
            }
        }
    }
}

/// One analyzed application file.
pub(crate) struct AnalyzedFile<'a, 'arena> {
    pub(crate) file: &'a File,
    pub(crate) program: &'a Program<'arena>,
    pub(crate) names: &'a ResolvedNames<'arena>,
    pub(crate) analysis: &'a AnalysisResult,
    pub(crate) methods: &'a MethodReferences<'a>,
    pub(crate) location: &'a SourceLocation,
    pub(crate) scopes: &'a [(Span, Span, Identity)],
}

impl Candidates {
    pub(crate) fn collect(
        &mut self,
        file: &AnalyzedFile<'_, '_>,
        metadata: &CodebaseMetadata,
        limits: &DeclarationLimits,
        locations: &BTreeMap<FileId, SourceLocation>,
        application: &BTreeSet<String>,
    ) {
        let mut issues = BTreeMap::<_, Vec<_>>::new();
        for issue in &file.analysis.issues {
            let code = issue
                .code
                .as_deref()
                .and_then(|code| code.parse::<IssueCode>().ok());
            if let Some(
                code @ (IssueCode::NonExistentClassLike
                | IssueCode::TooFewArguments
                | IssueCode::NullArgument
                | IssueCode::MethodAccessOnNull),
            ) = code
                && let Some(span) = issue.primary_span()
            {
                issues
                    .entry((code.as_str(), span.to_offset_tuple()))
                    .or_default()
                    .push(issue.message.to_string());
            }
        }
        if issues.is_empty() {
            return;
        }
        let mut sites = Sites {
            file,
            metadata,
            locations,
            application,
            issues,
            guarded: None,
            class: None,
            function: None,
            found: Vec::new(),
        };
        sites.walk_program(file.program, &mut ());
        self.0
            .extend(sites.found.into_iter().filter(|(candidate, _)| {
                !matches!(candidate.verdict(metadata, limits), Verdict::Dismissed)
            }));
    }

    /// Decides the candidates with every class that the project can load.
    /// `metadata` already holds the `autoload-dev` files, and `helpers` are the files of its
    /// mappings into the vendor directory.
    pub(crate) fn decide(
        self,
        root: &Path,
        helpers: BTreeSet<PathBuf>,
        version: PHPVersion,
        (mut metadata, mut symbol_references): (CodebaseMetadata, SymbolReferences),
        mut limits: DeclarationLimits,
        evidence: &mut Evidence,
    ) {
        if self.0.is_empty() {
            return;
        }
        for path in helpers {
            let Ok(file) = File::read(root, &path, FileType::Vendored) else {
                limits.unread();
                continue;
            };
            let arena = LocalArena::new();
            let program = parse_file(&arena, &file);
            if program.has_errors() {
                limits.parse_error(&file);
                continue;
            }
            let names = NameResolver::new(&arena).resolve(program);
            limits.declarations(program.statements.as_slice(), &names);
            metadata.extend(scan_program(&arena, &file, program, &names, version));
        }
        populate_codebase(
            &mut metadata,
            &mut symbol_references,
            Default::default(),
            Default::default(),
        );
        for (candidate, issue) in self.0 {
            match candidate.verdict(&metadata, &limits) {
                Verdict::Throws => {
                    evidence.certain_errors.insert(issue);
                }
                Verdict::ClassUnread => {
                    evidence.undecided_errors.insert(Undecided {
                        reason: "class_declaration_unread",
                        locator: Some(issue.locator),
                        source: Some(issue.source),
                    });
                }
                Verdict::Dismissed => {}
            }
        }
    }
}

#[derive(Clone, Copy)]
struct Function<'a, 'ast, 'arena> {
    /// None for a property hook.
    metadata: Option<&'a FunctionLikeMetadata>,
    body: Body<'ast, 'arena>,
    /// `Closure::bind` can give a closure another class and another `$this`.
    rebindable: bool,
    returns_reference: bool,
    /// The variables that a closure takes from its parent.
    captured: Option<&'ast ClosureUseClause<'arena>>,
}

/// Finds the supported expressions among the issues of one file.
struct Sites<'a, 'ast, 'arena> {
    file: &'a AnalyzedFile<'a, 'arena>,
    metadata: &'a CodebaseMetadata,
    locations: &'a BTreeMap<FileId, SourceLocation>,
    application: &'a BTreeSet<String>,
    issues: BTreeMap<(&'static str, (u32, u32)), Vec<String>>,
    /// The classes that this file looks up before it uses them.
    guarded: Option<BTreeSet<Vec<u8>>>,
    class: Option<&'a ClassLikeMetadata>,
    function: Option<Function<'a, 'ast, 'arena>>,
    found: Vec<(Candidate, MagoIssue)>,
}

impl<'a, 'ast, 'arena> Sites<'a, 'ast, 'arena> {
    fn is_reported(&self, code: IssueCode, span: Span) -> bool {
        self.issues
            .contains_key(&(code.as_str(), span.to_offset_tuple()))
    }

    fn add(&mut self, code: IssueCode, span: Span, candidate: impl Fn() -> Candidate) {
        let messages = self
            .issues
            .get(&(code.as_str(), span.to_offset_tuple()))
            .into_iter()
            .flatten();
        self.found.extend(messages.map(|message| {
            (
                candidate(),
                facts::mago_issue(
                    self.file.location,
                    self.file.scopes,
                    code.as_str(),
                    message.clone(),
                    span,
                ),
            )
        }));
    }

    fn in_class(&mut self, class: Option<&'a ClassLikeMetadata>, walk: impl FnOnce(&mut Self)) {
        let outer = (
            std::mem::replace(&mut self.class, class),
            self.function.take(),
        );
        walk(self);
        (self.class, self.function) = outer;
    }

    fn in_function(&mut self, function: Function<'a, 'ast, 'arena>, walk: impl FnOnce(&mut Self)) {
        let outer = self.function.replace(function);
        walk(self);
        self.function = outer;
    }

    fn named_class(&self, name: &LocalIdentifier<'arena>) -> Option<&'a ClassLikeMetadata> {
        self.metadata.get_class_like(self.file.names.resolve(name)?)
    }

    fn changes(&self, function: &Function<'a, 'ast, 'arena>) -> LocalChanges<'arena> {
        LocalChanges::of(
            function.body,
            function.returns_reference,
            function.captured,
            self.file.names,
            self.metadata,
            self.file.methods,
        )
    }

    fn missing_class(&mut self, access: &ClassConstantAccess<'arena>) {
        let Expression::Identifier(identifier) = access.class else {
            return;
        };
        let named = matches!(&access.constant, ClassLikeConstantSelector::Identifier(constant)
            if !constant.value.eq_ignore_ascii_case(b"class"));
        if !named || !self.is_reported(IssueCode::NonExistentClassLike, identifier.span()) {
            return;
        }
        let name = self.file.names.get(identifier).to_ascii_lowercase();
        let guarded = self.guarded.get_or_insert_with(|| {
            let mut guarded = BTreeSet::new();
            ClassLookups(self.file.names).walk_program(self.file.program, &mut guarded);
            guarded
        });
        if !guarded.contains(&name) {
            self.add(IssueCode::NonExistentClassLike, identifier.span(), || {
                Candidate::MissingClass(name.clone())
            });
        }
    }

    fn rejected_call(&mut self, call: &Call<'arena>) {
        let arguments = call.get_argument_list();
        let mut rejected = Vec::new();
        if self.is_reported(IssueCode::TooFewArguments, arguments.span()) {
            rejected.push((IssueCode::TooFewArguments, arguments.span(), None));
        }
        for (index, argument) in arguments.arguments.iter().enumerate() {
            let value = argument.value();
            if matches!(
                value.unparenthesized(),
                Expression::Literal(Literal::Null(_))
            ) && self.is_reported(IssueCode::NullArgument, value.span())
            {
                rejected.push((IssueCode::NullArgument, value.span(), Some(index)));
            }
        }
        for (code, span, null) in rejected {
            if let Some(call) = self.rejected_method_call(call, null) {
                self.add(code, span, || Candidate::RejectedCall(call.clone()));
            }
        }
    }

    fn null_receiver(&mut self, call: &MethodCall<'arena>, span: Span) {
        if !self.is_reported(IssueCode::MethodAccessOnNull, call.object.span()) {
            return;
        }
        let (ClassLikeMemberSelector::Identifier(method), Some(function)) =
            (&call.method, &self.function)
        else {
            return;
        };
        let Some(variable) =
            crate::syntax::variable(call.object).filter(|name| crate::syntax::ordinary_local(name))
        else {
            return;
        };
        let Body::Statements(statements) = function.body else {
            return;
        };
        let by_reference = function.metadata.is_some_and(|function| {
            function.parameters.iter().any(|parameter| {
                parameter.name.0.as_ref() == variable && parameter.flags.is_by_reference()
            })
        });
        let changes = self.changes(function);
        if by_reference || changes.is_hidden(variable) {
            return;
        }
        if let Some(empty) = null_receiver::proven_empty(statements, span, variable, &changes) {
            self.add(IssueCode::MethodAccessOnNull, call.object.span(), || {
                Candidate::NullReceiver {
                    method: method.value.to_vec(),
                    falsy: empty == null_receiver::Empty::Falsy,
                }
            });
        }
    }
}

impl<'ast, 'arena> MutWalker<'ast, 'arena, ()> for Sites<'_, 'ast, 'arena> {
    /// The class that uses a trait can declare what the trait lacks.
    fn walk_trait(&mut self, _: &'ast Trait<'arena>, _: &mut ()) {}

    /// PHP evaluates attribute arguments only for reflection.
    fn walk_attribute_list(&mut self, _: &'ast AttributeList<'arena>, _: &mut ()) {}

    fn walk_class(&mut self, class: &'ast Class<'arena>, context: &mut ()) {
        self.in_class(self.named_class(&class.name), |sites| {
            walk_class_mut(sites, class, context)
        });
    }

    fn walk_interface(&mut self, interface: &'ast Interface<'arena>, context: &mut ()) {
        self.in_class(self.named_class(&interface.name), |sites| {
            walk_interface_mut(sites, interface, context)
        });
    }

    fn walk_enum(&mut self, declared: &'ast Enum<'arena>, context: &mut ()) {
        self.in_class(self.named_class(&declared.name), |sites| {
            walk_enum_mut(sites, declared, context)
        });
    }

    fn walk_anonymous_class(&mut self, class: &'ast AnonymousClass<'arena>, context: &mut ()) {
        if let Some(arguments) = &class.argument_list {
            self.walk_partial_argument_list(arguments, context);
        }
        let metadata = self
            .metadata
            .get_anonymous_class(self.file.file, class.span());
        self.in_class(metadata, |sites| {
            for member in &class.members {
                sites.walk_class_like_member(member, context);
            }
        });
    }

    fn walk_function(
        &mut self,
        function: &'ast mago_syntax::cst::Function<'arena>,
        context: &mut (),
    ) {
        let scope = Function {
            metadata: self
                .file
                .names
                .resolve(&function.name)
                .and_then(|name| self.metadata.get_function(name)),
            body: Body::Statements(function.body.statements.as_slice()),
            rebindable: false,
            returns_reference: function.ampersand.is_some(),
            captured: None,
        };
        // A function inside a method has no class.
        let class = self.class.take();
        self.in_function(scope, |sites| walk_function_mut(sites, function, context));
        self.class = class;
    }

    fn walk_method(&mut self, method: &'ast Method<'arena>, context: &mut ()) {
        let MethodBody::Concrete(body) = &method.body else {
            return walk_method_mut(self, method, context);
        };
        let scope = Function {
            metadata: self.class.and_then(|class| {
                self.metadata
                    .get_method(class.name.as_ref(), method.name.value)
            }),
            body: Body::Statements(body.statements.as_slice()),
            rebindable: false,
            returns_reference: method.ampersand.is_some(),
            captured: None,
        };
        self.in_function(scope, |sites| walk_method_mut(sites, method, context));
    }

    fn walk_closure(&mut self, closure: &'ast Closure<'arena>, context: &mut ()) {
        let scope = Function {
            metadata: self.metadata.get_closure_at(self.file.file, closure.span()),
            body: Body::Statements(closure.body.statements.as_slice()),
            rebindable: true,
            returns_reference: closure.ampersand.is_some(),
            captured: closure.use_clause.as_ref(),
        };
        self.in_function(scope, |sites| walk_closure_mut(sites, closure, context));
    }

    fn walk_arrow_function(&mut self, function: &'ast ArrowFunction<'arena>, context: &mut ()) {
        let scope = Function {
            metadata: self
                .metadata
                .get_closure_at(self.file.file, function.span()),
            body: Body::Expression(function.expression),
            rebindable: true,
            returns_reference: function.ampersand.is_some(),
            captured: None,
        };
        self.in_function(scope, |sites| {
            walk_arrow_function_mut(sites, function, context)
        });
    }

    fn walk_property_hook(&mut self, hook: &'ast PropertyHook<'arena>, context: &mut ()) {
        let PropertyHookBody::Concrete(body) = &hook.body else {
            return;
        };
        let scope = Function {
            metadata: None,
            body: match body {
                PropertyHookConcreteBody::Block(block) => {
                    Body::Statements(block.statements.as_slice())
                }
                PropertyHookConcreteBody::Expression(body) => Body::Expression(body.expression),
            },
            rebindable: false,
            returns_reference: hook.ampersand.is_some(),
            captured: None,
        };
        self.in_function(scope, |sites| walk_property_hook_mut(sites, hook, context));
    }

    fn walk_in_class_constant_access(
        &mut self,
        access: &'ast ClassConstantAccess<'arena>,
        _: &mut (),
    ) {
        self.missing_class(access);
    }

    fn walk_in_call(&mut self, call: &'ast Call<'arena>, _: &mut ()) {
        if !matches!(call, Call::Function(_)) {
            self.rejected_call(call);
        }
        if let Call::Method(method) = call {
            self.null_receiver(method, call.span());
        }
    }
}

/// Collects the classes passed to `class_exists` and its siblings.
struct ClassLookups<'a, 'arena>(&'a ResolvedNames<'arena>);

impl<'ast, 'arena> MutWalker<'ast, 'arena, BTreeSet<Vec<u8>>> for ClassLookups<'_, 'arena> {
    fn walk_in_function_call(
        &mut self,
        call: &'ast FunctionCall<'arena>,
        guarded: &mut BTreeSet<Vec<u8>>,
    ) {
        let Expression::Identifier(function) = call.function.unparenthesized() else {
            return;
        };
        let looks_up = function_candidates(self.0, function).any(|name| {
            [
                b"class_exists".as_slice(),
                b"interface_exists",
                b"enum_exists",
                b"trait_exists",
            ]
            .iter()
            .any(|lookup| name.eq_ignore_ascii_case(lookup))
        });
        if !looks_up {
            return;
        }
        for argument in &call.argument_list.arguments {
            match argument.value().unparenthesized() {
                Expression::Access(Access::ClassConstant(access)) => {
                    if let Expression::Identifier(class) = access.class {
                        guarded.insert(self.0.get(class).to_ascii_lowercase());
                    }
                }
                Expression::Literal(Literal::String(literal)) => {
                    if let Some(name) = literal.value {
                        let name = name.strip_prefix(b"\\").unwrap_or(name);
                        guarded.insert(name.to_ascii_lowercase());
                    }
                }
                _ => {}
            }
        }
    }
}
