//! Build-local message dispatch paths through one PHP method.

mod stamps;

use stamps::{StampOperation, StampOperations};

use std::collections::{BTreeMap, BTreeSet};

use mago_analyzer::artifacts::{
    AnalysisArtifacts,
    editor::{ExpressionClasses, MethodReference},
};
use mago_codex::{
    identifier::method::MethodIdentifier,
    metadata::{CodebaseMetadata, function_like::FunctionLikeMetadata},
    ttype::{
        atomic::array::TArray,
        atomic::{TAtomic, object::TObject},
        comparator::{ComparisonResult, union_comparator},
        get_named_object,
        union::TUnion,
    },
};
use mago_names::ResolvedNames;
use mago_php_version::PHPVersion;
use mago_span::HasSpan;
use mago_syntax::{cst::*, walker::MutWalker};
use symgraph_graph::*;

use crate::{
    SourceLocation,
    arguments::{
        ArgumentEffects, ArgumentTypes, ArgumentValue, BoundArguments, CallArgument, CallShape,
        Signature, UnpackedArray, argument_value_is_safe, constant_read_is_safe,
        discarded_arguments_are_safe, metadata_signature, visit_array_values,
    },
    method_references::MethodReferences,
    resolution::{exact_construction, method_overrides, possible_descendants},
    syntax::{assignment_statement, instance_call, ordinary_local, statement_value, variable},
    value_origins::parameter_slot,
};

#[derive(Default)]
pub(super) struct MessengerOrigins {
    wrappers: BTreeMap<String, Vec<MessageWrapper>>,
    calls: BTreeMap<Locator, MessageArguments>,
    locals_at_call: BTreeMap<Locator, BTreeMap<Vec<u8>, MessageArgument>>,
}

struct MessageArguments {
    positional: Vec<Option<ObjectArgument>>,
    shape: CallShape<ObjectArgument>,
    excluded_overrides: BTreeSet<Identity>,
}

struct ObjectArgument {
    value: MessageArgument,
    ty: TUnion,
    stamp_argument: StampOperations,
    stamp_string: Option<String>,
    stamp_names: Option<Vec<String>>,
}

struct OperationArguments<'arena> {
    fixed: Vec<Option<ArgumentValue<'arena>>>,
    variadic: Vec<Option<ArgumentValue<'arena>>>,
}

struct MessageWrapper {
    method: Identity,
    dispatch: Locator,
    stamps: StampOperations,
    forwarded: Option<(usize, bool)>,
    classes: BTreeSet<Identity>,
}

#[derive(Clone, Default)]
struct MessageTargets {
    pub classes: BTreeSet<Identity>,
    pub uncertain: bool,
}

impl MessageTargets {
    fn unresolved() -> Self {
        Self {
            uncertain: true,
            ..Self::default()
        }
    }

    fn extend(&mut self, other: Self) {
        self.classes.extend(other.classes);
        self.uncertain |= other.uncertain;
    }
}

#[derive(Clone)]
struct MessageAlternative {
    actual: Identity,
    actual_type: TUnion,
    payload: MessageTargets,
}

#[derive(Clone)]
struct MessageArgument {
    alternatives: Vec<MessageAlternative>,
    uncertain: bool,
    forwarded: Option<(usize, bool)>,
    fixed: bool,
    unresolved_operation: bool,
    stamps: StampOperations,
    stamp_slot: Option<usize>,
    stamp_argument: Option<StampOperations>,
}

impl MessageArgument {
    fn targets(&self, payload: bool) -> MessageTargets {
        let mut targets = MessageTargets {
            uncertain: self.uncertain,
            ..Default::default()
        };
        for alternative in &self.alternatives {
            if payload {
                targets.extend(alternative.payload.clone());
            } else {
                targets.classes.insert(alternative.actual.clone());
            }
        }
        targets
    }
}

struct PayloadResolver<'a, 'arena> {
    types: ArgumentTypes<'a, 'arena>,
    methods: &'a MethodReferences<'a>,
    version: PHPVersion,
}

impl<'a, 'arena> PayloadResolver<'a, 'arena> {
    fn metadata(&self) -> &CodebaseMetadata {
        self.types.scope.unwrap().2
    }

    fn typed(&self, ty: Option<&TUnion>, span: (u32, u32)) -> MessageArgument {
        self.instances(ty, span, false)
    }

