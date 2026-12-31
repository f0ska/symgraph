use std::collections::{BTreeMap, BTreeSet};

use mago_analyzer::artifacts::AnalysisArtifacts;
use mago_analyzer::artifacts::editor::{EditorFileData, ExpressionClasses};
use mago_codex::{
    identifier::method::MethodIdentifier,
    metadata::CodebaseMetadata,
    ttype::{
        atomic::{TAtomic, object::TObject, reference::TReference},
        union::TUnion,
    },
};
use mago_database::file::FileId;
use mago_names::ResolvedNames;
use mago_span::{HasSpan, Span};
use mago_syntax::cst::*;
use mago_syntax::walker::MutWalker;
use symgraph_graph::*;

use crate::{
    SourceLocation,
    arguments::{Signature, call_strings, syntax_signature},
    event_origins::{self, EventOrigins},
    messenger::MessengerOrigins,
    method_references::MethodReferences,
    resolution::{
        descendant_methods, function_candidates, is_private_method, method_overrides,
        possible_descendants,
    },
    routes::route_name,
};

pub(crate) type Scopes = BTreeMap<FileId, Vec<(Span, Span, Identity)>>;

pub(crate) fn declarations(
    metadata: &CodebaseMetadata,
    locations: &BTreeMap<FileId, SourceLocation>,
    evidence: &mut Evidence,
) -> Scopes {
    let mut scopes = Scopes::new();
    let mut add = |identity: Identity, span: Span, name_span: Option<Span>| {
        if let (Some(location), Some(name_span)) = (locations.get(&span.file_id), name_span) {
            evidence.declarations.push(Declaration {
                identity: identity.clone(),
                locator: Some(location.span_locator(name_span)),
            });
            scopes
                .entry(span.file_id)
                .or_default()
                .push((span, name_span, identity));
        }
    };
    for class in metadata.class_likes.values() {
        if class.kind.is_class() || class.kind.is_interface() || class.kind.is_enum() {
            let mut complete = !class.has_incomplete_hierarchy();
            let mut ancestors: Vec<_> = class
                .all_parent_classes
                .iter()
                .chain(&class.all_parent_interfaces)
                .filter_map(|name| {
                    let parent = metadata.class_likes.get(name);
                    complete &= parent.is_some_and(|parent| !parent.has_incomplete_hierarchy());
                    parent.map(|parent| parent.original_name.to_string())
                })
                .collect();
            ancestors.sort();
            ancestors.dedup();
            evidence
                .message_hierarchies
                .push(symgraph_graph::MessageHierarchy {
                    name: class.original_name.to_string(),
                    ancestors,
                    concrete: !class.flags.is_abstract() && !class.kind.is_interface(),
                    complete,
                });
        }

        add(
            Identity::new(Kind::Class, class.original_name.to_string()),
            class.span,
            class.name_span,
        );
        if !locations.contains_key(&class.span.file_id)
            || class.name_span.is_none()
            || !(class.kind.is_class() || class.kind.is_enum())
        {
            continue;
        }
        for (&selector, &declaring) in &class.declaring_method_ids {
            let receiver = MethodIdentifier::new(class.name, selector);
            if declaring.get_class_name() == class.name {
                continue;
            }
            let Some(method) = metadata.get_method_by_id(&declaring) else {
                continue;
            };
            if method.name_span.is_none()
                || method.flags.is_magic_method()
                || !locations.contains_key(&method.span.file_id)
                || !metadata
                    .get_method_visibility_by_id(&receiver)
                    .is_some_and(|visibility| !visibility.is_private())
            {
                continue;
            }
            let name = if selector == declaring.get_method_name() {
                method.original_name
            } else {
                selector
            };
            evidence.inherited_methods.push(InheritedMethod {
                receiver: Identity::new(Kind::Method, format!("{}::{name}", class.original_name)),
                declaration: method_identity(metadata, declaring),
            });
        }
    }
    evidence.inherited_methods.sort();
    for ((owner, _), function) in &metadata.function_likes {
        let identity = if owner.is_empty() {
            Identity::new(Kind::Function, function.original_name.to_string())
        } else {
            method_identity(metadata, MethodIdentifier::new(*owner, function.name))
        };
        if function.name_span.is_some()
            && locations
                .get(&function.span.file_id)
                .is_some_and(|location| evidence.application_files.contains(&location.path))
            && let Some(class) = function
                .parameters
                .first()
                .and_then(|parameter| parameter.type_declaration_metadata.as_ref())
                .and_then(|declared| single_class(&declared.type_union))
        {
            evidence.first_parameter_classes.insert(
                identity.clone(),
                class_identity(metadata, class)
                    .unwrap_or_else(|| Identity::new(Kind::Class, String::from_utf8_lossy(class))),
            );
        }
        add(identity, function.span, function.name_span);
    }
    scopes
}

