//! Symfony EventDispatcher targets, keys of locally constructed events and one-hop wrapper origins.

use std::collections::{BTreeMap, BTreeSet};

use mago_analyzer::artifacts::{
    AnalysisArtifacts,
    editor::{EditorFileData, MethodReference},
};
use mago_codex::{metadata::CodebaseMetadata, ttype::union::TUnion};
use mago_names::ResolvedNames;
use mago_php_version::{PHPVersion, feature::Feature};
use mago_span::HasSpan;
use mago_syntax::{cst::*, walker::MutWalker};
use symgraph_graph::*;

use crate::{
    SourceLocation,
    arguments::{
        ArgumentEffects, ArgumentTypes, ArgumentValue, CallArgument, CallShape, Signature,
        UnpackedArray, argument_value_is_safe, constant_read_is_safe, discarded_arguments_are_safe,
        empty_arguments, exact_string, literal, metadata_signature, visit_array_values,
    },
    method_references::MethodReferences,
    resolution::{exact_construction, function_candidates, method_overrides, possible_descendants},
    syntax::{
        assignment_statement, instance_call, ordinary_local, statement_value, this_property,
        variable,
    },
    value_origins::{parameter_slot, promoted_property, write_property},
};

pub(crate) struct EventOrigins {
    version: PHPVersion,
    methods: BTreeMap<String, MethodSummary>,
    wrappers: Vec<Vec<Wrapper>>,
    non_positional_calls: BTreeMap<Locator, CallShape<String>>,
}

#[derive(Default)]
struct MethodSummary {
    getter: Option<Getter>,
    key: Option<KeyExpression>,
    constructor_slots: BTreeMap<Vec<u8>, StringBinding>,
    effects: PropertyEffects,
    defaults: Vec<Option<String>>,
}

struct Getter {
    property: Vec<u8>,
    preserves_string: bool,
}

#[derive(Clone, Default)]
struct StringBinding {
    slot: usize,
    preserves_string: bool,
}

#[derive(Clone)]
enum ConstructorValue {
    Forwarded(StringBinding),
    Literal(String),
}

struct KeyExpression {
    delimiter: String,
    parts: Vec<KeyPart>,
    requires_strings: bool,
    preserves_properties: bool,
    has_magic_getter: bool,
}

enum KeyPart {
    Literal(String),
    Getter(String),
    Property(Vec<u8>),
}

struct WrapperLocals<'arena> {
    event: &'arena [u8],
    saved_key: Option<(&'arena [u8], String)>,
    results: BTreeSet<&'arena [u8]>,
}

/// The event local, its construction, the locals in use before it when known,
/// and the values of locals that constructor arguments can read.
type Construction<'a, 'arena> = (
    &'arena [u8],
    &'a Instantiation<'arena>,
    Option<BTreeSet<&'arena [u8]>>,
    &'a dyn Fn(&[u8]) -> Option<ConstructorValue>,
);

struct Wrapper {
    name: Identity,
    dispatch: Locator,
    event_class: String,
    key_method: String,
    saved_key_method: Option<String>,
    constructor_arguments: Vec<Option<ConstructorValue>>,
    constructor_shape: CallShape<ConstructorValue>,
}

type DispatchArguments<'arena> = (Option<ArgumentValue<'arena>>, Option<ArgumentValue<'arena>>);

struct DispatchSignature {
    names: Vec<Vec<u8>>,
    event_optional: bool,
    name_defaults_to_null: bool,
}

fn dispatch_arguments<'arena>(
    arguments: &ArgumentList<'arena>,
    version: PHPVersion,
    artifacts: &AnalysisArtifacts,
    signatures: impl FnOnce() -> Option<Vec<DispatchSignature>>,
) -> Option<DispatchArguments<'arena>> {
    let (prefix, shape) =
        CallShape::known_arguments(arguments, version, ArgumentTypes::new(artifacts))?;
    let unpacked = arguments.arguments.iter().any(Argument::is_unpacked);
    let conventional = Signature {
        names: vec![b"event".to_vec(), b"eventName".to_vec()],
        required: Vec::new(),
        variadic: true,
    };
    let conventional_slots = shape
        .bind(&prefix, &conventional)
        .map(|bound| bound.explicit);
    let needs_signature = if unpacked {
        shape
            .arguments
            .iter()
            .any(|argument| matches!(argument, CallArgument::Named(..)))
            || conventional_slots
                .as_ref()
                .is_some_and(|slots| slots.get(1).is_none())
    } else {
        conventional_slots
            .as_ref()?
            .first()
            .is_none_or(Option::is_none)
    };
    let actual;
    let signature = if needs_signature {
        actual = signatures()?;
        let first = actual.first()?;
        for argument in &shape.arguments {
            if let CallArgument::Named(name, _) = argument {
                let position = first.names.iter().position(|parameter| parameter == name)?;
                if (unpacked && position >= 2 && matches!(name.as_slice(), b"event" | b"eventName"))
                    || actual
                        .iter()
                        .any(|signature| signature.names.get(position) != Some(name))
                {
                    return None;
                }
            }
        }
        Signature {
            names: first.names.clone(),
            required: Vec::new(),
            variadic: false,
        }
    } else {
        actual = Vec::new();
        conventional
    };
    let slots = shape.bind(&prefix, &signature)?.explicit;
    let event = slots.first().copied().flatten().cloned();
    let name = slots.get(1).copied().flatten().cloned();
    if event.is_none()
        && (name.is_none()
            || actual.is_empty()
            || actual.iter().any(|signature| !signature.event_optional))
    {
        return None;
    }
    if unpacked
        && ((name.is_none()
            && actual
                .iter()
                .any(|signature| !signature.name_defaults_to_null))
            || !discarded_arguments_are_safe(
                arguments,
                &slots[..slots.len().min(2)],
                ArgumentTypes::new(artifacts),
            ))
    {
        return None;
    }
    Some((event, name))
}