    /// With `exact`, the value is an instance of a class in `ty` and never of a descendant.
    fn instances(&self, ty: Option<&TUnion>, span: (u32, u32), exact: bool) -> MessageArgument {
        let mut result = MessageArgument {
            alternatives: Vec::new(),
            uncertain: ty.is_none_or(TUnion::possibly_undefined),
            forwarded: None,
            fixed: false,
            unresolved_operation: false,
            stamps: Vec::new(),
            stamp_slot: None,
            stamp_argument: None,
        };
        if let Some(ty) = ty {
            for atomic in ty.types.iter() {
                let union = TUnion::from_atomic(atomic.clone());
                let Some(classes) = ExpressionClasses::from_union(span, &union) else {
                    result.uncertain = true;
                    continue;
                };
                result.uncertain |= classes.uncertain;
                let descendants = (!exact)
                    .then(|| possible_descendants(self.metadata(), &union))
                    .into_iter()
                    .flatten()
                    .map(|class| class.original_name);
                for class in classes.classes.into_iter().chain(descendants) {
                    let actual = message_identity(self.metadata(), class.as_ref());
                    let payload = if class.as_ref().eq_ignore_ascii_case(MESSENGER_ENVELOPE) {
                        let parameter = match atomic {
                            TAtomic::Object(object) => {
                                object.get_type_parameters().and_then(|p| p.first())
                            }
                            _ => None,
                        };
                        self.typed(parameter, span).targets(false)
                    } else {
                        MessageTargets {
                            classes: [actual.clone()].into(),
                            uncertain: false,
                        }
                    };
                    result.alternatives.push(MessageAlternative {
                        actual,
                        actual_type: get_named_object(class, None),
                        payload,
                    });
                }
            }
        }
        if result.uncertain
            || result.alternatives.iter().any(|alternative| {
                alternative
                    .actual
                    .name
                    .as_bytes()
                    .eq_ignore_ascii_case(MESSENGER_ENVELOPE)
            })
        {
            result.stamps.push(StampOperation::Unknown);
        }
        result
    }

    fn argument(
        &self,
        argument: &ArgumentValue<'arena>,
        locals: &BTreeMap<Vec<u8>, MessageArgument>,
    ) -> MessageArgument {
        match argument {
            ArgumentValue::Syntax(expression) => self.expression(expression, locals),
            ArgumentValue::Inferred(source, ty) => {
                self.typed(Some(ty), source.span().to_offset_tuple())
            }
        }
    }

    fn expression(
        &self,
        expression: &Expression<'arena>,
        locals: &BTreeMap<Vec<u8>, MessageArgument>,
    ) -> MessageArgument {
        if let Some(local) = variable(expression).and_then(|name| locals.get(name)) {
            if !local.alternatives.is_empty() || local.fixed {
                return local.clone();
            }
            let mut value = self.typed(
                self.types.get(expression),
                expression.span().to_offset_tuple(),
            );
            value.forwarded = local.forwarded;
            value.stamps = local.stamps.clone();
            value.stamp_slot = local.stamp_slot;
            value.stamp_argument = local.stamp_argument.clone();
            return value;
        }
        if let Some((operation, args, receiver)) = self.operation(expression) {
            let stamp_escape = self.stamp_inputs_may_escape(expression, locals);
            let span = expression.span().to_offset_tuple();
            let unresolved = || MessageArgument {
                unresolved_operation: true,
                ..self.typed(None, span)
            };
            let Some(OperationArguments { fixed, variadic }) =
                args.and_then(|args| self.operation_arguments(operation, args))
            else {
                return unresolved();
            };
            if let Some(receiver) = receiver {
                let mut input = self.expression(receiver, locals);
                if operation.get_method_name().as_ref() == b"with" {
                    input.stamps.extend(variadic.into_iter().flat_map(|value| {
                        value.map_or_else(
                            || vec![StampOperation::Unknown],
                            |value| self.stamp_argument(&value, locals, false),
                        )
                    }));
                } else {
                    input.stamps.push(
                        self.stamp_removal(operation, fixed.first().and_then(Option::as_ref)),
                    );
                }
                if stamp_escape {
                    input.stamps = vec![StampOperation::Unknown];
                }
                return input;
            }
            let unwrap = operation.get_method_name().as_ref() == b"wrap";
            let Some(argument) = fixed.first().and_then(Option::as_ref) else {
                return unresolved();
            };
            let declaration = self
                .metadata()
                .get_method_by_id(&operation)
                .and_then(|method| method.parameters.first())
                .and_then(|parameter| parameter.get_type_declaration_metadata());
            if argument
                .ty(self.types.artifacts)
                .zip(declaration)
                .is_some_and(|(ty, declaration)| {
                    !union_comparator::can_expression_types_be_identical(
                        self.metadata(),
                        ty,
                        &declaration.type_union,
                        false,
                        true,
                    )
                })
            {
                return unresolved();
            }
            let input = self.argument(argument, locals);
            if input.unresolved_operation {
                return unresolved();
            }
            let Some(envelope) = self.metadata().get_class_like(MESSENGER_ENVELOPE) else {
                return unresolved();
            };
            let mut stamps = if unwrap {
                input.stamps.clone()
            } else {
                Vec::new()
            };
            if let Some(Some(argument)) = fixed.get(1) {
                stamps.extend(self.stamp_argument(argument, locals, true));
            }
            if stamp_escape {
                stamps = vec![StampOperation::Unknown];
            }
            return MessageArgument {
                alternatives: vec![MessageAlternative {
                    actual: message_identity(self.metadata(), envelope.name.as_ref()),
                    actual_type: get_named_object(envelope.name, None),
                    payload: input.targets(unwrap),
                }],
                uncertain: input.uncertain,
                forwarded: input
                    .forwarded
                    .filter(|_| unwrap || !input.fixed)
                    .map(|(slot, payload)| (slot, if input.fixed { payload } else { unwrap })),
                fixed: true,
                unresolved_operation: false,
                stamps,
                stamp_slot: None,
                stamp_argument: None,
            };
        }
        let mut value = self.instances(
            self.types.get(expression),
            expression.span().to_offset_tuple(),
            exact_construction(expression),
        );
        value.fixed = matches!(expression.unparenthesized(), Expression::Instantiation(_));
        value
    }