/// Returns the class of a native type that names exactly one, with or without null.
fn single_class(declared: &TUnion) -> Option<&[u8]> {
    let mut types = declared
        .types
        .iter()
        .filter(|atomic| !matches!(atomic, TAtomic::Null));
    let class = match types.next()? {
        TAtomic::Object(TObject::Named(object)) if object.intersection_types.is_none() => {
            object.name.as_ref()
        }
        TAtomic::Object(TObject::Enum(object)) => object.name.as_ref(),
        // Mago keeps a class that it did not find as a reference.
        TAtomic::Reference(TReference::Symbol {
            name,
            intersection_types: None,
            ..
        }) => name.as_ref(),
        _ => return None,
    };
    types.next().is_none().then_some(class)
}

fn class_identity(metadata: &CodebaseMetadata, name: &[u8]) -> Option<Identity> {
    metadata
        .get_class_like(name)
        .map(|class| Identity::new(Kind::Class, class.original_name.to_string()))
}

pub(crate) fn method_identity(metadata: &CodebaseMetadata, method: MethodIdentifier) -> Identity {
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
    methods: &'data MethodReferences<'data>,
    scopes: &'data [(Span, Span, Identity)],
    location: &'data SourceLocation,
    excluded_names: BTreeSet<u32>,
    evidence: &'data mut Evidence,
    gaps: &'data mut Vec<Gap>,
    origins: &'data mut EventOrigins,
    messenger: &'data mut MessengerOrigins,
    signatures: &'data mut BTreeMap<String, Signature>,
    version: mago_php_version::PHPVersion,
}

pub(crate) fn extract_file<'arena>(
    program: &Program<'arena>,
    names: &ResolvedNames<'arena>,
    metadata: &CodebaseMetadata,
    (editor, mut artifacts, methods): (&EditorFileData, &AnalysisArtifacts, &MethodReferences<'_>),
    (location, scopes): (&SourceLocation, &[(Span, Span, Identity)]),
    (evidence, gaps): (&mut Evidence, &mut Vec<Gap>),
    (origins, messenger, signatures, version): (
        &mut EventOrigins,
        &mut MessengerOrigins,
        &mut BTreeMap<String, Signature>,
        mago_php_version::PHPVersion,
    ),
) {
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
        location,
        excluded_names,
        evidence,
        gaps,
        origins,
        messenger,
        signatures,
        version,
    };
    facts.walk_program(program, &mut artifacts);
    for (start, end, name, _) in names.iter() {
        if !facts.excluded_names.contains(&start)
            && let Some(identity) = class_identity(metadata, name)
        {
            facts.record(
                Relation::References,
                (start, end),
                vec![resolved(identity)],
                Some(Kind::Class),
                None,
            );
        }
    }
}

/// The innermost declaration around a range, or its file.
pub(crate) fn enclosing(
    scopes: &[(Span, Span, Identity)],
    location: &SourceLocation,
    start: u32,
    end: u32,
) -> Identity {
    scopes
        .iter()
        .filter(|(span, _, _)| span.start.offset <= start && end <= span.end.offset)
        .min_by_key(|(span, _, identity)| (span.length(), identity))
        .map_or_else(
            || Identity::new(Kind::File, location.path.as_str()),
            |(_, _, identity)| identity.clone(),
        )
}

/// The class whose code is at `span`.
pub(crate) fn enclosing_class(scopes: &[(Span, Span, Identity)], span: Span) -> Option<&str> {
    scopes
        .iter()
        .filter(|(scope, _, _)| {
            scope.start.offset <= span.start.offset && span.end.offset <= scope.end.offset
        })
        .filter_map(|(scope, _, identity)| match identity.kind {
            Kind::Class => Some((scope, identity.name.as_str())),
            Kind::Method => Some((scope, identity.name.rsplit_once("::")?.0)),
            _ => None,
        })
        .min_by_key(|(scope, _)| scope.length())
        .map(|(_, class)| class)
}