pub(super) fn dispatch_targets(
    args: &ArgumentList<'_>,
    version: PHPVersion,
    artifacts: &AnalysisArtifacts,
    editor: &EditorFileData,
    metadata: &CodebaseMetadata,
    references: &[&MethodReference],
    object: &Expression<'_>,
) -> Option<Vec<Target>> {
    if !references.iter().any(|reference| {
        !reference.magic
            && reference.declaration.is_some()
            && dispatcher_contract(metadata, reference)
    }) {
        return None;
    }
    let binding = dispatch_arguments(args, version, artifacts, || {
        dispatch_signature(metadata, references, object, version)
    });
    let names = match binding {
        Some((event, name)) if name.as_ref().is_none_or(|name| name.is_null(artifacts)) => event
            .map(|event| event_classes(&event, editor, artifacts, metadata))
            .unwrap_or_default(),
        Some((_, Some(name))) => name.string(artifacts).into_iter().collect(),
        _ => Vec::new(),
    };
    Some(
        names
            .into_iter()
            .map(|name| Target {
                identity: Identity::new(Kind::Event, name),
                resolution: Resolution::Possible,
                role: None,
                di_supported: false,
            })
            .collect(),
    )
}

fn event_classes(
    value: &ArgumentValue<'_>,
    editor: &EditorFileData,
    artifacts: &AnalysisArtifacts,
    metadata: &CodebaseMetadata,
) -> Vec<String> {
    let mut classes: Vec<_> = match value {
        ArgumentValue::Syntax(expression) => editor
            .expression_classes
            .iter()
            .filter(|row| {
                row.span == expression.span().to_offset_tuple()
                    || row.span == expression.unparenthesized().span().to_offset_tuple()
            })
            .flat_map(|row| row.classes.iter().map(ToString::to_string))
            .collect(),
        ArgumentValue::Inferred(_, ty) => value
            .classes_from_union(ty)
            .into_iter()
            .flat_map(|row| row.classes.into_vec())
            .map(|class| class.to_string())
            .collect(),
    };
    if !value.expression().is_some_and(exact_construction)
        && let Some(ty) = value.ty_when_defined(artifacts)
    {
        classes.extend(
            possible_descendants(metadata, ty)
                .into_iter()
                .map(|class| class.original_name.to_string()),
        );
    }
    classes
}

