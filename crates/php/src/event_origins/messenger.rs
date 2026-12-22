//! Build-local message dispatch paths through one PHP method.

use std::collections::{BTreeMap, BTreeSet};

use mago_analyzer::artifacts::editor::ExpressionClasses;
use mago_codex::{
    metadata::{CodebaseMetadata, function_like::FunctionLikeMetadata},
    ttype::{
        atomic::{TAtomic, object::TObject},
        comparator::{ComparisonResult, union_comparator},
        get_named_object,
        union::TUnion,
    },
};
use mago_php_version::PHPVersion;
use mago_span::HasSpan;
use mago_syntax::{cst::*, walker::MutWalker};
use symgraph_graph::*;

use super::{
    ArgumentEffects, ArgumentTypes, ArgumentValue, BoundArguments, CallArgument, CallShape,
    MethodSummary, Signature, constant_read_is_safe, first_arguments, visit_array_values,
};
use crate::{
    facts, locator,
    method_references::MethodReferences,
    syntax::{assignment_statement, instance_call, ordinary_local, statement_value, variable},
    value_origins::parameter_slot,
};

#[derive(Default)]
pub(super) struct MessengerOrigins {
    wrappers: BTreeMap<String, Vec<MessageWrapper>>,
    calls: BTreeMap<Locator, MessageArguments>,
}

struct MessageArguments {
    positional: Vec<Option<ObjectArgument>>,
    shape: CallShape<ObjectArgument>,
    excluded_overrides: BTreeSet<Identity>,
}

struct ObjectArgument {
    classes: ExpressionClasses,
    ty: TUnion,
}

struct MessageWrapper {
    method: Identity,
    dispatch: Locator,
    value: MessageValue,
    classes: BTreeSet<Identity>,
}

#[derive(Clone, Copy)]
enum MessageValue {
    Constructed,
    Forwarded(usize),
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
    for argument in &call.get_argument_list().arguments {
        if argument.is_unpacked() {
            visit_array_values(argument.value(), &mut visit);
        } else {
            visit(argument.value());
        }
    }
    true
}

