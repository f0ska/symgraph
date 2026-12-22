use std::collections::{BTreeMap, BTreeSet};

use mago_analyzer::artifacts::AnalysisArtifacts;
use mago_analyzer::artifacts::editor::{EditorFileData, MethodReference};
use mago_codex::{identifier::method::MethodIdentifier, metadata::CodebaseMetadata};
use mago_database::file::FileId;
use mago_names::ResolvedNames;
use mago_span::{HasSpan, Span};
use mago_syntax::cst::*;
use mago_syntax::walker::MutWalker;
use symgraph_graph::*;

use crate::{
    event_origins::{
        DispatchArguments, DispatchSignature, EventOrigins, Signature, dispatch_arguments,
    },
    locator,
    method_references::MethodReferences,
};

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
        if !paths.contains_key(&class.span.file_id)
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
                || !paths.contains_key(&method.span.file_id)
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
        add(identity, function.span, function.name_span);
    }
    scopes
}

fn class_identity(metadata: &CodebaseMetadata, name: &[u8]) -> Option<Identity> {
    metadata
        .get_class_like(name)
        .map(|class| Identity::new(Kind::Class, class.original_name.to_string()))
}

pub(super) fn method_identity(metadata: &CodebaseMetadata, method: MethodIdentifier) -> Identity {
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
    path: &'data str,
    excluded_names: BTreeSet<u32>,
    evidence: &'data mut Evidence,
    gaps: &'data mut Vec<Gap>,
    origins: &'data mut EventOrigins,
}

pub(crate) fn extract_file<'arena>(
    program: &Program<'arena>,
    names: &ResolvedNames<'arena>,
    metadata: &CodebaseMetadata,
    (editor, mut artifacts, methods): (&EditorFileData, &AnalysisArtifacts, &MethodReferences<'_>),
    path: &str,
    scopes: &[(Span, Span, Identity)],
    (evidence, gaps, origins): (&mut Evidence, &mut Vec<Gap>, &mut EventOrigins),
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
        path,
        excluded_names,
        evidence,
        gaps,
        origins,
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

impl FileFacts<'_, '_> {
    fn record(
        &mut self,
        relation: Relation,
        (start, end): (u32, u32),
        mut targets: Vec<Target>,
        target_kind: Option<Kind>,
        possible_targets: Option<Vec<Identity>>,
    ) {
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
        let locator = Locator::Php {
            path: self.path.into(),
            start,
            end,
        };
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
        instance_call: Option<(&Expression<'_>, &ArgumentList<'_>, &AnalysisArtifacts)>,
    ) -> BTreeSet<Identity> {
        let references = self.methods.at(span.to_offset_tuple());
        let ambiguity = references.len() > 1;
        let mut targets = Vec::new();
        let mut is_dispatch = false;
        let mut messenger_methods = BTreeSet::new();
        let has_private_binding = instance_call.is_some()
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
            is_dispatch |= instance_call.is_some() && dispatcher_contract(self.metadata, reference);
            if let Some((object, _, _)) = instance_call {
                if messenger_contract(self.metadata, reference) {
                    messenger_methods.insert(reference.method);
                }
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
        self.record(
            relation,
            span.to_offset_tuple(),
            targets,
            Some(Kind::Method),
            None,
        );
        if is_dispatch && let Some((object, args, artifacts)) = instance_call {
            let binding = dispatch_arguments(args, self.origins.version(), artifacts, || {
                dispatch_signature(self.metadata, references, object, self.origins.version())
            });
            self.dispatch(span, binding, artifacts);
        }
        if !messenger_methods.is_empty()
            && let Some((_, args, artifacts)) = instance_call
        {
            self.dispatch_message(span, args, artifacts, messenger_methods);
        }
        override_eligibility
            .into_iter()
            .filter(|(_, eligible)| !eligible)
            .map(|(method, _)| method_identity(self.metadata, method))
            .collect()
    }

    fn dispatch_message(
        &mut self,
        span: Span,
        args: &ArgumentList<'_>,
        artifacts: &AnalysisArtifacts,
        methods: BTreeSet<MethodIdentifier>,
    ) {
        let version = self.origins.version();
        let signatures = methods
            .iter()
            .map(|method| messenger_signature(self.metadata, method, version));
        let mut targets = Vec::new();
        let payload = self.origins.messenger_payload(
            self.path,
            span,
            args,
            (artifacts, self.names, self.metadata, self.methods),
            signatures,
        );
        for identity in payload.classes {
            targets.push(Target {
                identity,
                resolution: Resolution::Possible,
                role: None,
                di_supported: false,
            });
        }
        let partially_resolved = payload.uncertain && !targets.is_empty();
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

    fn dispatch(
        &mut self,
        span: Span,
        binding: Option<DispatchArguments<'_>>,
        artifacts: &AnalysisArtifacts,
    ) {
        let names = match binding {
            Some((event, name)) if name.as_ref().is_none_or(|name| name.is_null(artifacts)) => {
                event
                    .map(|event| event.event_classes(self.editor))
                    .unwrap_or_default()
            }
            Some((_, Some(name))) => name.string(artifacts).into_iter().collect(),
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
                    di_supported: false,
                })
                .collect(),
            Some(Kind::Event),
            None,
        );
    }
}

pub(crate) fn function_candidates<'arena>(
    names: &ResolvedNames<'arena>,
    identifier: &Identifier<'arena>,
) -> impl std::clone::Clone + Iterator<Item = &'arena [u8]> {
    let raw = identifier.value();
    let name = names.resolve(identifier).unwrap_or(raw);
    let fallback = (!names.is_imported(identifier) && !raw.contains(&b'\\')).then_some(raw);
    std::iter::once(name).chain(fallback)
}