fn dispatch_signature(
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
            let signature = metadata_signature(parameters, version)?;
            let fixed = &parameters[..signature.names.len()];
            signatures.push(DispatchSignature {
                event_optional: !fixed.is_empty() && !signature.required.contains(&0),
                names: signature.names,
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

impl EventOrigins {
    pub(super) fn record_call(&mut self, site: Locator, shape: CallShape<String>) {
        if shape.invalid || !shape.arguments.is_empty() {
            self.non_positional_calls.insert(site, shape);
        }
    }

    pub(crate) fn new(version: PHPVersion) -> Self {
        Self {
            version,
            methods: BTreeMap::new(),
            wrappers: Vec::new(),
            non_positional_calls: BTreeMap::new(),
        }
    }

    pub(crate) fn record_method(
        &mut self,
        identity: &Identity,
        method: &Method<'_>,
        artifacts: &AnalysisArtifacts,
        names: &ResolvedNames<'_>,
        (metadata, methods): (&CodebaseMetadata, &MethodReferences<'_>),
        location: &SourceLocation,
    ) {
        let MethodBody::Concrete(body) = &method.body else {
            return;
        };
        let types = ArgumentTypes {
            artifacts,
            scope: identity
                .name
                .rsplit_once("::")
                .map(|(owner, _)| (owner.as_bytes(), names, metadata)),
        };
        let parameters: Vec<_> = method.parameter_list.parameters.iter().collect();
        let position = |name: &[u8]| {
            parameters.iter().enumerate().find_map(|(slot, parameter)| {
                if parameter.variable.name == name {
                    parameter_slot(slot, parameter)
                } else {
                    None
                }
            })
        };

        let method_metadata = types
            .scope
            .and_then(|(owner, _, metadata)| metadata.get_method(owner, method.name.value));
        let mut summary = MethodSummary {
            defaults: parameters
                .iter()
                .take_while(|parameter| !parameter.is_variadic())
                .enumerate()
                .map(|(index, parameter)| {
                    let default = parameter.default_value.as_ref()?;
                    method_metadata
                        .and_then(|method| method.parameters.get(index))
                        .and_then(|parameter| parameter.default_type.as_ref())
                        .and_then(|default| exact_string(&default.type_union))
                        .or_else(|| types.key_string(default.value))
                })
                .collect(),
            ..MethodSummary::default()
        };
        if parameters.is_empty()
            && let Some(Statement::Return(return_)) = body.statements.iter().next()
            && body.statements.len() == 1
            && let Some(value) = return_.value
        {
            let returns_string = method
                .return_type_hint
                .as_ref()
                .is_none_or(|ty| accepts_string(&ty.hint));
            if let Some((class, _)) = identity.name.rsplit_once("::") {
                let class = class.as_bytes();
                summary.getter = this_property(value).map(|name| Getter {
                    property: name.to_vec(),
                    preserves_string: returns_string && string_field(metadata, class, name),
                });
                if returns_string {
                    summary.key =
                        key_expression(value, class, names, metadata, self.version, types);
                }
            }
        }

        let constructor = identity
            .name
            .to_ascii_lowercase()
            .ends_with("::__construct");
        let mut assignments = BTreeMap::new();
        if constructor && self.version.is_supported(Feature::PromotedProperties) {
            // PHP initializes promoted properties before the constructor body.
            for (slot, parameter) in parameters.iter().enumerate() {
                let Some(name) = promoted_property(parameter) else {
                    continue;
                };
                let direct = parameter.hint.as_ref().is_none_or(accepts_string)
                    && parameter.hooks.is_none()
                    && (self.version.is_supported(Feature::ReadonlyProperties)
                        || !parameter.modifiers.iter().any(Modifier::is_readonly));
                let slot = parameter_slot(slot, parameter).filter(|_| direct);
                assignments.insert(name, slot);
            }
            if !assignments.is_empty() {
                // Reading or writing another property can run a hook that changes the key.
                summary.effects.dynamic_property = identity
                    .name
                    .rsplit_once("::")
                    .and_then(|(class, _)| metadata.get_class_like(class.as_bytes()))
                    .is_none_or(|class| class.properties.values().any(|p| !p.hooks.is_empty()));
            }
        }
        let mut other_statement_seen = false;
        for statement in &body.statements {
            if constructor
                && !other_statement_seen
                && let Some(assignment) = assignment_statement(statement)
                && let Some(name) = this_property(assignment.lhs)
                && let Some(slot) = variable(assignment.rhs).and_then(position)
            {
                write_property(&mut assignments, name, Some(slot));
            } else {
                other_statement_seen = true;
                summary.effects.walk_statement(statement, &mut ());
            }
        }
        let string_binding = |slot: usize| StringBinding {
            slot,
            preserves_string: parameters[slot].hint.as_ref().is_none_or(accepts_string),
        };
        summary.constructor_slots = assignments
            .into_iter()
            .filter_map(|(name, slot)| Some((name.to_vec(), string_binding(slot?))))
            .collect();
        self.methods
            .insert(identity.name.to_ascii_lowercase(), summary);

        let mut statements = body.statements.iter();
        let mut locals = BTreeMap::new();
        let mut bound: BTreeSet<_> = parameters.iter().map(|p| p.variable.name).collect();
        let (object, new) = loop {
            let Some(assignment) = statements.next().and_then(assignment_statement) else {
                return;
            };
            let Some(local) = variable(assignment.lhs).filter(|name| ordinary_local(name)) else {
                return;
            };
            let value = assignment.rhs.unparenthesized();
            if let Expression::Instantiation(new) = value {
                // A direct construction can replace a by-value string
                // parameter without releasing an object.
                if bound.contains(local)
                    && !(locals.is_empty()
                        && position(local).is_some_and(|slot| {
                            matches!(parameters[slot].hint, Some(Hint::String(_)))
                        }))
                {
                    return;
                }
                break (local, new);
            }
            if !bound.insert(local) {
                return;
            }
            let input = if let Some(name) = variable(value) {
                let Some(input) = position(name) else {
                    return;
                };
                Some(ConstructorValue::Forwarded(string_binding(input)))
            } else if matches!(value, Expression::Literal(_)) || constant_read_is_safe(value, types)
            {
                types.key_string(value).map(ConstructorValue::Literal)
            } else {
                return;
            };
            locals.insert(local, input);
        };
        let input = |name: &[u8]| {
            position(name)
                .map(string_binding)
                .map(ConstructorValue::Forwarded)
                .or_else(|| locals.get(name).cloned().flatten())
        };
        self.record_construction(
            identity,
            (object, new, Some(bound), &input),
            statements,
            types,
            (names, metadata, methods),
            location,
        );
    }

    /// Record dispatches that directly follow a local event construction in a
    /// braced block. Earlier statements leave the values of locals unknown, so
    /// only exact constructor arguments contribute to a key here.
    pub(crate) fn record_block(
        &mut self,
        identity: &Identity,
        block: &Block<'_>,
        artifacts: &AnalysisArtifacts,
        names: &ResolvedNames<'_>,
        (metadata, methods): (&CodebaseMetadata, &MethodReferences<'_>),
        location: &SourceLocation,
    ) {
        let types = ArgumentTypes {
            artifacts,
            scope: identity
                .name
                .rsplit_once("::")
                .map(|(owner, _)| (owner.as_bytes(), names, metadata)),
        };
        for (index, statement) in block.statements.iter().enumerate() {
            let Some(assignment) = assignment_statement(statement) else {
                continue;
            };
            let Some(object) = variable(assignment.lhs).filter(|name| ordinary_local(name)) else {
                continue;
            };
            let Expression::Instantiation(new) = assignment.rhs.unparenthesized() else {
                continue;
            };
            self.record_construction(
                identity,
                (object, new, None, &|_| None),
                block.statements.iter().skip(index + 1),
                types,
                (names, metadata, methods),
                location,
            );
        }
    }

    /// Record the dispatches of one constructed event. `bound` lists the locals
    /// in use before the construction, or is `None` when any local may be in use.
    fn record_construction<'ast, 'arena: 'ast>(
        &mut self,
        identity: &Identity,
        (object, new, mut bound, input): Construction<'_, 'arena>,
        statements: impl Iterator<Item = &'ast Statement<'arena>>,
        types: ArgumentTypes<'_, 'arena>,
        (names, metadata, methods): (&ResolvedNames<'_>, &CodebaseMetadata, &MethodReferences<'_>),
        location: &SourceLocation,
    ) {
        let in_use = |bound: &Option<BTreeSet<&[u8]>>, name: &[u8]| {
            bound.as_ref().is_none_or(|bound| bound.contains(name))
        };
        let Expression::Identifier(class) = new.class.unparenthesized() else {
            return;
        };
        let Some(class) = names
            .resolve(class)
            .and_then(|name| metadata.get_class_like(name))
        else {
            return;
        };
        // Only invalidate later reads of parameters that an earlier
        // argument could have written, regardless of named binding order.
        let mut writes = BTreeMap::new();
        let mut dynamic_write = None;
        let mut may_interrupt = false;
        // A constructor with reference parameters can bind an otherwise
        // unused argument local. Track destinations separately from reads.
        let may_bind_arguments = metadata
            .get_method(class.original_name.as_bytes(), b"__construct")
            .is_none_or(|constructor| {
                constructor
                    .parameters
                    .iter()
                    .any(|parameter| parameter.flags.is_by_reference())
            });
        let mut constructor_locals = BTreeSet::new();
        let mut record_effects = |value: &Expression<'_>| {
            if let Some(name) = variable(value) {
                if may_bind_arguments {
                    constructor_locals.insert(name.to_vec());
                }
                return;
            }
            let mut effects = ArgumentEffects::default();
            effects.walk_expression(value, &mut { types });
            may_interrupt |= effects.may_interrupt;
            if effects.may_write {
                let offset = value.span().start.offset;
                if effects.dynamic {
                    dynamic_write.get_or_insert(offset);
                }
                for name in effects.variables {
                    writes.entry(name).or_insert(offset);
                }
            }
        };
        if let Some(arguments) = &new.argument_list {
            for argument in &arguments.arguments {
                visit_array_values(argument.value(), &mut record_effects);
            }
        }
        if may_interrupt
            || (in_use(&bound, object)
                && (dynamic_write.is_some()
                    || writes.contains_key(object)
                    || constructor_locals.contains(object)))
        {
            return;
        }
        if let Some(bound) = &mut bound {
            bound.insert(object);
        }
        let constructor_value = |value: &Expression<'_>| {
            let Some(name) = variable(value) else {
                return types.key_string(value).map(ConstructorValue::Literal);
            };
            let offset = value.span().start.offset;
            if dynamic_write.is_some_and(|start| start < offset)
                || writes.get(name).is_some_and(|&start| start < offset)
            {
                return None;
            }
            input(name)
        };
        let (constructor_arguments, constructor_shape) = new.argument_list.as_ref().map_or_else(
            || (Vec::new(), CallShape::default()),
            |arguments| {
                CallShape::decompose(
                    arguments,
                    constructor_value,
                    Some((
                        self.version,
                        types,
                        |source: &Expression<'_>, ty: &TUnion| {
                            argument_value_is_safe(source, types)
                                .then_some(ty)
                                .and_then(exact_string)
                                .map(ConstructorValue::Literal)
                        },
                    )),
                )
            },
        );

        let accessible_key = |key_method: &str| {
            let event = class.original_name.as_bytes();
            let Some(visibility) = metadata.get_method_visibility(event, key_method.as_bytes())
            else {
                return false;
            };
            if visibility.is_public() {
                return true;
            }
            let Some((owner, _)) = identity.name.rsplit_once("::") else {
                return false;
            };
            let owner = owner.as_bytes();
            owner.eq_ignore_ascii_case(event)
                || (visibility.is_protected()
                    && (metadata.class_extends(owner, event)
                        || metadata.class_extends(event, owner)))
        };
        let mut dispatches = Vec::new();
        let mut tracked = WrapperLocals {
            event: object,
            saved_key: None,
            results: BTreeSet::new(),
        };
        for statement in statements {
            let destination = assignment_statement(statement).and_then(|copy| variable(copy.lhs));
            if assignment_statement(statement).is_some() && !destination.is_some_and(ordinary_local)
            {
                break;
            }
            let value = assignment_statement(statement)
                .map(|copy| copy.rhs)
                .or_else(|| statement_value(statement));
            let Some(Expression::Call(call)) = value.map(Expression::unparenthesized) else {
                break;
            };
            let fresh_destination = destination.is_some_and(|name| {
                !in_use(&bound, name)
                    && !constructor_locals.contains(name)
                    && dynamic_write.is_none()
                    && !writes.contains_key(name)
            });
            if tracked.saved_key.is_none()
                && dispatches.is_empty()
                && fresh_destination
                && let Some(key) = wrapper_key(call, object, self.version, types)
            {
                if !accessible_key(&key) {
                    break;
                }
                let local = destination.unwrap();
                if let Some(bound) = &mut bound {
                    bound.insert(local);
                }
                tracked.saved_key = Some((local, key));
                continue;
            }
            let Some((key_method, preserves_bindings)) = wrapper_dispatch(
                call,
                &tracked,
                destination,
                self.version,
                types,
                metadata,
                methods,
            ) else {
                break;
            };
            if !accessible_key(&key_method) {
                break;
            }
            dispatches.push(Wrapper {
                name: identity.clone(),
                dispatch: location.span_locator(call.span()),
                event_class: class
                    .original_name
                    .to_string()
                    .trim_start_matches('\\')
                    .to_ascii_lowercase(),
                key_method,
                saved_key_method: tracked.saved_key.as_ref().map(|(_, key)| key.clone()),
                constructor_arguments: constructor_arguments.clone(),
                constructor_shape: constructor_shape.clone(),
            });
            // Assigning over a bound local can release an object. The call
            // itself has already evaluated, but a later call may see changed state.
            if matches!(statement, Statement::Return(_))
                || destination.is_some() && !fresh_destination
                || !preserves_bindings
            {
                break;
            }
            if let Some(local) = destination {
                if let Some(bound) = &mut bound {
                    bound.insert(local);
                }
                tracked.results.insert(local);
            }
        }
        if !dispatches.is_empty() {
            self.wrappers.push(dispatches);
        }
    }

    pub(crate) fn extend(
        self,
        evidence: &mut Evidence,
        gaps: &mut Vec<Gap>,
        signatures: &BTreeMap<String, Signature>,
    ) {
        let sites: BTreeSet<_> = evidence
            .occurrences
            .iter()
            .filter(|occurrence| occurrence.relation == Relation::Dispatches)
            .map(|occurrence| occurrence.locator.clone())
            .collect();
        let verified: Vec<_> =
            self.wrappers
                .iter()
                .flat_map(|calls| {
                    calls.iter().take_while(|call| {
                        sites.contains(&call.dispatch)
                            && call.saved_key_method.as_ref().is_none_or(|method| {
                                self.bind_key(call, method, signatures).is_some()
                            })
                    })
                })
                .collect();
        // A key known at the dispatch identifies the event there, whoever calls the method.
        let exact: BTreeMap<_, _> = verified
            .iter()
            .filter_map(|wrapper| {
                let key = self.bind_key(wrapper, &wrapper.key_method, signatures)?;
                Some((&wrapper.dispatch, key.exact()?))
            })
            .collect();
        let mut resolved = BTreeSet::new();
        for occurrence in &mut evidence.occurrences {
            if occurrence.relation == Relation::Dispatches
                && occurrence.targets.is_empty()
                && let Some(name) = exact.get(&occurrence.locator)
            {
                let details = &occurrence.details;
                occurrence.targets.push(Target {
                    identity: Identity::event(
                        name.as_str(),
                        details
                            .dispatcher
                            .as_deref()
                            .filter(|_| details.separate_dispatcher),
                    ),
                    resolution: Resolution::Possible,
                    role: None,
                    di_supported: false,
                });
                resolved.insert(occurrence.locator.clone());
            }
        }
        gaps.retain(|gap| {
            gap.relation != Some(Relation::Dispatches)
                || gap
                    .locator
                    .as_ref()
                    .is_none_or(|locator| !resolved.contains(locator))
        });

        let dispatches: BTreeMap<_, _> = evidence
            .occurrences
            .iter()
            .filter(|occurrence| occurrence.relation == Relation::Dispatches)
            .map(|occurrence| (&occurrence.locator, occurrence))
            .collect();
        let mut by_method = BTreeMap::<String, Vec<_>>::new();
        for wrapper in verified {
            let dispatch = dispatches[&wrapper.dispatch];
            if dispatch.targets.is_empty()
                && let Some(key) = self.bind_key(wrapper, &wrapper.key_method, signatures)
            {
                by_method
                    .entry(wrapper.name.name.to_ascii_lowercase())
                    .or_default()
                    .push((wrapper, key, &dispatch.details));
            }
        }
        let positional_only = CallShape::default();
        let mut sites = BTreeMap::<_, BTreeSet<_>>::new();
        for call in evidence
            .occurrences
            .iter()
            .filter(|row| row.relation == Relation::Calls)
        {
            for target in call
                .targets
                .iter()
                .filter(|target| target.identity.kind == Kind::Method)
            {
                let Some(wrappers) = by_method.get(&target.identity.name.to_ascii_lowercase())
                else {
                    continue;
                };
                let method_key = target.identity.name.to_ascii_lowercase();
                let method = &self.methods[&method_key];
                let shape = self
                    .non_positional_calls
                    .get(&call.locator)
                    .unwrap_or(&positional_only);
                let Some(arguments) = shape.bind(&call.call_arguments, &signatures[&method_key])
                else {
                    continue;
                };
                for (wrapper, key, details) in wrappers {
                    let requires_strings = key.parts.iter().any(|part| match part {
                        BoundPart::Literal(_) => false,
                        BoundPart::Exact(_) => true,
                        BoundPart::Slot(binding) => arguments.definitely_omitted(binding.slot),
                    });
                    let Some(parts) = key
                        .parts
                        .iter()
                        .map(|part| match part {
                            BoundPart::Literal(string) | BoundPart::Exact(string) => Some(*string),
                            BoundPart::Slot(binding) => {
                                let index = binding.slot;
                                if requires_strings && !binding.preserves_string {
                                    return None;
                                }
                                if arguments.definitely_omitted(index) {
                                    method.defaults.get(index)?.as_deref()
                                } else {
                                    arguments.explicit.get(index)?.map(String::as_str)
                                }
                            }
                        })
                        .collect::<Option<Vec<_>>>()
                    else {
                        continue;
                    };
                    sites
                        .entry((
                            call.locator.clone(),
                            call.source.clone(),
                            Identity::event(
                                parts.join(key.delimiter),
                                details
                                    .dispatcher
                                    .as_deref()
                                    .filter(|_| details.separate_dispatcher),
                            ),
                        ))
                        .or_default()
                        .insert(DispatchPath {
                            sending: None,
                            stamps: Default::default(),
                            wrapper: wrapper.name.clone(),
                            dispatch: wrapper.dispatch.clone(),
                            dispatcher: details.dispatcher.clone(),
                        });
                }
            }
        }
        evidence.occurrences.extend(sites.into_iter().map(
            |((locator, source, identity), paths)| Occurrence {
                relation: Relation::Dispatches,
                targets: vec![Target {
                    identity,
                    resolution: Resolution::Possible,
                    role: None,
                    di_supported: false,
                }],
                source,
                locator,
                producer: Producer::Php,
                details: Details {
                    dispatch_path: paths.into_iter().collect(),
                    ..Details::default()
                },
                call_arguments: Vec::new(),
            },
        ));
    }

    fn bind_key<'a>(
        &'a self,
        wrapper: &'a Wrapper,
        key_method: &str,
        signatures: &BTreeMap<String, Signature>,
    ) -> Option<BoundKey<'a>> {
        let class = &wrapper.event_class;
        let constructor_key = format!("{class}::__construct");
        let constructor = self.methods.get(&constructor_key)?;
        let arguments = wrapper.constructor_shape.bind(
            &wrapper.constructor_arguments,
            &signatures[&constructor_key],
        )?;
        let key = self
            .methods
            .get(&format!("{class}::{key_method}"))?
            .key
            .as_ref()?;
        let mut effects = PropertyEffects::default();
        effects.include(
            class,
            &constructor.effects,
            &self.methods,
            &mut BTreeSet::new(),
        );
        let parts = key
            .parts
            .iter()
            .map(|part| {
                let (prop, getter_preserves_string) = match part {
                    KeyPart::Literal(value) => return Some(BoundPart::Literal(value)),
                    KeyPart::Property(name) => (name, true),
                    KeyPart::Getter(method) => {
                        let getter = self
                            .methods
                            .get(&format!("{class}::{method}"))?
                            .getter
                            .as_ref()?;
                        if key.requires_strings && !getter.preserves_string {
                            return None;
                        }
                        (&getter.property, getter.preserves_string)
                    }
                };
                if effects.dynamic_property || effects.properties.contains(prop) {
                    return None;
                }
                let binding = constructor.constructor_slots.get(prop)?;
                // The bound field is initialized before the getter reads it. Other
                // property accesses during construction could invoke __get.
                let preserves_string = key.preserves_properties
                    && (!key.has_magic_getter || effects.properties.is_empty())
                    && getter_preserves_string
                    && binding.preserves_string;
                if arguments.definitely_omitted(binding.slot) && preserves_string {
                    return constructor
                        .defaults
                        .get(binding.slot)?
                        .as_deref()
                        .map(BoundPart::Exact);
                }
                match arguments.explicit.get(binding.slot)?.as_ref()? {
                    ConstructorValue::Forwarded(forwarded)
                        if !key.requires_strings
                            || (preserves_string && forwarded.preserves_string) =>
                    {
                        Some(BoundPart::Slot(StringBinding {
                            slot: forwarded.slot,
                            preserves_string: preserves_string && forwarded.preserves_string,
                        }))
                    }
                    ConstructorValue::Literal(value) if preserves_string => {
                        Some(BoundPart::Exact(value))
                    }
                    _ => None,
                }
            })
            .collect::<Option<_>>()?;
        Some(BoundKey {
            delimiter: &key.delimiter,
            parts,
        })
    }
}