    fn invalidate_envelope(
        &self,
        expression: &Expression<'arena>,
        locals: &mut BTreeMap<Vec<u8>, MessageArgument>,
    ) -> bool {
        let Some(name) = variable(expression) else {
            if safe_scalar_read(expression, self.types) {
                return false;
            }
            let mut effects = ArgumentEffects::default();
            effects.walk_expression(expression, &mut { self.types });
            let escaped = effects.dynamic
                || effects
                    .variables
                    .iter()
                    .any(|name| locals.contains_key(name));
            if escaped {
                self.invalidate_local_stamps(locals);
            }
            return escaped;
        };
        if !locals.contains_key(name) {
            return false;
        }
        let mut value = self.expression(expression, locals);
        let mut escaped = false;
        for alternative in &mut value.alternatives {
            if alternative
                .actual
                .name
                .as_bytes()
                .eq_ignore_ascii_case(MESSENGER_ENVELOPE)
            {
                alternative.payload = MessageTargets::unresolved();
                escaped = true;
            }
        }
        if escaped
            || value
                .stamp_argument
                .as_ref()
                .is_some_and(|operations| !operations.is_empty())
            || value.stamp_slot.is_some()
        {
            self.invalidate_local_stamps(locals);
            value.stamps = vec![StampOperation::Unknown];
            value.stamp_slot = None;
            value.stamp_argument = Some(vec![StampOperation::Unknown]);
        }
        if escaped {
            value.forwarded = None;
            locals.insert(name.to_vec(), value);
        }
        escaped
    }

    fn invalidate_local_stamps(&self, locals: &mut BTreeMap<Vec<u8>, MessageArgument>) {
        // Copies, arrays and envelopes can share the same mutable stamp object.
        for local in locals.values_mut() {
            local.stamps = vec![StampOperation::Unknown];
            local.stamp_argument = Some(vec![StampOperation::Unknown]);
            local.stamp_slot = None;
        }
    }

    fn operation_arguments(
        &self,
        method: MethodIdentifier,
        args: &ArgumentList<'arena>,
    ) -> Option<OperationArguments<'arena>> {
        let signature = metadata_signature(
            &self.metadata().get_method_by_id(&method)?.parameters,
            self.version,
        )?;
        let (prefix, shape) = if signature.names.is_empty() && signature.variadic {
            CallShape::decompose(
                args,
                |expr| Some(ArgumentValue::Syntax(expr)),
                Some((self.version, self.types, |expr, ty: &TUnion| {
                    Some(ArgumentValue::Inferred(expr, ty.clone()))
                })),
            )
        } else {
            CallShape::known_arguments(args, self.version, self.types)?
        };
        if shape
            .arguments
            .iter()
            .any(|arg| matches!(arg, CallArgument::UnknownSpread))
            && !args
                .arguments
                .iter()
                .filter(|argument| argument.is_unpacked())
                .all(|argument| {
                    let operand = argument.value();
                    UnpackedArray::read(
                        operand,
                        self.version,
                        self.types,
                        &|_| Some(()),
                        &|_, _| Some(()),
                    )
                    .is_some_and(|array| !array.uncertain)
                        || self
                            .types
                            .get(operand)
                            .filter(|ty| !ty.possibly_undefined())
                            .and_then(TUnion::get_single_array)
                            .and_then(TArray::get_value_type)
                            .zip(
                                self.metadata()
                                    .get_method_by_id(&method)
                                    .and_then(|method| method.parameters.last())
                                    .and_then(|parameter| {
                                        parameter.get_type_declaration_metadata()
                                    }),
                            )
                            .is_some_and(|(ty, declaration)| {
                                union_comparator::can_expression_types_be_identical(
                                    self.metadata(),
                                    &ty,
                                    &declaration.type_union,
                                    false,
                                    true,
                                )
                            })
                })
        {
            return None;
        }
        let bound = shape.bind(&prefix, &signature)?;
        let variadic = if signature.names.is_empty() && signature.variadic {
            prefix
                .iter()
                .cloned()
                .chain(shape.arguments.iter().map(|argument| match argument {
                    CallArgument::Named(_, value) | CallArgument::Positional(value) => {
                        value.clone()
                    }
                    CallArgument::UnknownSpread => None,
                }))
                .collect()
        } else {
            Vec::new()
        };
        let retained = bound
            .explicit
            .iter()
            .copied()
            .chain(variadic.iter().map(Option::as_ref))
            .collect::<Vec<_>>();
        if !discarded_arguments_are_safe(args, &retained, self.types) {
            return None;
        }
        Some(OperationArguments {
            fixed: bound
                .explicit
                .into_iter()
                .map(|value| value.cloned())
                .collect(),
            variadic,
        })
    }

    fn operation<'expr>(
        &self,
        expression: &'expr Expression<'arena>,
    ) -> Option<(
        MethodIdentifier,
        Option<&'expr ArgumentList<'arena>>,
        Option<&'arena Expression<'arena>>,
    )> {
        let envelope = MESSENGER_ENVELOPE;
        let (_, names, metadata) = self.types.scope?;
        let is_envelope = |class: &Expression<'arena>| {
            matches!(class.unparenthesized(), Expression::Identifier(name)
                if names.resolve(name).is_some_and(|name| name.eq_ignore_ascii_case(envelope)))
        };
        let (selector, args, receiver) = match expression.unparenthesized() {
            Expression::Instantiation(new) if is_envelope(new.class) => {
                return Some((
                    MethodIdentifier::new(
                        metadata.get_class_like(envelope)?.name,
                        metadata.get_method(envelope, b"__construct")?.name,
                    ),
                    new.argument_list.as_ref(),
                    None,
                ));
            }
            Expression::Call(Call::StaticMethod(call)) if is_envelope(call.class) => {
                (&call.method, &call.argument_list, None)
            }
            Expression::Call(call) => {
                let (receiver, selector) = instance_call(call)?;
                (selector, call.get_argument_list(), Some(receiver))
            }
            _ => return None,
        };
        let ClassLikeMemberSelector::Identifier(selector) = selector else {
            return None;
        };
        let name = selector.value.to_ascii_lowercase();
        if !match receiver {
            None => name == b"wrap",
            Some(_) => matches!(
                name.as_slice(),
                b"with" | b"withoutall" | b"withoutstampsoftype"
            ),
        } {
            return None;
        }
        let references = self
            .methods
            .at(expression.unparenthesized().span().to_offset_tuple());
        let reference = references.first()?;
        if !references.iter().all(|candidate| {
            !candidate.magic
                && !candidate.uncertain
                && candidate.declaration.is_some()
                && candidate.method == reference.method
                && candidate
                    .method
                    .get_class_name()
                    .as_ref()
                    .eq_ignore_ascii_case(envelope)
        }) {
            return None;
        }
        Some((reference.method, Some(args), receiver))
    }
}