pub(crate) fn mago_issue(
    location: &SourceLocation,
    scopes: &[(Span, Span, Identity)],
    code: &'static str,
    message: String,
    span: Span,
) -> MagoIssue {
    MagoIssue {
        locator: location.span_locator(span),
        code,
        message,
        source: enclosing(scopes, location, span.start.offset, span.end.offset),
    }
}

impl FileFacts<'_, '_> {
    fn enclosing(&self, start: u32, end: u32) -> Identity {
        enclosing(self.scopes, self.location, start, end)
    }

    fn record(
        &mut self,
        relation: Relation,
        (start, end): (u32, u32),
        mut targets: Vec<Target>,
        target_kind: Option<Kind>,
        possible_targets: Option<Vec<Identity>>,
    ) {
        let source = self.enclosing(start, end);
        targets.sort();
        targets.dedup();
        let locator = self.location.locator(start, end);
        if targets.is_empty() {
            self.gaps.push(Gap {
                bus: None,
                reason: "php_target_unresolved",
                locator: Some(locator.clone()),
                owner: Some(source.clone()),
                relation: Some(relation),
                target_kind,
                possible_targets,
            });
        }
        self.evidence.occurrences.push(Occurrence {
            relation,
            targets,
            source,
            locator,
            producer: Producer::Php,
            details: Details::default(),
            call_arguments: Vec::new(),
        });
    }

    /// Records the classes that Mago infers for a `new` expression. With a `dynamic` class name,
    /// the object can also be an instance of a descendant.
    fn construction(
        &mut self,
        expression: &impl HasSpan,
        dynamic: bool,
        artifacts: &AnalysisArtifacts,
    ) {
        let classes = artifacts
            .get_expression_type(expression)
            .and_then(|ty| ExpressionClasses::from_union(expression.span().to_offset_tuple(), ty));
        if dynamic && let Some(ty) = artifacts.get_expression_type(expression) {
            self.evidence.constructed_classes.extend(
                possible_descendants(self.metadata, ty)
                    .into_iter()
                    .map(|class| Identity::new(Kind::Class, class.original_name.to_string())),
            );
        }
        for class in classes.iter().flat_map(|row| &row.classes) {
            self.evidence.constructed_classes.insert(
                class_identity(self.metadata, class.as_ref())
                    .unwrap_or_else(|| Identity::new(Kind::Class, class.to_string())),
            );
        }
    }

    fn named_class(&mut self, name: &Identifier<'_>, relation: Relation) {
        self.excluded_names.insert(name.span().start.offset);
        let name_candidates = self.names.resolve(name);
        let targets = name_candidates
            .and_then(|name| class_identity(self.metadata, name))
            .map(resolved)
            .into_iter()
            .collect();
        self.record(
            relation,
            name.span().to_offset_tuple(),
            targets,
            Some(Kind::Class),
            name_candidates
                .map(|name| vec![Identity::new(Kind::Class, String::from_utf8_lossy(name))]),
        );
    }