struct BoundKey<'a> {
    delimiter: &'a str,
    parts: Vec<BoundPart<'a>>,
}

impl BoundKey<'_> {
    fn exact(&self) -> Option<String> {
        let parts: Vec<_> = self
            .parts
            .iter()
            .map(|part| match part {
                BoundPart::Literal(string) | BoundPart::Exact(string) => Some(*string),
                BoundPart::Slot(_) => None,
            })
            .collect::<Option<_>>()?;
        Some(parts.join(self.delimiter))
    }
}

enum BoundPart<'a> {
    Literal(&'a str),
    Exact(&'a str),
    Slot(StringBinding),
}

/// Property access in an unsupported statement may modify that property.
/// Collect accesses and same-object calls even inside control flow.
#[derive(Default)]
struct PropertyEffects {
    properties: BTreeSet<Vec<u8>>,
    dynamic_property: bool,
    calls: BTreeSet<String>,
}

impl PropertyEffects {
    fn include(
        &mut self,
        class: &str,
        effects: &Self,
        methods: &BTreeMap<String, MethodSummary>,
        seen: &mut BTreeSet<String>,
    ) {
        self.properties.extend(effects.properties.iter().cloned());
        self.dynamic_property |= effects.dynamic_property;
        for call in &effects.calls {
            let method = format!("{class}::{call}");
            if seen.insert(method.clone()) {
                let Some(summary) = methods.get(&method) else {
                    // An inherited or otherwise unresolved method can write any property.
                    self.dynamic_property = true;
                    return;
                };
                self.properties
                    .extend(summary.constructor_slots.keys().cloned());
                self.include(class, &summary.effects, methods, seen);
            }
        }
    }
}

impl<'ast, 'arena> MutWalker<'ast, 'arena, ()> for PropertyEffects {
    fn walk_in_assignment(&mut self, assignment: &'ast Assignment<'arena>, _: &mut ()) {
        // An alias can write any property of the same object.
        if assignment.operator.is_assign() && variable(assignment.rhs) == Some(b"$this") {
            self.dynamic_property = true;
        }
    }

    fn walk_in_access(&mut self, access: &'ast Access<'arena>, _: &mut ()) {
        let (object, selector) = match access {
            Access::Property(prop) => (prop.object, &prop.property),
            Access::NullSafeProperty(prop) => (prop.object, &prop.property),
            _ => return,
        };
        if variable(object) == Some(b"$this") {
            if let ClassLikeMemberSelector::Identifier(name) = selector {
                self.properties.insert(name.value.to_vec());
            } else {
                self.dynamic_property = true;
            }
        }
    }

    fn walk_in_call(&mut self, call: &'ast Call<'arena>, _: &mut ()) {
        let Some((object, selector)) = instance_call(call) else {
            return;
        };
        if variable(object) == Some(b"$this") {
            if let Some(selector) = method_name(selector) {
                self.calls.insert(selector);
            } else {
                self.dynamic_property = true;
            }
        }
    }
}

fn accepts_string(hint: &Hint<'_>) -> bool {
    match hint {
        Hint::String(_) | Hint::Mixed(_) => true,
        Hint::Nullable(inner) => accepts_string(inner.hint),
        Hint::Parenthesized(inner) => accepts_string(inner.hint),
        Hint::Union(union) => accepts_string(union.left) || accepts_string(union.right),
        _ => false,
    }
}

fn method_name(selector: &ClassLikeMemberSelector<'_>) -> Option<String> {
    let ClassLikeMemberSelector::Identifier(name) = selector else {
        return None;
    };
    Some(str::from_utf8(name.value).ok()?.to_ascii_lowercase())
}

fn wrapper_key<'arena>(
    call: &Call<'arena>,
    object: &[u8],
    version: PHPVersion,
    types: ArgumentTypes<'_, 'arena>,
) -> Option<String> {
    let (receiver, selector) = instance_call(call)?;
    if variable(receiver)? != object || !empty_arguments(call.get_argument_list(), version, types) {
        return None;
    }
    method_name(selector)
}