fn message_identity(metadata: &CodebaseMetadata, class: &[u8]) -> Identity {
    let name = metadata
        .get_class_like(class)
        .map_or(class, |metadata| metadata.original_name.as_ref());
    Identity::new(Kind::Message, String::from_utf8_lossy(name))
}

fn visit_arguments<'arena>(
    args: &ArgumentList<'arena>,
    mut visit: impl FnMut(&Expression<'arena>),
) {
    for argument in &args.arguments {
        if argument.is_unpacked() {
            visit_array_values(argument.value(), &mut visit);
        } else {
            visit(argument.value());
        }
    }
}

fn visit_method_inputs<'arena>(
    call: &Call<'arena>,
    mut visit: impl FnMut(&Expression<'arena>),
) -> bool {
    let (receiver, selector) = match call {
        Call::StaticMethod(call) => (call.class, &call.method),
        _ => match instance_call(call) {
            Some(call) => call,
            None => return false,
        },
    };
    visit(receiver);
    match selector {
        ClassLikeMemberSelector::Expression(selector) => visit(selector.expression),
        ClassLikeMemberSelector::Identifier(_)
        | ClassLikeMemberSelector::Variable(Variable::Direct(_)) => {}
        _ => return false,
    }
    visit_arguments(call.get_argument_list(), visit);
    true
}