fn is_private_method(metadata: &CodebaseMetadata, method: &MethodIdentifier) -> bool {
    metadata
        .get_method_visibility_by_id(method)
        .is_some_and(|visibility| visibility.is_private())
}

pub(crate) fn method_overrides(
    metadata: &CodebaseMetadata,
    reference: &MethodReference,
    object: &Expression<'_>,
) -> Vec<MethodIdentifier> {
    let receiver = reference.receiver_class;
    if reference.static_access
        || exact_construction(object)
        || metadata
            .get_class_like(receiver.as_ref())
            .is_some_and(|class| class.flags.is_final())
    {
        return Vec::new();
    }
    let selector = reference.method.get_method_name();
    metadata
        .get_all_descendants(receiver.as_ref())
        .into_iter()
        .filter_map(|child| {
            let declaring =
                metadata.get_declaring_method_class(child.as_ref(), selector.as_ref())?;
            let method = MethodIdentifier::new(declaring, selector);
            (method != reference.method
                && !metadata.method_is_abstract(child.as_ref(), selector.as_ref()))
            .then_some(method)
        })
        .collect()
}

pub(super) fn dispatch_signature(
    metadata: &CodebaseMetadata,
    references: &[&MethodReference],
    object: &Expression<'_>,
    version: mago_php_version::PHPVersion,
) -> Option<Vec<DispatchSignature>> {
    if references.is_empty() {
        return None;
    }
    let mut signatures = Vec::new();
    for reference in references {
        if reference.magic || reference.uncertain || reference.declaration.is_none() {
            return None;
        }
        for method in
            std::iter::once(reference.method).chain(method_overrides(metadata, reference, object))
        {
            let parameters = &metadata.get_method_by_id(&method)?.parameters;
            let fixed: Vec<_> = parameters
                .iter()
                .take_while(|parameter| !parameter.flags.is_variadic())
                .collect();
            let names = fixed
                .iter()
                .map(|parameter| Some(parameter.name.0.as_ref().strip_prefix(b"$")?.to_vec()))
                .collect::<Option<_>>()?;
            signatures.push(DispatchSignature {
                names,
                event_optional: fixed
                    .first()
                    .is_some_and(|parameter| parameter.flags.has_default())
                    && (version < mago_php_version::PHPVersion::PHP81
                        || fixed.iter().all(|parameter| parameter.flags.has_default())),
                name_defaults_to_null: fixed.get(1).is_some_and(|parameter| {
                    parameter.flags.has_default()
                        && parameter
                            .default_type
                            .as_ref()
                            .is_some_and(|default| default.type_union.is_null())
                }),
            });
        }
    }
    Some(signatures)
}

fn exact_construction(mut receiver: &Expression<'_>) -> bool {
    while let Expression::Parenthesized(parenthesized) = receiver {
        receiver = parenthesized.expression;
    }
    if let Expression::Instantiation(new) = receiver {
        let mut class = new.class;
        while let Expression::Parenthesized(parenthesized) = class {
            class = parenthesized.expression;
        }
        // Late static binding and dynamic class expressions may construct subclasses.
        return matches!(
            class,
            Expression::Identifier(_) | Expression::Self_(_) | Expression::Parent(_)
        );
    }
    matches!(receiver, Expression::AnonymousClass(_))
}