fn wrapper_dispatch<'arena>(
    call: &Call<'arena>,
    locals: &WrapperLocals<'arena>,
    destination: Option<&[u8]>,
    version: PHPVersion,
    types: ArgumentTypes<'_, 'arena>,
    metadata: &CodebaseMetadata,
    methods: &MethodReferences<'_>,
) -> Option<(String, bool)> {
    let (receiver, selector) = instance_call(call)?;
    method_name(selector)?;
    let arguments = call.get_argument_list();
    let references = methods.at(call.span().to_offset_tuple());
    let (event, name) = dispatch_arguments(arguments, version, types.artifacts, || {
        dispatch_signature(metadata, references, receiver, version)
    })?;
    let event = event?.expression()?;
    if variable(event)? != locals.event {
        return None;
    }
    let name_value = name?.expression()?;
    let key = match name_value.unparenthesized() {
        Expression::Call(key) => wrapper_key(key, locals.event, version, types)?,
        value => {
            let (local, key) = locals.saved_key.as_ref()?;
            if variable(value)? != *local {
                return None;
            }
            key.clone()
        }
    };
    let tracked = |effects: &ArgumentEffects| {
        effects.variables.contains(locals.event)
            || locals
                .saved_key
                .as_ref()
                .is_some_and(|(name, _)| effects.variables.contains(*name))
            || locals
                .results
                .iter()
                .any(|name| effects.variables.contains(*name))
    };
    let unsafe_effects = |effects: &ArgumentEffects| {
        effects.may_interrupt
            || effects.may_convert_object_to_string
            || ((effects.may_write || effects.may_run_user_code)
                && (effects.dynamic || tracked(effects)))
    };
    let may_bind_destination = |effects: &ArgumentEffects| {
        destination.is_some_and(|name| effects.may_write && effects.variables.contains(name))
    };
    let mut receiver_effects = ArgumentEffects::default();
    receiver_effects.walk_expression(receiver, &mut { types });
    if unsafe_effects(&receiver_effects) {
        return None;
    }
    let mut unsafe_arguments = false;
    let mut forwards_tracked_local = false;
    let mut binds_destination = may_bind_destination(&receiver_effects);
    for argument in &arguments.arguments {
        let mut visit = |value: &Expression<'_>| {
            if value.span() != event.span() && value.span() != name_value.span() {
                let mut effects = ArgumentEffects::default();
                effects.walk_expression(value, &mut { types });
                unsafe_arguments |= unsafe_effects(&effects);
                forwards_tracked_local |= tracked(&effects);
                // Assigning the result can destroy an object installed by evaluation.
                binds_destination |= may_bind_destination(&effects)
                    || destination.is_some_and(|name| effects.variables.contains(name));
            }
        };
        if argument.is_unpacked() {
            visit_array_values(argument.value(), &mut visit);
        } else {
            visit(argument.value());
        }
    }
    if unsafe_arguments {
        return None;
    }
    // The standard dispatch inputs are by value. Extra arguments can bind
    // references in a concrete implementation, so check all candidate declarations.
    let preserves_bindings = !forwards_tracked_local
        || (!references.is_empty()
            && references.iter().all(|reference| {
                !reference.uncertain
                    && !reference.magic
                    && std::iter::once(reference.method)
                        .chain(method_overrides(metadata, reference, receiver))
                        .all(|method| {
                            metadata.get_method_by_id(&method).is_some_and(|method| {
                                method
                                    .parameters
                                    .iter()
                                    .all(|parameter| !parameter.flags.is_by_reference())
                            })
                        })
            }));
    Some((key, preserves_bindings && !binds_destination))
}