impl MessengerOrigins {
    pub(super) fn dispatch_targets<'arena>(
        &self,
        site: Locator,
        args: &ArgumentList<'arena>,
        version: PHPVersion,
        (artifacts, names, metadata, methods): (
            &AnalysisArtifacts,
            &ResolvedNames<'arena>,
            &CodebaseMetadata,
            &MethodReferences<'_>,
        ),
        references: &[&MethodReference],
    ) -> Option<(Vec<Target>, bool, DispatchStamps)> {
        let declarations: BTreeSet<_> = references
            .iter()
            .filter(|reference| messenger_contract(metadata, reference))
            .map(|reference| reference.method)
            .collect();
        if declarations.is_empty() {
            return None;
        }
        let signatures = declarations.iter().map(|method| {
            metadata_signature(&metadata.get_method_by_id(method)?.parameters, version)
        });
        let (payload, stamps) = self.payload(
            site,
            args,
            version,
            ArgumentTypes {
                artifacts,
                scope: Some((b"", names, metadata)),
            },
            methods,
            signatures,
        );
        let targets: Vec<_> = payload
            .classes
            .into_iter()
            .map(|identity| Target {
                identity,
                resolution: Resolution::Possible,
                role: None,
                di_supported: false,
            })
            .collect();
        let partially_resolved = payload.uncertain && !targets.is_empty();
        Some((targets, partially_resolved, stamps))
    }

    fn payload<'arena>(
        &self,
        site: Locator,
        args: &ArgumentList<'arena>,
        version: PHPVersion,
        types: ArgumentTypes<'_, 'arena>,
        methods: &MethodReferences<'_>,
        signatures: impl IntoIterator<Item = Option<Signature>>,
    ) -> (MessageTargets, DispatchStamps) {
        let resolver = PayloadResolver {
            types,
            methods,
            version,
        };
        let empty = BTreeMap::new();
        let locals = self.locals_at_call.get(&site).unwrap_or(&empty);
        let mut result = MessageTargets::default();
        let signatures: Vec<_> = signatures.into_iter().collect();
        let stamps = signatures
            .iter()
            .map(|signature| {
                let operations = signature.as_ref().map_or_else(
                    || vec![StampOperation::Unknown],
                    |signature| resolver.dispatch_stamps(args, signature, locals),
                );
                stamps::evaluate(&operations, &[])
            })
            .reduce(|left, right| DispatchStamps {
                received: stamps::merge(left.received, right.received),
                transport_names: stamps::merge(left.transport_names, right.transport_names),
            })
            .unwrap_or_default();
        for argument in first_arguments(
            args,
            version,
            types.artifacts,
            signatures.iter().map(Option::as_ref),
        ) {
            result.extend(
                argument.map_or_else(MessageTargets::unresolved, |argument| {
                    resolver.argument(&argument, locals).targets(true)
                }),
            );
        }
        (result, stamps)
    }

    pub(super) fn record_call<'arena>(
        &mut self,
        location: &SourceLocation,
        call: &Call<'arena>,
        version: PHPVersion,
        (artifacts, names, metadata, methods): (
            &AnalysisArtifacts,
            &ResolvedNames<'arena>,
            &CodebaseMetadata,
            &MethodReferences<'_>,
        ),
        excluded_overrides: BTreeSet<Identity>,
    ) {
        if matches!(call, Call::Function(_)) {
            return;
        }
        let types = ArgumentTypes {
            artifacts,
            scope: Some((b"", names, metadata)),
        };
        let site = location.span_locator(call.span());
        let empty = BTreeMap::new();
        let locals = self.locals_at_call.get(&site).unwrap_or(&empty);
        let resolver = PayloadResolver {
            types,
            methods,
            version,
        };
        let arguments = call.get_argument_list();
        let effects = |expression: &Expression<'arena>| {
            let mut effects = ArgumentEffects::default();
            effects.walk_expression(expression, &mut { types });
            effects
        };
        let mut evaluated = Vec::new();
        if !visit_method_inputs(call, |value| {
            evaluated.push((value.span().end.offset, effects(value)));
        }) || evaluated.iter().any(|(_, effects)| effects.may_interrupt)
        {
            return;
        }
        let stamp_escape = arguments
            .arguments
            .iter()
            .any(|argument| resolver.stamp_inputs_may_escape(argument.value(), locals));
        let value = |expression: &Expression<'arena>, ty: &TUnion, syntax| {
            let inputs = effects(expression);
            if evaluated.iter().any(|(end, effects)| {
                *end <= expression.span().start.offset
                    && (effects.may_write || effects.may_run_user_code)
                    && (effects.dynamic || !effects.variables.is_disjoint(&inputs.variables))
            }) {
                return None;
            }
            let mut message = if syntax {
                resolver.expression(expression, locals)
            } else {
                resolver.typed(Some(ty), expression.span().to_offset_tuple())
            };
            let stamps = if stamp_escape {
                message.stamps = vec![StampOperation::Unknown];
                vec![StampOperation::Unknown]
            } else {
                resolver.stamp_argument(
                    &if syntax {
                        ArgumentValue::Syntax(expression)
                    } else {
                        ArgumentValue::Inferred(expression, ty.clone())
                    },
                    locals,
                    false,
                )
            };
            let argument = if syntax {
                ArgumentValue::Syntax(expression)
            } else {
                ArgumentValue::Inferred(expression, ty.clone())
            };
            Some(ObjectArgument {
                stamp_string: (!stamp_escape)
                    .then(|| argument.string(types.artifacts))
                    .flatten(),
                stamp_names: (!stamp_escape)
                    .then(|| resolver.transport_names(&argument))
                    .flatten(),
                value: message,
                stamp_argument: stamps,
                ty: ty.clone(),
            })
        };
        let (positional, shape) = CallShape::decompose(
            arguments,
            |expression| value(expression, types.get(expression)?, true),
            Some((
                version,
                types,
                |expression: &Expression<'arena>, ty: &TUnion| value(expression, ty, false),
            )),
        );
        if !shape.invalid
            && !shape
                .arguments
                .iter()
                .any(|argument| matches!(argument, CallArgument::UnknownSpread))
        {
            self.calls.insert(
                location.span_locator(call.span()),
                MessageArguments {
                    positional,
                    shape,
                    excluded_overrides,
                },
            );
        }
    }

    pub(super) fn record_method<'arena>(
        &mut self,
        identity: &Identity,
        method: &Method<'arena>,
        location: &SourceLocation,
        version: PHPVersion,
        (artifacts, names, metadata, methods): (
            &AnalysisArtifacts,
            &ResolvedNames<'arena>,
            &CodebaseMetadata,
            &MethodReferences<'_>,
        ),
    ) {
        let MethodBody::Concrete(body) = &method.body else {
            return;
        };
        let scope = identity
            .name
            .rsplit_once("::")
            .map(|(owner, _)| (owner.as_bytes(), names, metadata));
        let method_metadata =
            scope.and_then(|(owner, _, metadata)| metadata.get_method(owner, method.name.value));
        if !method_metadata.is_some_and(|method| !method.flags.has_yield()) {
            return;
        }
        let types = ArgumentTypes { artifacts, scope };
        let resolver = PayloadResolver {
            types,
            methods,
            version,
        };
        let mut bound = BTreeSet::new();
        let mut locals = BTreeMap::new();
        for (slot, parameter) in method.parameter_list.parameters.iter().enumerate() {
            let name = parameter.variable.name;
            bound.insert(name.to_vec());
            if let Some(slot) = parameter_slot(slot, parameter) {
                locals.insert(
                    name.to_vec(),
                    MessageArgument {
                        alternatives: Vec::new(),
                        uncertain: true,
                        forwarded: Some((slot, true)),
                        fixed: false,
                        unresolved_operation: false,
                        stamps: vec![StampOperation::EnvelopeSlot(slot)],
                        stamp_slot: Some(slot),
                        stamp_argument: None,
                    },
                );
            }
        }
        for statement in &body.statements {
            let assignment = assignment_statement(statement);
            let destination = assignment.and_then(|assignment| variable(assignment.lhs));
            if assignment.is_some()
                && !destination.is_some_and(|name| ordinary_local(name) && !bound.contains(name))
            {
                break;
            }
            let Some(value) = assignment
                .map(|assignment| assignment.rhs)
                .or_else(|| statement_value(statement))
            else {
                break;
            };
            let value = value.unparenthesized();
            if let Expression::Call(call) = value
                && resolver.operation(value).is_none()
            {
                let mut safe = true;
                if !visit_method_inputs(call, |expression| {
                    if let Some(effects) = preserved_effects(expression, &resolver, &locals) {
                        if effects.may_write || effects.may_run_user_code {
                            bound.extend(effects.variables);
                        }
                    } else {
                        safe = false;
                    }
                }) || !safe
                {
                    break;
                }
                self.locals_at_call
                    .insert(location.span_locator(call.span()), locals.clone());
                let Some((receiver, _)) = instance_call(call) else {
                    break;
                };
                let references = methods.at(call.span().to_offset_tuple());
                let messenger = references
                    .iter()
                    .filter(|reference| messenger_contract(metadata, reference));
                let candidates: Vec<_> = messenger
                    .filter_map(|reference| {
                        let signature = metadata_signature(
                            &metadata.get_method_by_id(&reference.method)?.parameters,
                            version,
                        )?;
                        let argument = first_arguments(
                            call.get_argument_list(),
                            version,
                            types.artifacts,
                            [Some(&signature)],
                        )
                        .into_iter()
                        .next()
                        .flatten()?;
                        Some((argument, signature))
                    })
                    .collect();
                if candidates.is_empty() {
                    break;
                }
                for (argument, signature) in candidates {
                    let origin = resolver.argument(&argument, &locals);
                    if origin.forwarded.is_none() && !origin.fixed {
                        continue;
                    }
                    let classes = origin.targets(true).classes;
                    self.wrappers
                        .entry(identity.name.to_ascii_lowercase())
                        .or_default()
                        .push(MessageWrapper {
                            method: identity.clone(),
                            dispatch: location.span_locator(call.span()),
                            stamps: resolver.dispatch_stamps(
                                call.get_argument_list(),
                                &signature,
                                &locals,
                            ),
                            forwarded: origin.forwarded,
                            classes,
                        });
                }
                let preserves = references.iter().all(|reference| {
                    !reference.magic
                        && !reference.uncertain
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
                });
                visit_arguments(call.get_argument_list(), |arg| {
                    resolver.invalidate_envelope(arg, &mut locals);
                });
                if !preserves || destination.is_some_and(|name| bound.contains(name)) {
                    break;
                }
            } else if let Expression::Instantiation(new) = value
                && resolver.operation(value).is_none()
            {
                let Some(effects) = preserved_effects(value, &resolver, &locals) else {
                    break;
                };
                if destination.is_some_and(|name| effects.variables.contains(name)) {
                    break;
                }
                bound.extend(effects.variables);
                let mut escaped = false;
                if let Some(args) = &new.argument_list {
                    visit_arguments(args, |arg| {
                        if !resolver.stock_stamp_construction(value)
                            && !safe_scalar_read(arg, types)
                        {
                            escaped |= resolver.invalidate_envelope(arg, &mut locals);
                        }
                    });
                }
                if !escaped && destination.is_none() {
                    break;
                }
                if let Some(destination) = destination {
                    let mut origin = resolver.expression(value, &locals);
                    origin.stamp_argument = Some(resolver.stamp_argument(
                        &ArgumentValue::Syntax(value),
                        &locals,
                        false,
                    ));
                    locals.insert(destination.to_vec(), origin);
                }
            } else if let Some(destination) = destination {
                let mut origin = resolver.expression(value, &locals);
                let array = matches!(value, Expression::Array(_) | Expression::LegacyArray(_));
                if origin.forwarded.is_some()
                    || origin.fixed
                    || origin.stamp_argument.is_some()
                    || array
                {
                    let Some(effects) = preserved_effects(value, &resolver, &locals) else {
                        break;
                    };
                    if effects.may_write || effects.may_run_user_code {
                        if effects.variables.contains(destination) {
                            break;
                        }
                        bound.extend(effects.variables);
                    }
                    if array {
                        origin.fixed = true;
                        origin.stamp_argument = Some(resolver.stamp_argument(
                            &ArgumentValue::Syntax(value),
                            &locals,
                            true,
                        ));
                    }
                    locals.insert(destination.to_vec(), origin);
                } else if !matches!(value, Expression::Literal(_))
                    && !constant_read_is_safe(value, types)
                {
                    break;
                }
            } else {
                break;
            }
            if let Some(destination) = destination {
                bound.insert(destination.to_vec());
            }
            if matches!(statement, Statement::Return(_)) {
                break;
            }
        }
    }

    pub(super) fn extend(
        &self,
        evidence: &mut Evidence,
        signatures: &BTreeMap<String, Signature>,
        metadata: &CodebaseMetadata,
    ) {
        let direct: BTreeMap<_, _> = evidence
            .occurrences
            .iter()
            .filter(|site| site.relation == Relation::DispatchesMessage)
            .map(|site| (&site.locator, site))
            .collect();
        let mut paths = BTreeMap::<_, BTreeSet<_>>::new();
        for call in evidence
            .occurrences
            .iter()
            .filter(|site| site.relation == Relation::Calls)
        {
            let Some(call_arguments) = self.calls.get(&call.locator) else {
                continue;
            };
            for target in call
                .targets
                .iter()
                .filter(|target| target.identity.kind == Kind::Method)
            {
                let key = target.identity.name.to_ascii_lowercase();
                let Some(wrappers) = self.wrappers.get(&key) else {
                    continue;
                };
                let signature = &signatures[&key];
                let Some(bound) = call_arguments
                    .shape
                    .bind(&call_arguments.positional, signature)
                else {
                    continue;
                };
                let Some((owner, name)) = target.identity.name.rsplit_once("::") else {
                    continue;
                };
                let Some(method) = metadata.get_method(owner.as_bytes(), name.as_bytes()) else {
                    continue;
                };
                if target.role == Some(Role::Candidate)
                    && call_arguments.excluded_overrides.contains(&target.identity)
                {
                    continue;
                }
                if rejects_entry(metadata, method, signature, &call_arguments.shape, &bound) {
                    continue;
                }
                for wrapper in wrappers {
                    let Some(inner) = direct.get(&wrapper.dispatch) else {
                        continue;
                    };
                    let messages = if let Some((slot, payload)) = wrapper.forwarded {
                        let Some(Some(argument)) = bound.explicit.get(slot) else {
                            continue;
                        };
                        let declaration = method
                            .parameters
                            .get(slot)
                            .and_then(|parameter| parameter.get_type_declaration_metadata());
                        let mut value = argument.value.clone();
                        value.alternatives.retain(|alternative| {
                            declaration.is_none_or(|declaration| {
                                union_comparator::is_contained_by(
                                    metadata,
                                    &alternative.actual_type,
                                    &declaration.type_union,
                                    false,
                                    false,
                                    false,
                                    &mut ComparisonResult::default(),
                                )
                            })
                        });
                        value.targets(payload).classes
                    } else {
                        inner
                            .targets
                            .iter()
                            .filter(|target| wrapper.classes.contains(&target.identity))
                            .map(|target| target.identity.clone())
                            .collect()
                    };
                    for message in messages {
                        paths
                            .entry((
                                call.locator.clone(),
                                call.source.clone(),
                                inner.details.bus.clone(),
                                message,
                            ))
                            .or_default()
                            .insert(DispatchPath {
                                sending: None,
                                wrapper: wrapper.method.clone(),
                                dispatch: wrapper.dispatch.clone(),
                                dispatcher: None,
                                stamps: stamps::evaluate(&wrapper.stamps, &bound.explicit),
                            });
                    }
                }
            }
        }
        let mut sites = BTreeMap::<_, Vec<_>>::new();
        for ((locator, source, bus, message), paths) in paths {
            sites
                .entry((locator, source, bus, paths))
                .or_default()
                .push(Target {
                    identity: message,
                    resolution: Resolution::Possible,
                    role: None,
                    di_supported: false,
                });
        }
        evidence.occurrences.extend(sites.into_iter().map(
            |((locator, source, bus, paths), targets)| Occurrence {
                relation: Relation::DispatchesMessage,
                targets,
                source,
                locator,
                producer: Producer::Php,
                details: Details {
                    bus,
                    dispatch_path: paths.into_iter().collect(),
                    ..Details::default()
                },
                call_arguments: Vec::new(),
            },
        ));
    }
}

