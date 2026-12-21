use std::collections::{BTreeMap, BTreeSet};

use mago_analyzer::artifacts::editor::{EditorFileData, MethodReference};
use mago_codex::{identifier::method::MethodIdentifier, metadata::CodebaseMetadata};
use mago_database::file::FileId;
use mago_names::ResolvedNames;
use mago_span::{HasSpan, Span};
use mago_syntax::cst::*;
use mago_syntax::walker::MutWalker;
use symgraph_graph::*;

use crate::locator;

pub(crate) type Scopes = BTreeMap<FileId, Vec<(Span, Span, Identity)>>;

pub(crate) fn declarations(
    metadata: &CodebaseMetadata,
    paths: &BTreeMap<FileId, String>,
    evidence: &mut Evidence,
) -> Scopes {
    let mut scopes = Scopes::new();
    let mut add = |identity: Identity, span: Span, name_span: Option<Span>| {
        if let (Some(path), Some(name_span)) = (paths.get(&span.file_id), name_span) {
            evidence.declarations.push(Declaration {
                identity: identity.clone(),
                locator: Some(locator(path, name_span)),
            });
            scopes
                .entry(span.file_id)
                .or_default()
                .push((span, name_span, identity));
        }
    };
    for class in metadata.class_likes.values() {
        add(
            Identity::new(Kind::Class, class.original_name.to_string()),
            class.span,
            class.name_span,
        );
    }
    for ((owner, _), function) in &metadata.function_likes {
        let identity = if owner.is_empty() {
            Identity::new(Kind::Function, function.original_name.to_string())
        } else {
            method_identity(metadata, MethodIdentifier::new(*owner, function.name))
        };
        add(identity, function.span, function.name_span);
    }
    scopes
}

fn class_identity(metadata: &CodebaseMetadata, name: &[u8]) -> Option<Identity> {
    metadata
        .get_class_like(name)
        .map(|class| Identity::new(Kind::Class, class.original_name.to_string()))
}

fn method_identity(metadata: &CodebaseMetadata, method: MethodIdentifier) -> Identity {
    let owner = method.get_class_name();
    let class = metadata
        .get_class_like(owner.as_ref())
        .map_or(owner, |class| class.original_name);
    let name = metadata
        .get_method_by_id(&method)
        .map_or(method.get_method_name(), |function| function.original_name);
    Identity::new(Kind::Method, format!("{class}::{name}"))
}

struct FileFacts<'data, 'arena> {
    names: &'data ResolvedNames<'arena>,
    metadata: &'data CodebaseMetadata,
    editor: &'data EditorFileData,
    methods: BTreeMap<(u32, u32), Vec<&'data MethodReference>>,
    scopes: &'data [(Span, Span, Identity)],
    path: &'data str,
    excluded_names: BTreeSet<u32>,
    evidence: &'data mut Evidence,
}

pub(crate) fn extract_file<'arena>(
    program: &Program<'arena>,
    names: &ResolvedNames<'arena>,
    metadata: &CodebaseMetadata,
    editor: &EditorFileData,
    path: &str,
    scopes: &[(Span, Span, Identity)],
    evidence: &mut Evidence,
) {
    let mut methods = BTreeMap::<_, Vec<_>>::new();
    for reference in &editor.methods {
        methods
            .entry(reference.expression_span)
            .or_default()
            .push(reference);
    }
    let excluded_names = scopes
        .iter()
        .map(|(_, name, _)| name.start.offset)
        .collect();
    let mut facts = FileFacts {
        names,
        metadata,
        editor,
        methods,
        scopes,
        path,
        excluded_names,
        evidence,
    };
    facts.walk_program(program, &mut ());
    for (start, end, name, _) in names.iter() {
        if !facts.excluded_names.contains(&start)
            && let Some(identity) = class_identity(metadata, name)
        {
            facts.record(Relation::References, (start, end), vec![resolved(identity)]);
        }
    }
}