fn string_field(metadata: &CodebaseMetadata, class: &[u8], name: &[u8]) -> bool {
    // Mago indexes declarations with the leading '$' omitted by the selector.
    metadata
        .get_declaring_property(class, &[b"$", name].concat())
        .is_some_and(|field| {
            field
                .type_declaration_metadata
                .as_ref()
                .is_none_or(|ty| ty.type_union.has_string() || ty.type_union.is_mixed())
        })
}

fn key_part<'arena>(
    expression: &Expression<'arena>,
    version: PHPVersion,
    types: ArgumentTypes<'_, 'arena>,
) -> Option<KeyPart> {
    if let Some(text) = literal(expression) {
        return Some(KeyPart::Literal(text));
    }
    if let Some(name) = this_property(expression) {
        return Some(KeyPart::Property(name.to_vec()));
    }
    let Expression::Call(Call::Method(call)) = expression.unparenthesized() else {
        return None;
    };
    if variable(call.object)? != b"$this" || !empty_arguments(&call.argument_list, version, types) {
        return None;
    }
    Some(KeyPart::Getter(method_name(&call.method)?))
}

fn argument_part<'arena>(
    value: &ArgumentValue<'arena>,
    version: PHPVersion,
    types: ArgumentTypes<'_, 'arena>,
) -> Option<KeyPart> {
    match value {
        ArgumentValue::Syntax(expression) => types
            .key_string(expression)
            .map(KeyPart::Literal)
            .or_else(|| key_part(expression, version, types)),
        ArgumentValue::Inferred(_, ty) => exact_string(ty).map(KeyPart::Literal),
    }
}