fn resolved(identity: Identity) -> Target {
    Target {
        identity,
        resolution: Resolution::Resolved,
        role: None,
        di_supported: false,
    }
}

pub(super) fn messenger_signature(
    metadata: &CodebaseMetadata,
    method: &MethodIdentifier,
    version: mago_php_version::PHPVersion,
) -> Option<Signature> {
    let parameters = &metadata.get_method_by_id(method)?.parameters;
    let names: Vec<_> = parameters
        .iter()
        .take_while(|parameter| !parameter.flags.is_variadic())
        .map(|parameter| Some(parameter.name.0.as_ref().strip_prefix(b"$")?.to_vec()))
        .collect::<Option<_>>()?;
    let required = parameters[..names.len()]
        .iter()
        .enumerate()
        .filter(|(_, parameter)| !parameter.flags.has_default())
        .map(|(index, _)| index)
        .collect::<Vec<_>>();
    let required = if version >= mago_php_version::PHPVersion::PHP81 {
        required
            .last()
            .map_or_else(Vec::new, |last| (0..=*last).collect())
    } else {
        required
    };
    Some(Signature {
        variadic: names.len() < parameters.len(),
        names,
        required,
    })
}

pub(super) const MESSENGER_ENVELOPE: &[u8] = b"Symfony\\Component\\Messenger\\Envelope";

pub(super) fn messenger_contract(metadata: &CodebaseMetadata, reference: &MethodReference) -> bool {
    !reference.magic
        && reference.declaration.is_some()
        && reference.method.get_method_name().as_ref() == b"dispatch"
        && metadata.is_instance_of(
            reference.receiver_class.as_ref(),
            b"Symfony\\Component\\Messenger\\MessageBusInterface",
        )
}

pub(super) fn dispatcher_contract(
    metadata: &CodebaseMetadata,
    reference: &MethodReference,
) -> bool {
    reference.method.get_method_name().as_ref() == b"dispatch"
        && [
            b"Symfony\\Contracts\\EventDispatcher\\EventDispatcherInterface".as_slice(),
            b"Symfony\\Component\\EventDispatcher\\EventDispatcherInterface".as_slice(),
        ]
        .into_iter()
        .any(|interface| metadata.is_instance_of(reference.receiver_class.as_ref(), interface))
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
                Some((inner.object, &inner.argument_list, artifacts)),
            ),
            Call::NullSafeMethod(inner) => self.method(
                call.span(),
                Relation::Calls,
                Some((inner.object, &inner.argument_list, artifacts)),
            ),
            Call::StaticMethod(_) => self.method(call.span(), Relation::Calls, None),
        };
        let string_value = |expression: &Expression<'_>| {
            let value = match expression.unparenthesized() {
                Expression::Literal(Literal::String(literal)) => literal.value,
                _ => artifacts
                    .get_expression_type(expression.unparenthesized())
                    .and_then(|ty| ty.get_single_literal_string_value()),
            };
            value
                .and_then(|bytes| str::from_utf8(bytes).ok())
                .map(str::to_owned)
        };
        // The invocation is recorded first, before any derived dispatch edge.
        self.evidence.occurrences[occurrence_index].call_arguments = self.origins.record_call(
            self.path,
            call,
            artifacts,
            (self.names, self.metadata, self.methods, excluded_overrides),
            string_value,
        );
    }

    fn walk_in_method(&mut self, method: &'ast Method<'arena>, artifacts: &mut &AnalysisArtifacts) {
        if let Some((_, _, identity)) = self
            .scopes
            .iter()
            .find(|(_, name, identity)| *name == method.name.span && identity.kind == Kind::Method)
        {
            self.origins.record_method(
                identity,
                method,
                artifacts,
                self.names,
                (self.metadata, self.methods),
                self.path,
            );
        }
    }

    fn walk_in_partial_application(
        &mut self,
        expression: &'ast PartialApplication<'arena>,
        _: &mut &AnalysisArtifacts,
    ) {
        match expression {
            PartialApplication::Function(function) => {
                self.function(function.function, function.span(), Relation::References)
            }
            _ => {
                self.method(expression.span(), Relation::References, None);
            }
        }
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
        _: &mut &AnalysisArtifacts,
    ) {
        if let Expression::Identifier(name) = instantiation.class {
            self.named_class(name, Relation::References);
        }
    }
}