impl FileFacts<'_, '_> {
    fn record(&mut self, relation: Relation, (start, end): (u32, u32), mut targets: Vec<Target>) {
        let source = self
            .scopes
            .iter()
            .filter(|(span, _, _)| span.start.offset <= start && end <= span.end.offset)
            .min_by_key(|(span, _, identity)| (span.length(), identity))
            .map_or_else(
                || Identity::new(Kind::File, self.path),
                |(_, _, identity)| identity.clone(),
            );
        targets.sort();
        targets.dedup();
        self.evidence.occurrences.push(Occurrence {
            relation,
            targets,
            source,
            locator: Locator::Php {
                path: self.path.into(),
                start,
                end,
            },
            producer: Producer::Php,
            details: Details::default(),
        });
    }

    fn named_class(&mut self, name: &Identifier<'_>, relation: Relation) {
        self.excluded_names.insert(name.span().start.offset);
        let targets = self
            .names
            .resolve(name)
            .and_then(|name| class_identity(self.metadata, name))
            .map(resolved)
            .into_iter()
            .collect();
        self.record(relation, name.span().to_offset_tuple(), targets);
    }

    fn function(&mut self, callee: &Expression<'_>, span: Span, relation: Relation) {
        let targets = if let Expression::Identifier(identifier) = callee {
            self.excluded_names.insert(identifier.span().start.offset);
            let raw = identifier.value();
            let target = self
                .names
                .resolve(identifier)
                .and_then(|name| self.metadata.get_function(name))
                .or_else(|| {
                    (!self.names.is_imported(identifier) && !raw.contains(&b'\\'))
                        .then(|| self.metadata.get_function(raw))
                        .flatten()
                });
            target
                .map(|function| {
                    resolved(Identity::new(
                        Kind::Function,
                        function.original_name.to_string(),
                    ))
                })
                .into_iter()
                .collect()
        } else {
            Vec::new()
        };
        self.record(relation, span.to_offset_tuple(), targets);
    }

    fn method(&mut self, span: Span, relation: Relation, args: Option<&ArgumentList<'_>>) {
        let references = self
            .methods
            .get(&span.to_offset_tuple())
            .map(Vec::as_slice)
            .unwrap_or_default();
        let ambiguity = references.len() > 1;
        let mut targets = Vec::new();
        let mut is_dispatch = false;
        for reference in references {
            if reference.magic || reference.declaration.is_none() {
                continue;
            }
            targets.push(Target {
                identity: method_identity(self.metadata, reference.method),
                resolution: if ambiguity || reference.uncertain {
                    Resolution::Possible
                } else {
                    Resolution::Resolved
                },
                role: Some(Role::Declared),
            });
            is_dispatch |= args.is_some() && dispatcher_contract(self.metadata, reference);
            if relation == Relation::Calls && !reference.static_access {
                let receiver = reference.receiver_class;
                let selector = reference.method.get_method_name();
                for child in self.metadata.get_all_descendants(receiver.as_ref()) {
                    if let Some(declaring) = self
                        .metadata
                        .get_declaring_method_class(child.as_ref(), selector.as_ref())
                    {
                        let method = MethodIdentifier::new(declaring, selector);
                        if method != reference.method
                            && !self
                                .metadata
                                .method_is_abstract(child.as_ref(), selector.as_ref())
                        {
                            targets.push(Target {
                                identity: method_identity(self.metadata, method),
                                resolution: Resolution::Possible,
                                role: Some(Role::Candidate),
                            });
                        }
                    }
                }
            }
        }
        self.record(relation, span.to_offset_tuple(), targets);
        if is_dispatch && let Some(args) = args {
            self.dispatch(span, args);
        }
    }