// Discarded values and evaluated keys still execute.
fn sprintf_parts<'arena>(
    arguments: &ArgumentList<'arena>,
    version: PHPVersion,
    types: ArgumentTypes<'_, 'arena>,
) -> Option<Vec<KeyPart>> {
    let (prefix, shape) = CallShape::known_arguments(arguments, version, types)?;
    let signature = Signature {
        names: vec![b"format".to_vec()],
        required: vec![0],
        variadic: true,
    };
    if shape
        .arguments
        .iter()
        .any(|argument| matches!(argument, CallArgument::Named(name, _) if name != b"format"))
    {
        return None;
    }
    let slots = shape.bind(&prefix, &signature)?.explicit;
    if !discarded_arguments_are_safe(arguments, &slots, types) {
        return None;
    }
    let mut arguments = slots.into_iter();
    let format = arguments.next()??.key_string(types)?;
    let values = arguments.collect::<Option<Vec<_>>>()?;

    let mut parts = Vec::new();
    let mut used = vec![false; values.len()];
    let mut next = 0;
    let mut rest = format.as_str();
    while let Some((prefix, spec)) = rest.split_once('%') {
        if !prefix.is_empty() {
            parts.push(KeyPart::Literal(prefix.to_owned()));
        }
        if let Some(tail) = spec.strip_prefix('%') {
            parts.push(KeyPart::Literal("%".to_owned()));
            rest = tail;
            continue;
        }
        // Numbered placeholders do not advance PHP's sequential argument index.
        let index = if let Some(tail) = spec.strip_prefix('s') {
            rest = tail;
            next += 1;
            next - 1
        } else {
            let (position, tail) = spec.split_once("$s")?;
            if !position.bytes().all(|byte| byte.is_ascii_digit()) {
                return None;
            }
            rest = tail;
            position.parse::<usize>().ok()?.checked_sub(1)?
        };
        parts.push(argument_part(values.get(index)?, version, types)?);
        used[index] = true;
    }
    if !rest.is_empty() {
        parts.push(KeyPart::Literal(rest.to_owned()));
    }
    // PHP evaluates unused arguments too. Even a property read can throw.
    if values
        .iter()
        .zip(used)
        .any(|(value, used)| !used && value.key_string(types).is_none())
    {
        return None;
    }
    Some(parts)
}