    fn function(&mut self, callee: &Expression<'_>, span: Span, relation: Relation) {
        let mut possible_targets = None;
        let targets = if let Expression::Identifier(identifier) = callee {
            self.excluded_names.insert(identifier.span().start.offset);
            let names = function_candidates(self.names, identifier);
            let target = names
                .clone()
                .find_map(|name| self.metadata.get_function(name));
            if target.is_none() {
                possible_targets = Some(
                    names
                        .map(|name| Identity::new(Kind::Function, String::from_utf8_lossy(name)))
                        .collect(),
                );
            }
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
        self.record(
            relation,
            span.to_offset_tuple(),
            targets,
            matches!(callee, Expression::Identifier(_)).then_some(Kind::Function),
            possible_targets,
        );
    }

    fn method(
        &mut self,
        span: Span,
        relation: Relation,
        (object, selector, is_static): (&Expression<'_>, &ClassLikeMemberSelector<'_>, bool),
        instance_call: Option<&ArgumentList<'_>>,
        artifacts: &AnalysisArtifacts,
    ) -> BTreeSet<Identity> {
        let references = self.methods.at(span.to_offset_tuple());
        let ambiguity = references.len() > 1;
        let mut targets = Vec::new();
        let has_private_binding = !is_static
            && references
                .iter()
                .any(|reference| is_private_method(self.metadata, &reference.method));
        let mut override_eligibility = BTreeMap::new();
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
                di_supported: false,
            });
            if !is_static {
                let private_binding =
                    has_private_binding && is_private_method(self.metadata, &reference.method);
                for method in method_overrides(self.metadata, reference, object) {
                    let private_override = is_private_method(self.metadata, &method);
                    if has_private_binding || private_override {
                        // Another receiver in a union can make the same override reachable.
                        *override_eligibility.entry(method).or_insert(false) |=
                            !private_binding && !private_override;
                    }
                    targets.push(Target {
                        identity: method_identity(self.metadata, method),
                        resolution: Resolution::Possible,
                        role: Some(Role::Candidate),
                        di_supported: false,
                    });
                }
            }
        }
        let descendants = descendant_methods(
            self.metadata,
            artifacts,
            (object, selector),
            enclosing_class(self.scopes, span),
            is_static,
        );
        for method in descendants {
            targets.push(Target {
                identity: method_identity(self.metadata, method),
                resolution: Resolution::Possible,
                role: Some(Role::Candidate),
                di_supported: false,
            });
        }
        self.record(
            relation,
            span.to_offset_tuple(),
            targets,
            Some(Kind::Method),
            None,
        );
        if let Some(args) = instance_call {
            if let Some(targets) = event_origins::dispatch_targets(
                args,
                self.version,
                artifacts,
                self.editor,
                self.metadata,
                references,
                object,
            ) {
                self.record(
                    Relation::Dispatches,
                    span.to_offset_tuple(),
                    targets,
                    Some(Kind::Event),
                    None,
                );
            }
            if let Some((targets, partially_resolved, stamps)) = self.messenger.dispatch_targets(
                self.location.span_locator(span),
                args,
                self.version,
                (artifacts, self.names, self.metadata, self.methods),
                references,
            ) {
                self.record_message(span, targets, partially_resolved);
                self.evidence.occurrences.last_mut().unwrap().details.stamps = stamps;
            }
        }
        override_eligibility
            .into_iter()
            .filter(|(_, eligible)| !eligible)
            .map(|(method, _)| method_identity(self.metadata, method))
            .collect()
    }

    fn record_message(&mut self, span: Span, targets: Vec<Target>, partially_resolved: bool) {
        self.record(
            Relation::DispatchesMessage,
            span.to_offset_tuple(),
            targets,
            Some(Kind::Message),
            None,
        );
        if partially_resolved {
            let occurrence = self.evidence.occurrences.last().unwrap();
            self.gaps.push(Gap {
                bus: None,
                reason: "php_target_unresolved",
                locator: Some(occurrence.locator.clone()),
                owner: Some(occurrence.source.clone()),
                relation: Some(Relation::DispatchesMessage),
                target_kind: Some(Kind::Message),
                possible_targets: None,
            });
        }
    }
}

fn resolved(identity: Identity) -> Target {
    Target {
        identity,
        resolution: Resolution::Resolved,
        role: None,
        di_supported: false,
    }
}

impl<'ast, 'arena> MutWalker<'ast, 'arena, &AnalysisArtifacts> for FileFacts<'_, 'arena> {
    fn walk_in_call(&mut self, call: &'ast Call<'arena>, artifacts: &mut &AnalysisArtifacts) {
        let occurrence_index = self.evidence.occurrences.len();
        let excluded_overrides = match call {
            Call::Function(call) => {
                self.function(call.function, call.span(), Relation::Calls);
                BTreeSet::new()
            }
            Call::Method(inner) => self.method(
                call.span(),
                Relation::Calls,
                (inner.object, &inner.method, false),
                Some(&inner.argument_list),
                artifacts,
            ),
            Call::NullSafeMethod(inner) => self.method(
                call.span(),
                Relation::Calls,
                (inner.object, &inner.method, false),
                Some(&inner.argument_list),
                artifacts,
            ),
            Call::StaticMethod(inner) => self.method(
                call.span(),
                Relation::Calls,
                (inner.class, &inner.method, true),
                None,
                artifacts,
            ),
        };
        self.messenger.record_call(
            self.location,
            call,
            self.version,
            (artifacts, self.names, self.metadata, self.methods),
            excluded_overrides,
        );
        if let Some((name, routers)) = route_name(
            call,
            self.version,
            (artifacts, self.names, self.metadata, self.methods),
        ) {
            let span = call.span();
            self.evidence.route_references.push(RouteReference {
                name,
                source: self.enclosing(span.start.offset, span.end.offset),
                locator: self.location.span_locator(span),
                routers,
            });
        }
        let (positional, shape) = call_strings(call, self.version, artifacts);
        self.origins
            .record_call(self.location.span_locator(call.span()), shape);
        // The invocation is recorded first, before any derived dispatch edge.
        self.evidence.occurrences[occurrence_index].call_arguments = positional;
    }