fn rejects_entry(
    metadata: &CodebaseMetadata,
    method: &FunctionLikeMetadata,
    signature: &Signature,
    shape: &CallShape<ObjectArgument>,
    bound: &BoundArguments<'_, ObjectArgument>,
) -> bool {
    let variadic = method
        .parameters
        .last()
        .filter(|parameter| parameter.flags.is_variadic());
    let incompatible = |argument: &ObjectArgument, declaration: &TUnion| {
        incompatible_argument(metadata, &argument.ty, declaration)
    };
    bound.explicit.iter().enumerate().any(|(slot, argument)| {
        let declaration = method.parameters.get(slot).or(variadic)
            .and_then(|parameter| parameter.get_type_declaration_metadata());
        argument.zip(declaration).is_some_and(|(argument, declaration)| {
            incompatible(argument, &declaration.type_union)
        })
    }) || variadic
        .and_then(|parameter| parameter.get_type_declaration_metadata())
        .is_some_and(|declaration| {
            shape.arguments.iter().any(|argument| {
                matches!(argument, CallArgument::Named(name, Some(value))
                    if !signature.names.contains(name) && incompatible(value, &declaration.type_union))
            })
        })
}

fn incompatible_argument(
    metadata: &CodebaseMetadata,
    argument: &TUnion,
    parameter: &TUnion,
) -> bool {
    // A non-final object can have a subtype that satisfies an interface constraint.
    argument.types.iter().all(|ty| {
        matches!(ty, TAtomic::Object(TObject::Named(object))
            if metadata.get_class_like(object.name.as_ref()).is_some_and(|class| class.flags.is_final()))
    }) && !union_comparator::can_expression_types_be_identical(metadata, argument, parameter, false, true)
}