impl MessengerOrigins {
    pub(super) fn record_call<'arena>(
        &mut self,
        path: &str,
        call: &Call<'arena>,
        version: PHPVersion,
        types: ArgumentTypes<'_, 'arena>,
        excluded_overrides: BTreeSet<Identity>,
    ) {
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
        let value = |expression: &Expression<'arena>, ty: &TUnion| {
            let inputs = effects(expression);
            if evaluated.iter().any(|(end, effects)| {
                *end <= expression.span().start.offset
                    && (effects.may_write || effects.may_run_user_code)
                    && (effects.dynamic || !effects.variables.is_disjoint(&inputs.variables))
            }) {
                return None;
            }
            Some(ObjectArgument {
                classes: ExpressionClasses::from_union(expression.span().to_offset_tuple(), ty)?,
                ty: ty.clone(),
            })
        };
        let (positional, shape) = CallShape::decompose(
            arguments,
            |expression| value(expression, types.get(expression)?),
            Some((version, types, value)),
        );
        if !shape.invalid
            && !shape
                .arguments
                .iter()
                .any(|argument| matches!(argument, CallArgument::UnknownSpread))
        {
            self.calls.insert(
                locator(path, call.span()),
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
        path: &str,
        version: PHPVersion,
        types: ArgumentTypes<'_, 'arena>,
        (metadata, methods): (&CodebaseMetadata, &MethodReferences<'_>),
    ) {
        let MethodBody::Concrete(body) = &method.body else {
            return;
        };
        let mut bound = BTreeSet::new();
        let mut locals = BTreeMap::new();
        for (slot, parameter) in method.parameter_list.parameters.iter().enumerate() {
            let name = parameter.variable.name;
            bound.insert(name.to_vec());
            if let Some(slot) = parameter_slot(slot, parameter) {
                locals.insert(name, MessageValue::Forwarded(slot));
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
            if let Expression::Call(call) = value {
                let Some((receiver, _)) = instance_call(call) else {
                    break;
                };
                let references = methods.at(call.span().to_offset_tuple());
                let messenger = references
                    .iter()
                    .filter(|reference| facts::messenger_contract(metadata, reference));
                let candidates = first_arguments(
                    call.get_argument_list(),
                    version,
                    types.artifacts,
                    messenger.map(|reference| {
                        facts::messenger_signature(metadata, &reference.method, version)
                    }),
                );
                if !candidates.iter().any(Option::is_some) {
                    break;
                }
                let mut safe = true;
                if !visit_method_inputs(call, |expression| {
                    if let Some(effects) = preserved_effects(expression, types, &locals) {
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
                for argument in candidates {
                    let Some(message) = argument.as_ref().and_then(ArgumentValue::expression)
                    else {
                        continue;
                    };
                    let Some(origin) = message_value(message, &locals) else {
                        continue;
                    };
                    let classes = argument
                        .and_then(|argument| argument.object_classes(types.artifacts))
                        .into_iter()
                        .flat_map(|classes| classes.classes.into_vec())
                        .filter_map(|class| facts::message_identity(metadata, class.as_ref()))
                        .collect();
                    self.wrappers
                        .entry(identity.name.to_ascii_lowercase())
                        .or_default()
                        .push(MessageWrapper {
                            method: identity.clone(),
                            dispatch: locator(path, call.span()),
                            value: origin,
                            classes,
                        });
                }
                let preserves = references.iter().all(|reference| {
                    !reference.magic
                        && !reference.uncertain
                        && std::iter::once(reference.method)
                            .chain(facts::method_overrides(metadata, reference, receiver))
                            .all(|method| {
                                metadata.get_method_by_id(&method).is_some_and(|method| {
                                    method
                                        .parameters
                                        .iter()
                                        .all(|parameter| !parameter.flags.is_by_reference())
                                })
                            })
                });
                if !preserves || destination.is_some_and(|name| bound.contains(name)) {
                    break;
                }
            } else if let Some(destination) = destination {
                if let Some(origin) = message_value(value, &locals) {
                    let Some(effects) = preserved_effects(value, types, &locals) else {
                        break;
                    };
                    if effects.may_write || effects.may_run_user_code {
                        if effects.variables.contains(destination) {
                            break;
                        }
                        bound.extend(effects.variables);
                    }
                    locals.insert(destination, origin);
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
        methods: &BTreeMap<String, MethodSummary>,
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
                let signature = &methods[&key].signature;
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
                    let messages = match wrapper.value {
                        MessageValue::Constructed => inner
                            .targets
                            .iter()
                            .filter(|target| wrapper.classes.contains(&target.identity))
                            .map(|target| target.identity.clone())
                            .collect(),
                        MessageValue::Forwarded(slot) => {
                            let Some(Some(argument)) = bound.explicit.get(slot) else {
                                continue;
                            };
                            argument
                                .classes
                                .classes
                                .iter()
                                .filter_map(|class| {
                                    let parameter = method.parameters.get(slot)?;
                                    if let Some(declaration) =
                                        parameter.get_type_declaration_metadata()
                                        && !union_comparator::is_contained_by(
                                            metadata,
                                            &get_named_object(*class, None),
                                            &declaration.type_union,
                                            false,
                                            false,
                                            false,
                                            &mut ComparisonResult::default(),
                                        )
                                    {
                                        return None;
                                    }
                                    facts::message_identity(metadata, class.as_ref())
                                })
                                .collect::<Vec<_>>()
                        }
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
                                wrapper: wrapper.method.clone(),
                                dispatch: wrapper.dispatch.clone(),
                                dispatcher: None,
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
    types: ArgumentTypes<'_, 'arena>,
    locals: &BTreeMap<&[u8], MessageValue>,
) -> Option<ArgumentEffects> {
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
                .all(|argument| super::argument_value_is_safe(argument.value(), types))
        });
    safe.then_some(effects)
}

fn message_value<'arena>(
    expression: &Expression<'arena>,
    locals: &BTreeMap<&'arena [u8], MessageValue>,
) -> Option<MessageValue> {
    if matches!(expression.unparenthesized(), Expression::Instantiation(_)) {
        Some(MessageValue::Constructed)
    } else {
        locals.get(variable(expression)?).copied()
    }
}
