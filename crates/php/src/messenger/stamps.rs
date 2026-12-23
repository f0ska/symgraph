use super::*;

const RECEIVED: &[u8] = b"Symfony\\Component\\Messenger\\Stamp\\ReceivedStamp";
const TRANSPORT_NAMES: &[u8] = b"Symfony\\Component\\Messenger\\Stamp\\TransportNamesStamp";

#[derive(Clone, Debug)]
pub(super) enum StampOperation {
    Unknown,
    EnvelopeSlot(usize),
    ArgumentSlot(usize),
    ConstructorSlot {
        slot: usize,
        received: bool,
    },
    Append(DispatchStamps),
    Remove {
        received: bool,
        transport_names: bool,
    },
    UnknownRemoval,
}

pub(super) type StampOperations = Vec<StampOperation>;

pub(super) fn evaluate(
    operations: &[StampOperation],
    arguments: &[Option<&ObjectArgument>],
) -> DispatchStamps {
    let mut result = DispatchStamps::default();
    for operation in operations {
        match operation {
            StampOperation::Unknown => {
                unknown_addition(&mut result.received);
                unknown_addition(&mut result.transport_names);
            }
            StampOperation::EnvelopeSlot(slot) | StampOperation::ArgumentSlot(slot) => {
                let value = arguments.get(*slot).and_then(|value| *value);
                let additions = value.map(|value| match operation {
                    StampOperation::EnvelopeSlot(_) => &value.value.stamps,
                    _ => &value.stamp_argument,
                });
                let evidence = evaluate(
                    additions.map_or(&[StampOperation::Unknown], Vec::as_slice),
                    &[],
                );
                append(&mut result.received, &evidence.received);
                append(&mut result.transport_names, &evidence.transport_names);
            }
            StampOperation::ConstructorSlot { slot, received } => {
                let argument = arguments.get(*slot).and_then(|value| *value);
                if *received {
                    result.received =
                        StampEvidence::Present(argument.and_then(|arg| arg.stamp_string.clone()));
                } else {
                    result.transport_names =
                        StampEvidence::Present(argument.and_then(|arg| arg.stamp_names.clone()));
                }
            }
            StampOperation::Append(stamps) => {
                append(&mut result.received, &stamps.received);
                append(&mut result.transport_names, &stamps.transport_names);
            }
            StampOperation::Remove {
                received,
                transport_names,
            } => {
                if *received {
                    result.received = StampEvidence::Absent;
                }
                if *transport_names {
                    result.transport_names = StampEvidence::Absent;
                }
            }
            StampOperation::UnknownRemoval => {
                if result.received != StampEvidence::Absent {
                    result.received = StampEvidence::Possible;
                }
                if result.transport_names != StampEvidence::Absent {
                    result.transport_names = StampEvidence::Possible;
                }
            }
        }
    }
    result
}

fn append<T: std::clone::Clone>(current: &mut StampEvidence<T>, next: &StampEvidence<T>) {
    match next {
        StampEvidence::Absent => {}
        StampEvidence::Possible => unknown_addition(current),
        StampEvidence::Present(_) => *current = next.clone(),
    }
}

fn unknown_addition<T>(stamp: &mut StampEvidence<T>) {
    *stamp = if matches!(stamp, StampEvidence::Present(_)) {
        StampEvidence::Present(None)
    } else {
        StampEvidence::Possible
    };
}

pub(super) fn merge<T: Eq>(left: StampEvidence<T>, right: StampEvidence<T>) -> StampEvidence<T> {
    if left == right {
        return left;
    }
    if matches!(left, StampEvidence::Present(_)) && matches!(right, StampEvidence::Present(_)) {
        StampEvidence::Present(None)
    } else {
        StampEvidence::Possible
    }
}

impl<'a, 'arena> PayloadResolver<'a, 'arena> {
    // A user constructor can call a public stamp constructor again through
    // a tracked alias. Do not carry exact local values across that evaluation.
    pub(super) fn stamp_inputs_may_escape(
        &self,
        expression: &Expression<'arena>,
        locals: &BTreeMap<Vec<u8>, MessageArgument>,
    ) -> bool {
        if let Some((_, args, receiver)) = self.operation(expression) {
            return receiver.is_some_and(|value| self.stamp_inputs_may_escape(value, locals))
                || args.is_some_and(|args| arguments_may_escape(args, self, locals));
        }
        if self.stock_stamp_construction(expression) {
            return false;
        }
        if let Some((class, args)) = self.constructor(expression)
            && self.constructor_reads_by_value(class)
            && args.is_none_or(|args| {
                args.arguments.iter().all(|argument| {
                    !argument.is_unpacked() && safe_scalar_read(argument.value(), self.types)
                })
            })
        {
            return false;
        }
        if matches!(
            expression.unparenthesized(),
            Expression::Array(_) | Expression::LegacyArray(_)
        ) {
            let mut escaped = false;
            visit_array_values(expression, &mut |value| {
                escaped |= self.stamp_inputs_may_escape(value, locals)
            });
            return escaped;
        }
        let mut effects = ArgumentEffects::default();
        effects.walk_expression(expression, &mut { self.types });
        (effects.may_write || effects.may_run_user_code)
            && (effects.dynamic
                || effects
                    .variables
                    .iter()
                    .any(|name| locals.contains_key(name)))
    }