fn key_expression<'arena>(
    expression: &Expression<'arena>,
    class: &[u8],
    names: &ResolvedNames<'_>,
    metadata: &CodebaseMetadata,
    version: PHPVersion,
    types: ArgumentTypes<'_, 'arena>,
) -> Option<KeyExpression> {
    let mut delimiter = String::new();
    let mut parts = Vec::new();
    let mut requires_strings = true;
    if let Expression::Call(Call::Function(call)) = expression.unparenthesized() {
        let Expression::Identifier(identifier) = call.function.unparenthesized() else {
            return None;
        };
        let function =
            function_candidates(names, identifier).find_map(|name| metadata.get_function(name))?;
        let name = function.original_name.as_ref();
        if name.eq_ignore_ascii_case(b"sprintf") {
            parts = sprintf_parts(&call.argument_list, version, types)?;
        } else {
            let implode = name.eq_ignore_ascii_case(b"implode");
            if !implode && !name.eq_ignore_ascii_case(b"join") {
                return None;
            }
            let (prefix, shape) = CallShape::known_arguments(&call.argument_list, version, types)?;
            let signature = Signature {
                names: vec![b"separator".to_vec(), b"array".to_vec()],
                required: vec![0],
                variadic: false,
            };
            let slots = shape.bind(&prefix, &signature)?.explicit;
            if !discarded_arguments_are_safe(&call.argument_list, &slots, types) {
                return None;
            }
            let (pieces, two_arguments) = match slots.as_slice() {
                [Some(pieces)] => (pieces, false),
                [Some(separator), Some(pieces)] => {
                    delimiter = separator.key_string(types)?;
                    (pieces, true)
                }
                _ => return None,
            };
            let inferred = |source, ty: &TUnion| Some(ArgumentValue::Inferred(source, ty.clone()));
            let array = match pieces {
                ArgumentValue::Syntax(expression) => UnpackedArray::read(
                    expression,
                    version,
                    types,
                    &|expr| Some(ArgumentValue::Syntax(expr)),
                    &inferred,
                )?,
                ArgumentValue::Inferred(source, ty) => {
                    UnpackedArray::from_type(Some(ty), |ty| inferred(source, ty))?
                }
            };
            if array.uncertain || !array.ordered {
                return None;
            }
            let mut retained = BTreeSet::new();
            for (_, value) in array.entries {
                let value = value?;
                if let Some(expr) = value.expression() {
                    retained.insert(expr.span().to_offset_tuple());
                }
                parts.push(argument_part(&value, version, types)?);
            }
            if let Some(expression) = pieces.expression() {
                let mut safe = true;
                visit_array_values(expression, &mut |value| {
                    safe &= retained.contains(&value.span().to_offset_tuple())
                        || argument_value_is_safe(value, types);
                });
                if !safe {
                    return None;
                }
            }
            // Preserve the original two-argument implode path for getter-only keys.
            requires_strings = !implode
                || !two_arguments
                || parts
                    .iter()
                    .any(|part| matches!(part, KeyPart::Property(_)));
        }
    } else {
        // Traverse concatenations in source order without recursing down long chains.
        let mut pending = vec![expression];
        while let Some(value) = pending.pop() {
            match value.unparenthesized() {
                Expression::Binary(binary) if binary.operator.is_concatenation() => {
                    pending.push(binary.rhs);
                    pending.push(binary.lhs);
                }
                Expression::CompositeString(CompositeString::Interpolated(string)) => {
                    for part in &string.parts {
                        parts.push(match part {
                            StringPart::Literal(text) => {
                                KeyPart::Literal(str::from_utf8(text.value?).ok()?.to_owned())
                            }
                            StringPart::Expression(expr) => key_part(expr, version, types)?,
                            StringPart::BracedExpression(expr) => {
                                key_part(expr.expression, version, types)?
                            }
                        });
                    }
                }
                other => parts.push(key_part(other, version, types)?),
            }
        }
    }
    if requires_strings {
        for part in &parts {
            if let KeyPart::Property(name) = part
                && !string_field(metadata, class, name)
            {
                return None;
            }
        }
    }
    // Accessing a different field during construction can change the key.
    let fields = &metadata.get_class_like(class)?.declaring_property_ids;
    let preserves_properties = fields.keys().all(|name| {
        metadata
            .get_declaring_property(class, name.as_bytes())
            .is_some_and(|field| field.hooks.is_empty())
    }) && !metadata.method_exists(class, b"__set");
    let has_magic_getter = metadata.method_exists(class, b"__get");
    if requires_strings && (!preserves_properties || has_magic_getter) {
        return None;
    }
    Some(KeyExpression {
        delimiter,
        parts,
        requires_strings,
        preserves_properties,
        has_magic_getter,
    })
}