fn preserved_effects<'arena>(
    expression: &Expression<'arena>,
    resolver: &PayloadResolver<'_, 'arena>,
    locals: &BTreeMap<Vec<u8>, MessageArgument>,
) -> Option<ArgumentEffects> {
    let types = resolver.types;
    let mut effects = ArgumentEffects::default();
    effects.walk_expression(expression, &mut { types });
    if effects.may_interrupt || effects.may_convert_object_to_string {
        return None;
    }
    if !effects.may_write && !effects.may_run_user_code {
        return Some(effects);
    }
    if effects.dynamic {
        return None;
    }
    if effects
        .variables
        .iter()
        .all(|name| !locals.contains_key(name.as_slice()))
    {
        return Some(effects);
    }
    if let Some((method, args, receiver)) = resolver.operation(expression) {
        let signature = resolver.metadata().get_method_by_id(&method)?;
        if signature
            .parameters
            .iter()
            .any(|parameter| parameter.flags.is_by_reference())
        {
            return None;
        }
        if let Some(receiver) = receiver {
            preserved_effects(receiver, resolver, locals)?;
        }
        if let Some(args) = args {
            for argument in &args.arguments {
                preserved_effects(argument.value(), resolver, locals)?;
            }
        }
        return Some(effects);
    }
    if matches!(
        expression.unparenthesized(),
        Expression::Array(_) | Expression::LegacyArray(_)
    ) {
        let mut safe = true;
        visit_array_values(expression, &mut |value| {
            safe &= !resolver.stamp_inputs_may_escape(value, locals)
                && preserved_effects(value, resolver, locals).is_some();
        });
        return safe.then_some(effects);
    }
    // A known constructor can read a tracked local without taking it by reference.
    let Expression::Instantiation(new) = expression.unparenthesized() else {
        return None;
    };
    let Expression::Identifier(identifier) = new.class.unparenthesized() else {
        return None;
    };
    let (_, names, metadata) = types.scope?;
    let class = names
        .resolve(identifier)
        .filter(|class| metadata.get_class_like(class).is_some())?;
    let safe = metadata
        .get_method(class, b"__construct")
        .is_none_or(|constructor| {
            constructor
                .parameters
                .iter()
                .all(|parameter| !parameter.flags.is_by_reference())
        })
        && new.argument_list.as_ref().is_none_or(|args| {
            args.arguments
                .iter()
                .all(|argument| argument_value_is_safe(argument.value(), types))
        });
    safe.then_some(effects)
}

fn safe_scalar_read<'arena>(
    expression: &Expression<'arena>,
    types: ArgumentTypes<'_, 'arena>,
) -> bool {
    argument_value_is_safe(expression, types)
        && types.get(expression).is_some_and(|ty| {
            !ty.possibly_undefined()
                && (ty.is_string() || ty.is_int() || ty.is_float() || ty.is_bool() || ty.is_null())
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

fn first_arguments<'a, 'arena>(
    arguments: &ArgumentList<'arena>,
    version: PHPVersion,
    artifacts: &AnalysisArtifacts,
    signatures: impl IntoIterator<Item = Option<&'a Signature>>,
) -> Vec<Option<ArgumentValue<'arena>>> {
    let types = ArgumentTypes::new(artifacts);
    let Some((prefix, shape)) = CallShape::known_arguments(arguments, version, types) else {
        return vec![None];
    };
    signatures
        .into_iter()
        .map(|signature| {
            let bound = shape.bind(&prefix, signature?)?;
            if !discarded_arguments_are_safe(arguments, &bound.explicit, types) {
                return None;
            }
            bound.explicit.first()?.cloned()
        })
        .collect()
}