    fn constructor<'expr>(
        &self,
        expression: &'expr Expression<'arena>,
    ) -> Option<(&'arena [u8], Option<&'expr ArgumentList<'arena>>)> {
        let Expression::Instantiation(new) = expression.unparenthesized() else {
            return None;
        };
        let Expression::Identifier(identifier) = new.class.unparenthesized() else {
            return None;
        };
        let (_, names, metadata) = self.types.scope?;
        let class = names.resolve(identifier)?;
        metadata.get_class_like(class)?;
        Some((class, new.argument_list.as_ref()))
    }

    fn constructor_reads_by_value(&self, class: &[u8]) -> bool {
        self.metadata()
            .get_method(class, b"__construct")
            .is_none_or(|constructor| {
                constructor
                    .parameters
                    .iter()
                    .all(|parameter| !parameter.flags.is_by_reference())
            })
    }

    pub(super) fn stock_stamp_construction(&self, expression: &Expression<'arena>) -> bool {
        self.constructor(expression).is_some_and(|(class, args)| {
            (class.eq_ignore_ascii_case(RECEIVED) || class.eq_ignore_ascii_case(TRANSPORT_NAMES))
                && self.constructor_reads_by_value(class)
                && args.is_none_or(|args| {
                    args.arguments.iter().all(|argument| {
                        let value = argument.value();
                        !argument.is_unpacked()
                            && (safe_scalar_read(value, self.types)
                                || (class.eq_ignore_ascii_case(TRANSPORT_NAMES)
                                    && argument_value_is_safe(value, self.types)
                                    && self.types.get(value).is_some_and(|ty| {
                                        !ty.possibly_undefined() && ty.get_single_array().is_some()
                                    })))
                    })
                })
        })
    }

    pub(super) fn stamp_argument(
        &self,
        argument: &ArgumentValue<'arena>,
        locals: &BTreeMap<Vec<u8>, MessageArgument>,
        array: bool,
    ) -> StampOperations {
        if let Some(local) = argument
            .expression()
            .and_then(variable)
            .and_then(|name| locals.get(name))
        {
            if let Some(slot) = local.stamp_slot {
                return vec![StampOperation::ArgumentSlot(slot)];
            }
            if let Some(value) = &local.stamp_argument {
                return value.clone();
            }
        }
        if array
            || argument
                .ty(self.types.artifacts)
                .is_some_and(|ty| ty.get_single_array().is_some())
        {
            let entries = match argument {
                ArgumentValue::Syntax(expression) => UnpackedArray::read(
                    expression,
                    self.version,
                    self.types,
                    &|value| {
                        Some(self.stamp_argument(&ArgumentValue::Syntax(value), locals, false))
                    },
                    &|value, ty| {
                        Some(self.stamp_argument(
                            &ArgumentValue::Inferred(value, ty.clone()),
                            locals,
                            false,
                        ))
                    },
                ),
                ArgumentValue::Inferred(_, ty) => {
                    UnpackedArray::from_type(Some(ty), |_| Some(vec![StampOperation::Unknown]))
                }
            };
            return entries
                .filter(|array| array.ordered && !array.uncertain)
                .map(|array| {
                    array
                        .entries
                        .into_iter()
                        .flat_map(|(_, ops)| ops.unwrap_or_else(|| vec![StampOperation::Unknown]))
                        .collect()
                })
                .unwrap_or_else(|| vec![StampOperation::Unknown]);
        }
        if let Some(Expression::Instantiation(new)) =
            argument.expression().map(Expression::unparenthesized)
            && let Expression::Identifier(identifier) = new.class.unparenthesized()
            && let Some(class) = self
                .types
                .scope
                .and_then(|(_, names, _)| names.resolve(identifier))
        {
            let received = class.eq_ignore_ascii_case(RECEIVED);
            if !received && !class.eq_ignore_ascii_case(TRANSPORT_NAMES) {
                return Vec::new();
            }
            let value = self
                .metadata()
                .get_method(class, b"__construct")
                .and_then(|constructor| metadata_signature(&constructor.parameters, self.version))
                .and_then(|signature| {
                    let args = new.argument_list.as_ref()?;
                    let (prefix, shape) =
                        CallShape::known_arguments(args, self.version, self.types)?;
                    let bound = shape.bind(&prefix, &signature)?;
                    discarded_arguments_are_safe(args, &bound.explicit, self.types)
                        .then(|| bound.explicit.first().copied().flatten().cloned())
                        .flatten()
                });
            if let Some(slot) = value
                .as_ref()
                .and_then(ArgumentValue::expression)
                .and_then(variable)
                .and_then(|name| locals.get(name))
                .and_then(|local| local.stamp_slot)
            {
                return vec![StampOperation::ConstructorSlot { slot, received }];
            }
            let mut stamps = DispatchStamps::default();
            if received {
                stamps.received = StampEvidence::Present(
                    value.and_then(|value| value.string(self.types.artifacts)),
                );
            } else {
                stamps.transport_names =
                    StampEvidence::Present(value.and_then(|value| self.transport_names(&value)));
            }
            return vec![StampOperation::Append(stamps)];
        }
        let argument_type = argument.ty(self.types.artifacts);
        let Some(classes) = argument_type
            .and_then(|ty| argument.classes_from_union(ty))
            .filter(|classes| !classes.uncertain)
        else {
            return vec![StampOperation::Unknown];
        };
        let stock = |class: &[u8]| {
            if classes
                .classes
                .iter()
                .all(|name| name.as_ref().eq_ignore_ascii_case(class))
            {
                StampEvidence::Present(None)
            } else if classes.classes.iter().any(|name| {
                name.as_ref().eq_ignore_ascii_case(class)
                    || self.metadata().class_implements(class, name.as_ref())
                    || self.metadata().class_extends(class, name.as_ref())
            }) {
                StampEvidence::Possible
            } else {
                StampEvidence::Absent
            }
        };
        let received = stock(RECEIVED);
        let transport_names = match stock(TRANSPORT_NAMES) {
            StampEvidence::Present(_) => StampEvidence::Present(None),
            StampEvidence::Possible => StampEvidence::Possible,
            StampEvidence::Absent => StampEvidence::Absent,
        };
        vec![StampOperation::Append(DispatchStamps {
            received,
            transport_names,
        })]
    }

    pub(super) fn transport_names(&self, value: &ArgumentValue<'arena>) -> Option<Vec<String>> {
        if let Some(name) = value.string(self.types.artifacts) {
            return Some(vec![name]);
        }
        let array = match value {
            ArgumentValue::Syntax(expression) => UnpackedArray::read(
                expression,
                self.version,
                self.types,
                &|value| ArgumentValue::Syntax(value).string(self.types.artifacts),
                &|_, ty| crate::arguments::exact_string(ty),
            ),
            ArgumentValue::Inferred(_, ty) => {
                UnpackedArray::from_type(Some(ty), crate::arguments::exact_string)
            }
        }?;
        (array.ordered && !array.uncertain)
            .then(|| array.entries.into_iter().map(|(_, value)| value).collect())
            .flatten()
    }

    pub(super) fn stamp_removal(
        &self,
        method: MethodIdentifier,
        value: Option<&ArgumentValue<'arena>>,
    ) -> StampOperation {
        let Some(name) = value.and_then(|value| value.string(self.types.artifacts)) else {
            return StampOperation::UnknownRemoval;
        };
        let name = name.as_bytes();
        let matches = |class: &[u8]| {
            class == name
                || (method.get_method_name().as_ref() == b"withoutstampsoftype"
                    && (self.metadata().class_implements(class, name)
                        || self.metadata().class_extends(class, name)))
        };
        StampOperation::Remove {
            received: matches(RECEIVED),
            transport_names: matches(TRANSPORT_NAMES),
        }
    }

    pub(super) fn dispatch_stamps(
        &self,
        args: &ArgumentList<'arena>,
        signature: &Signature,
        locals: &BTreeMap<Vec<u8>, MessageArgument>,
    ) -> StampOperations {
        if arguments_may_escape(args, self, locals) {
            return vec![StampOperation::Unknown];
        }
        let Some((prefix, shape)) = CallShape::known_arguments(args, self.version, self.types)
        else {
            return vec![StampOperation::Unknown];
        };
        let Some(bound) = shape.bind(&prefix, signature) else {
            return vec![StampOperation::Unknown];
        };
        let mut stamps = bound
            .explicit
            .first()
            .and_then(|value| *value)
            .map(|argument| self.argument(argument, locals).stamps)
            .unwrap_or_else(|| vec![StampOperation::Unknown]);
        if let Some(Some(argument)) = bound.explicit.get(1) {
            stamps.extend(self.stamp_argument(argument, locals, true));
        }
        stamps
    }
}

fn arguments_may_escape<'arena>(
    args: &ArgumentList<'arena>,
    resolver: &PayloadResolver<'_, 'arena>,
    locals: &BTreeMap<Vec<u8>, MessageArgument>,
) -> bool {
    args.arguments
        .iter()
        .any(|argument| resolver.stamp_inputs_may_escape(argument.value(), locals))
}