    fn walk_in_method(&mut self, method: &'ast Method<'arena>, artifacts: &mut &AnalysisArtifacts) {
        if let Some((_, _, identity)) = self
            .scopes
            .iter()
            .find(|(_, name, identity)| *name == method.name.span && identity.kind == Kind::Method)
        {
            if matches!(method.body, MethodBody::Concrete(_)) {
                self.signatures.insert(
                    identity.name.to_ascii_lowercase(),
                    syntax_signature(method, self.version),
                );
            }
            self.messenger.record_method(
                identity,
                method,
                self.location,
                self.version,
                (artifacts, self.names, self.metadata, self.methods),
            );
            self.origins.record_method(
                identity,
                method,
                artifacts,
                self.names,
                (self.metadata, self.methods),
                self.location,
            );
        }
    }

    fn walk_in_block(&mut self, block: &'ast Block<'arena>, artifacts: &mut &AnalysisArtifacts) {
        let (start, end) = block.span().to_offset_tuple();
        self.origins.record_block(
            &self.enclosing(start, end),
            block,
            artifacts,
            self.names,
            (self.metadata, self.methods),
            self.location,
        );
    }

    fn walk_in_partial_application(
        &mut self,
        expression: &'ast PartialApplication<'arena>,
        artifacts: &mut &AnalysisArtifacts,
    ) {
        let receiver = match expression {
            PartialApplication::Function(function) => {
                self.function(function.function, function.span(), Relation::References);
                return;
            }
            PartialApplication::Method(method) => (method.object, &method.method, false),
            PartialApplication::StaticMethod(method) => (method.class, &method.method, true),
        };
        self.method(
            expression.span(),
            Relation::References,
            receiver,
            None,
            artifacts,
        );
    }

    fn walk_in_extends(&mut self, extends: &'ast Extends<'arena>, _: &mut &AnalysisArtifacts) {
        for name in &extends.types {
            self.named_class(name, Relation::Extends);
        }
    }

    fn walk_in_implements(
        &mut self,
        implements: &'ast Implements<'arena>,
        _: &mut &AnalysisArtifacts,
    ) {
        for name in &implements.types {
            self.named_class(name, Relation::Implements);
        }
    }

    fn walk_in_hint(&mut self, hint: &'ast Hint<'arena>, _: &mut &AnalysisArtifacts) {
        if let Hint::Identifier(name) = hint {
            self.named_class(name, Relation::References);
        }
    }

    fn walk_in_instantiation(
        &mut self,
        instantiation: &'ast Instantiation<'arena>,
        artifacts: &mut &AnalysisArtifacts,
    ) {
        // Literal class names tell the constructed classes exactly.
        let names = artifacts.get_expression_type(instantiation.class.unparenthesized());
        let literals: Option<Vec<_>> = names.and_then(|ty| {
            ty.types
                .iter()
                .map(|atomic| {
                    let class = atomic.get_class_string_value();
                    class
                        .map(|class| class.as_ref().to_vec())
                        .or_else(|| atomic.get_literal_string_value().map(<[u8]>::to_vec))
                })
                .collect()
        });
        self.construction(
            instantiation,
            names.is_some() && literals.is_none(),
            artifacts,
        );
        let literals = literals.into_iter().flatten();
        self.evidence
            .constructed_classes
            .extend(literals.filter_map(|name| class_identity(self.metadata, &name)));
        if let Expression::Identifier(name) = instantiation.class {
            self.named_class(name, Relation::References);
        }
    }

    fn walk_in_anonymous_class(
        &mut self,
        class: &'ast AnonymousClass<'arena>,
        artifacts: &mut &AnalysisArtifacts,
    ) {
        self.construction(class, false, artifacts);
    }
}