    fn dispatch(&mut self, span: Span, args: &ArgumentList<'_>) {
        let mut event = None;
        let mut name = None;
        let mut unpacked = false;
        for (index, argument) in args.arguments.iter().enumerate() {
            match argument {
                Argument::Positional(arg) if arg.ellipsis.is_some() => unpacked = true,
                Argument::Positional(arg) if index == 0 => event = Some(arg.value),
                Argument::Positional(arg) if index == 1 => name = Some(arg.value),
                Argument::Named(arg) if arg.name.value == b"event" => event = Some(arg.value),
                Argument::Named(arg) if arg.name.value == b"eventName" => name = Some(arg.value),
                _ => {}
            }
        }
        // Receiver type evidence alone does not identify the configured default dispatcher.
        let names = match (unpacked, name) {
            (true, _) => Vec::new(),
            (false, Some(Expression::Literal(Literal::String(name)))) => name
                .value
                .and_then(|value| str::from_utf8(value).ok())
                .map(str::to_owned)
                .into_iter()
                .collect(),
            (false, None) | (false, Some(Expression::Literal(Literal::Null(_)))) => event
                .into_iter()
                .flat_map(|event| {
                    self.editor
                        .expression_classes
                        .iter()
                        .filter(move |row| row.span == event.span().to_offset_tuple())
                        .flat_map(|row| row.classes.iter().map(ToString::to_string))
                })
                .collect(),
            _ => Vec::new(),
        };
        self.record(
            Relation::Dispatches,
            span.to_offset_tuple(),
            names
                .into_iter()
                .map(|name| Target {
                    identity: Identity::new(Kind::Event, name),
                    resolution: Resolution::Possible,
                    role: None,
                })
                .collect(),
        );
    }
}

fn resolved(identity: Identity) -> Target {
    Target {
        identity,
        resolution: Resolution::Resolved,
        role: None,
    }
}

fn dispatcher_contract(metadata: &CodebaseMetadata, reference: &MethodReference) -> bool {
    reference.method.get_method_name().as_ref() == b"dispatch"
        && [
            b"Symfony\\Contracts\\EventDispatcher\\EventDispatcherInterface".as_slice(),
            b"Symfony\\Component\\EventDispatcher\\EventDispatcherInterface".as_slice(),
        ]
        .into_iter()
        .any(|interface| metadata.is_instance_of(reference.receiver_class.as_ref(), interface))
}

impl<'ast, 'arena> MutWalker<'ast, 'arena, ()> for FileFacts<'_, 'arena> {
    fn walk_in_call(&mut self, call: &'ast Call<'arena>, _: &mut ()) {
        match call {
            Call::Function(call) => self.function(call.function, call.span(), Relation::Calls),
            Call::Method(inner) => {
                self.method(call.span(), Relation::Calls, Some(&inner.argument_list))
            }
            Call::NullSafeMethod(inner) => {
                self.method(call.span(), Relation::Calls, Some(&inner.argument_list))
            }
            Call::StaticMethod(_) => self.method(call.span(), Relation::Calls, None),
        }
    }

    fn walk_in_partial_application(
        &mut self,
        expression: &'ast PartialApplication<'arena>,
        _: &mut (),
    ) {
        match expression {
            PartialApplication::Function(function) => {
                self.function(function.function, function.span(), Relation::References)
            }
            _ => self.method(expression.span(), Relation::References, None),
        }
    }

    fn walk_in_extends(&mut self, extends: &'ast Extends<'arena>, _: &mut ()) {
        for name in &extends.types {
            self.named_class(name, Relation::Extends);
        }
    }

    fn walk_in_implements(&mut self, implements: &'ast Implements<'arena>, _: &mut ()) {
        for name in &implements.types {
            self.named_class(name, Relation::Implements);
        }
    }

    fn walk_in_hint(&mut self, hint: &'ast Hint<'arena>, _: &mut ()) {
        if let Hint::Identifier(name) = hint {
            self.named_class(name, Relation::References);
        }
    }

    fn walk_in_instantiation(&mut self, instantiation: &'ast Instantiation<'arena>, _: &mut ()) {
        if let Expression::Identifier(name) = instantiation.class {
            self.named_class(name, Relation::References);
        }
    }
}
