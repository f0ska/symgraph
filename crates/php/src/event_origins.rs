//! Build-local summaries for event names computed from a wrapper's arguments.

use std::collections::{BTreeMap, BTreeSet};

use mago_analyzer::artifacts::AnalysisArtifacts;
use mago_codex::{
    metadata::CodebaseMetadata,
    ttype::{
        atomic::array::{TArray, key::ArrayKey},
        union::TUnion,
    },
};
use mago_names::ResolvedNames;
use mago_php_version::PHPVersion;
use mago_span::HasSpan;
use mago_syntax::{cst::*, walker::MutWalker};
use symgraph_graph::*;

use crate::{facts::dispatch_arguments, locator};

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
    signature: Signature,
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

struct KeyExpression {
    delimiter: String,
    parts: Vec<KeyPart>,
    requires_strings: bool,
}

enum KeyPart {
    Literal(String),
    Getter(String),
    Property(Vec<u8>),
}

struct Wrapper {
    name: Identity,
    dispatch: Locator,
    event_class: String,
    key_method: String,
    constructor_arguments: Vec<Option<StringBinding>>,
    constructor_shape: CallShape<StringBinding>,
}

#[derive(Default)]
struct Signature {
    names: Vec<Vec<u8>>,
    required: Vec<usize>,
    variadic: bool,
}

// Named values are build-local. The graph's callers filter still sees only the
// positional prefix, independent of which candidate method is being examined.
#[derive(Clone, Default)]
struct CallShape<T> {
    arguments: Vec<CallArgument<T>>,
    invalid: bool,
}

#[derive(Clone)]
enum CallArgument<T> {
    Positional(Option<T>),
    Named(Vec<u8>, Option<T>),
    UnknownSpread,
}

// An inferred array can provide strings at a wrapper call. It
// cannot identify which wrapper parameter supplied a constructor argument.
fn inferred_arguments(
    expression: &Expression<'_>,
    artifacts: &AnalysisArtifacts,
) -> Option<UnpackedArray<String>> {
    let ty = artifacts.get_expression_type(expression.unparenthesized())?;
    if ty.possibly_undefined() {
        return None;
    }
    if ty.is_empty_array() {
        return Some(UnpackedArray::default());
    }
    let string = |ty: &TUnion| {
        str::from_utf8(ty.get_single_literal_string_value()?)
            .ok()
            .map(str::to_owned)
    };
    let mut arguments = UnpackedArray::default();
    let array = ty.get_single_array()?;
    match array {
        TArray::List(list) => {
            let elements = list.known_elements.as_ref()?;
            // Mago records PHPDoc list shapes without a count. A sealed
            // shape has no additional elements beyond the declared entries.
            match list.known_count {
                Some(count) if count == elements.len() => {}
                None if array.is_sealed() => {}
                _ => return None,
            }
            for (position, (&index, (optional, value))) in elements.iter().enumerate() {
                if index != position || *optional || value.possibly_undefined() {
                    return None;
                }
                arguments.append(string(value))?;
            }
        }
        TArray::Keyed(array) if array.parameters.is_none() => {
            let items = array.known_items.as_ref()?;
            for (key, (optional, value)) in items.iter() {
                if *optional || value.possibly_undefined() {
                    return None;
                }
                match key {
                    ArrayKey::String(name) => {
                        arguments.insert_name(name.as_bytes().to_vec(), string(value))
                    }
                    // Mago's keyed map does not preserve PHP insertion order.
                    ArrayKey::Integer(_) if items.len() == 1 => arguments.append(string(value))?,
                    _ => return None,
                }
            }
        }
        _ => return None,
    }
    Some(arguments)
}

impl<T: Default> CallShape<T> {
    fn from_arguments<'arena>(
        arguments: &ArgumentList<'arena>,
        version: PHPVersion,
        artifacts: &AnalysisArtifacts,
        value: impl Fn(&Expression<'arena>) -> Option<T>,
        spread: impl Fn(&Expression<'arena>) -> Option<UnpackedArray<T>>,
    ) -> Self {
        let mut shape = Self::default();
        let mut explicit_name = false;
        let mut unpacked = false;
        for argument in &arguments.arguments {
            match argument {
                Argument::Named(argument) => {
                    explicit_name = true;
                    shape.invalid |=
                        version < PHPVersion::PHP80 || (unpacked && version < PHPVersion::PHP81);
                    shape.arguments.push(CallArgument::Named(
                        argument.name.value.to_vec(),
                        value(argument.value),
                    ));
                }
                Argument::Positional(argument) => {
                    shape.invalid |= explicit_name;
                    if argument.ellipsis.is_some() {
                        unpacked = true;
                        let Some(array) = UnpackedArray::read(
                            argument.value,
                            version,
                            artifacts,
                            &value,
                            &spread,
                        ) else {
                            shape.invalid = true;
                            return shape;
                        };
                        shape.unpack(array, version);
                    } else {
                        shape.invalid |= unpacked;
                    }
                }
            }
        }
        shape
    }

    fn unpack(&mut self, array: UnpackedArray<T>, version: PHPVersion) {
        if array.uncertain {
            self.arguments.push(CallArgument::UnknownSpread);
        }
        self.invalid |= !array.named.is_empty() && version < PHPVersion::PHP80;
        let known = |item| if array.uncertain { None } else { item };
        for item in array.positions {
            self.arguments.push(CallArgument::Positional(known(item)));
        }
        for (name, item) in array.named {
            self.arguments.push(CallArgument::Named(name, known(item)));
        }
    }

    fn bind<'a>(
        &'a self,
        positional: &'a [Option<T>],
        signature: &Signature,
    ) -> Option<Vec<Option<&'a T>>> {
        if self.invalid {
            return None;
        }
        let mut slots: Vec<_> = positional.iter().map(Option::as_ref).collect();
        let mut next = slots.len();
        let mut supplied = BTreeSet::new();
        let mut variadic_names = BTreeSet::new();
        let mut uncertain = false;
        for argument in &self.arguments {
            let (index, value) = match argument {
                CallArgument::UnknownSpread => {
                    uncertain = true;
                    continue;
                }
                CallArgument::Positional(value) => {
                    (next, if uncertain { None } else { value.as_ref() })
                }
                CallArgument::Named(name, value) => {
                    let Some(index) = signature.names.iter().position(|param| param == name) else {
                        if signature.variadic && variadic_names.insert(name) {
                            continue;
                        }
                        return None;
                    };
                    (index, value.as_ref())
                }
            };
            // A new spread appends after the highest fixed slot already bound.
            // Earlier gaps can still be supplied by name.
            if index < positional.len() || !supplied.insert(index) {
                return None;
            }
            next = next.max(index + 1);
            slots.resize(next, None);
            slots[index] = value;
        }
        // An unknown expression still supplies a required argument.
        if !uncertain
            && signature
                .required
                .iter()
                .any(|index| *index >= positional.len() && !supplied.contains(index))
        {
            return None;
        }
        Some(slots)
    }
}

// Literal and Mago-inferred arrays share PHP's merge rules. Integer keys
// are discarded when appending to a parent, while string keys overwrite.
#[derive(Default)]
struct UnpackedArray<T> {
    positions: Vec<Option<T>>,
    named: BTreeMap<Vec<u8>, Option<T>>,
    indices: BTreeMap<i64, usize>,
    max_index: Option<i64>,
    uncertain: bool,
    unknown_before_name: bool,
}

impl<T: Default> UnpackedArray<T> {
    fn read<'arena>(
        expression: &Expression<'arena>,
        version: PHPVersion,
        artifacts: &AnalysisArtifacts,
        value: &impl Fn(&Expression<'arena>) -> Option<T>,
        spread: &impl Fn(&Expression<'arena>) -> Option<Self>,
    ) -> Option<Self> {
        // Literal syntax preserves insertion order and overwritten expressions.
        // For other operands, the inferred shape determines what we can use.
        let elements = match expression.unparenthesized() {
            Expression::Array(array) => &array.elements,
            Expression::LegacyArray(array) => &array.elements,
            _ => {
                return Some(spread(expression).unwrap_or_else(|| Self {
                    uncertain: true,
                    ..Self::default()
                }));
            }
        };
        let mut array = Self::default();
        for element in elements {
            match element {
                ArrayElement::Value(item) => array.append(value(item.value))?,
                ArrayElement::KeyValue(pair) => {
                    if matches!(
                        pair.key.unparenthesized(),
                        Expression::Literal(Literal::Null(_))
                    ) {
                        array.insert_name(Vec::new(), value(pair.value));
                        continue;
                    }
                    let index = if let Some(key) = literal(pair.key) {
                        if let Ok(index) = key.parse::<i64>()
                            && index.to_string() == key
                        {
                            index
                        } else {
                            array.insert_name(key.into_bytes(), value(pair.value));
                            continue;
                        }
                    } else if let Some(index) = integer_key(pair.key) {
                        index
                    } else {
                        // Mago stores the expression type before PHP coerces array keys.
                        let Some(ty) = artifacts
                            .get_expression_type(pair.key.unparenthesized())
                            .filter(|ty| !ty.possibly_undefined())
                        else {
                            array.uncertain = true;
                            continue;
                        };
                        match ty.get_single_array_key() {
                            Some(ArrayKey::Integer(index)) => index,
                            Some(ArrayKey::String(name)) => {
                                array.insert_name(name.as_bytes().to_vec(), value(pair.value));
                                continue;
                            }
                            None if ty.is_null() => {
                                array.insert_name(Vec::new(), value(pair.value));
                                continue;
                            }
                            None if ty.is_true() => 1,
                            None if ty.is_false() => 0,
                            None if let Some(index) =
                                ty.get_single_literal_float_value().and_then(float_key) =>
                            {
                                index
                            }
                            _ => {
                                array.uncertain = true;
                                continue;
                            }
                        }
                    };
                    if let Some(&slot) = array.indices.get(&index) {
                        array.positions[slot] = value(pair.value);
                    } else {
                        if !array.named.is_empty() && !array.unknown_before_name {
                            return None;
                        }
                        array.indices.insert(index, array.positions.len());
                        array.positions.push(value(pair.value));
                        if index >= 0 || version >= PHPVersion::PHP83 {
                            array.max_index =
                                Some(array.max_index.map_or(index, |max| max.max(index)));
                        }
                    }
                }
                ArrayElement::Variadic(item) => {
                    if version < PHPVersion::PHP74 {
                        return None;
                    }
                    let nested = Self::read(item.value, version, artifacts, value, spread)?;
                    if !nested.named.is_empty() && version < PHPVersion::PHP81 {
                        return None;
                    }
                    for value in nested.positions {
                        array.append(value)?;
                    }
                    array.uncertain |= nested.unknown_before_name;
                    for (key, value) in nested.named {
                        array.insert_name(key, value);
                    }
                    array.uncertain |= nested.uncertain;
                }
                ArrayElement::Missing(_) => return None,
            }
        }
        Some(array)
    }

    fn insert_name(&mut self, key: Vec<u8>, value: Option<T>) {
        if self.named.is_empty() {
            self.unknown_before_name = self.uncertain;
        }
        self.named.insert(key, value);
    }

    fn append(&mut self, value: Option<T>) -> Option<()> {
        // An appended position after a name cannot be unpacked into a call.
        if !self.named.is_empty() {
            return None;
        }
        let next = self.max_index.unwrap_or(-1).checked_add(1)?;
        self.indices.insert(next, self.positions.len());
        self.positions.push(value);
        self.max_index = Some(next);
        Some(())
    }
}

fn float_key(value: f64) -> Option<i64> {
    (value.abs() < i64::MAX as f64).then_some(value as i64)
}

fn integer_key(expression: &Expression<'_>) -> Option<i64> {
    match expression.unparenthesized() {
        Expression::Literal(Literal::Integer(integer)) => i64::try_from(integer.value?).ok(),
        Expression::Literal(Literal::Float(float)) => float_key(float.value.0),
        Expression::Literal(Literal::True(_)) => Some(1),
        Expression::Literal(Literal::False(_)) => Some(0),
        Expression::UnaryPrefix(op) => match op.operator {
            UnaryPrefixOperator::Negation(_) => integer_key(op.operand)?.checked_neg(),
            UnaryPrefixOperator::Plus(_) => integer_key(op.operand),
            _ => None,
        },
        _ => None,
    }
}

// Effects run in source order, including expressions later overwritten.
fn visit_array_values<'arena>(
    value: &Expression<'arena>,
    visit: &mut impl FnMut(&Expression<'arena>),
) {
    let elements = match value.unparenthesized() {
        Expression::Array(array) => &array.elements,
        Expression::LegacyArray(array) => &array.elements,
        _ => return visit(value),
    };
    for element in elements {
        match element {
            ArrayElement::KeyValue(pair) => {
                visit(pair.key);
                visit(pair.value);
            }
            ArrayElement::Value(item) => visit(item.value),
            ArrayElement::Variadic(item) => visit_array_values(item.value, visit),
            ArrayElement::Missing(_) => {}
        }
    }
}

#[derive(Default)]
struct ArgumentEffects {
    variables: BTreeSet<Vec<u8>>,
    may_write: bool,
    dynamic: bool,
}

impl<'ast, 'arena> MutWalker<'ast, 'arena, ()> for ArgumentEffects {
    fn walk_in_expression(&mut self, expression: &'ast Expression<'arena>, _: &mut ()) {
        match expression {
            Expression::Variable(Variable::Direct(var)) => {
                self.variables.insert(var.name.to_vec());
            }
            Expression::Variable(_) | Expression::Construct(_) => self.dynamic = true,
            _ => {}
        }
        self.may_write |= match expression {
            Expression::UnaryPrefix(op) => matches!(
                op.operator,
                UnaryPrefixOperator::PreIncrement(_) | UnaryPrefixOperator::PreDecrement(_)
            ),
            Expression::Assignment(_)
            | Expression::UnaryPostfix(_)
            | Expression::Call(_)
            | Expression::Instantiation(_)
            | Expression::AnonymousClass(_)
            | Expression::Construct(_) => true,
            _ => false,
        };
    }
}

impl EventOrigins {
    pub(crate) fn new(version: PHPVersion) -> Self {
        Self {
            version,
            methods: BTreeMap::new(),
            wrappers: Vec::new(),
            non_positional_calls: BTreeMap::new(),
        }
    }

    pub(crate) fn record_call<'arena>(
        &mut self,
        path: &str,
        call: &Call<'arena>,
        artifacts: &AnalysisArtifacts,
        string_value: impl Fn(&Expression<'arena>) -> Option<String>,
    ) {
        let args = call.get_argument_list();
        if !matches!(call, Call::Function(_)) && positional(args).count() != args.arguments.len() {
            self.non_positional_calls.insert(
                locator(path, call.span()),
                CallShape::from_arguments(args, self.version, artifacts, string_value, |expr| {
                    inferred_arguments(expr, artifacts)
                }),
            );
        }
    }

    pub(crate) fn record_method(
        &mut self,
        identity: &Identity,
        method: &Method<'_>,
        artifacts: &AnalysisArtifacts,
        names: &ResolvedNames<'_>,
        metadata: &CodebaseMetadata,
        path: &str,
    ) {
        let MethodBody::Concrete(body) = &method.body else {
            return;
        };
        let parameters: Vec<_> = method.parameter_list.parameters.iter().collect();
        let position = |name: &[u8]| {
            parameters.iter().position(|param| {
                param.variable.name == name && param.ampersand.is_none() && param.ellipsis.is_none()
            })
        };

        let mut summary = MethodSummary {
            signature: Signature {
                names: parameters
                    .iter()
                    .take_while(|p| p.ellipsis.is_none())
                    .map(|p| {
                        p.variable
                            .name
                            .strip_prefix(b"$")
                            .unwrap_or(p.variable.name)
                            .to_vec()
                    })
                    .collect(),
                required: {
                    let mut required: Vec<_> = parameters
                        .iter()
                        .enumerate()
                        .filter(|(_, p)| p.default_value.is_none() && p.ellipsis.is_none())
                        .map(|(index, _)| index)
                        .collect();
                    // PHP 8.0 allows named calls to skip defaults before required parameters.
                    if self.version >= PHPVersion::PHP81
                        && let Some(&last) = required.last()
                    {
                        required = (0..=last).collect();
                    }
                    required
                },
                variadic: parameters.last().is_some_and(|p| p.ellipsis.is_some()),
            },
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
                summary.getter = property(value).map(|name| Getter {
                    property: name.to_vec(),
                    preserves_string: returns_string && string_field(metadata, class, name),
                });
                if returns_string {
                    summary.key = key_expression(value, class, names, metadata);
                }
            }
        }

        let constructor = identity
            .name
            .to_ascii_lowercase()
            .ends_with("::__construct");
        let mut assignments = BTreeMap::new();
        if constructor && self.version >= PHPVersion::PHP80 {
            // PHP initializes promoted properties before the constructor body.
            for (slot, parameter) in parameters.iter().enumerate() {
                if !parameter.is_promoted_property() {
                    continue;
                }
                let Some(name) = parameter.variable.name.strip_prefix(b"$") else {
                    continue;
                };
                let direct = !parameter.is_reference()
                    && !parameter.is_variadic()
                    && parameter.hint.as_ref().is_none_or(accepts_string)
                    && parameter.hooks.is_none()
                    && (self.version >= PHPVersion::PHP81
                        || !parameter.modifiers.iter().any(Modifier::is_readonly));
                assignments.insert(name.to_vec(), direct.then_some(slot));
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
                && let Some(assignment) = assignment(statement)
                && let Some(name) = property(assignment.lhs)
                && let Some(slot) = variable(assignment.rhs).and_then(position)
            {
                assignments
                    .entry(name.to_vec())
                    .and_modify(|prior| {
                        if *prior != Some(slot) {
                            *prior = None;
                        }
                    })
                    .or_insert(Some(slot));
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
            .filter_map(|(name, slot)| Some((name, string_binding(slot?))))
            .collect();
        self.methods
            .insert(identity.name.to_ascii_lowercase(), summary);

        let mut statements = body.statements.iter();
        let Some(assignment) = statements.next().and_then(assignment) else {
            return;
        };
        let Some(object) = variable(assignment.lhs) else {
            return;
        };
        let Expression::Instantiation(new) = assignment.rhs.unparenthesized() else {
            return;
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
        let Some(arguments) = &new.argument_list else {
            return;
        };
        // Only invalidate later reads of parameters that an earlier
        // argument could have written, regardless of named binding order.
        let mut writes = BTreeMap::new();
        let mut dynamic_write = None;
        let mut record_effects = |value: &Expression<'_>| {
            if variable(value).is_some() {
                return;
            }
            let mut effects = ArgumentEffects::default();
            effects.walk_expression(value, &mut ());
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
        for argument in &arguments.arguments {
            let value = match argument {
                Argument::Named(arg) => arg.value,
                Argument::Positional(arg) => arg.value,
            };
            visit_array_values(value, &mut record_effects);
        }
        let forwarded = |value: &Expression<'_>| {
            let name = variable(value)?;
            let offset = value.span().start.offset;
            if dynamic_write.is_some_and(|start| start < offset)
                || writes.get(name).is_some_and(|&start| start < offset)
            {
                return None;
            }
            position(name).map(string_binding)
        };
        let constructor_arguments: Vec<_> = positional(arguments).map(forwarded).collect();
        let constructor_shape =
            CallShape::from_arguments(arguments, self.version, artifacts, forwarded, |_| None);

        let mut dispatches = Vec::new();
        for statement in statements {
            let Some((call, key_method)) = wrapper_dispatch(statement, object) else {
                break;
            };
            // A call from outside the method's scope can resolve to __call instead.
            let event = class.original_name.as_bytes();
            let Some(visibility) = metadata.get_method_visibility(event, key_method.as_bytes())
            else {
                break;
            };
            if !visibility.is_public() {
                let Some((owner, _)) = identity.name.rsplit_once("::") else {
                    break;
                };
                let owner = owner.as_bytes();
                if !owner.eq_ignore_ascii_case(event)
                    && !(visibility.is_protected()
                        && (metadata.class_extends(owner, event)
                            || metadata.class_extends(event, owner)))
                {
                    break;
                }
            }
            dispatches.push(Wrapper {
                name: identity.clone(),
                dispatch: locator(path, call.span()),
                event_class: class
                    .original_name
                    .to_string()
                    .trim_start_matches('\\')
                    .to_ascii_lowercase(),
                key_method,
                constructor_arguments: constructor_arguments.clone(),
                constructor_shape: constructor_shape.clone(),
            });
        }
        if !dispatches.is_empty() {
            self.wrappers.push(dispatches);
        }
    }

    pub(crate) fn extend(self, evidence: &mut Evidence) {
        let dispatches: BTreeMap<_, _> = evidence
            .occurrences
            .iter()
            .filter(|occurrence| occurrence.relation == Relation::Dispatches)
            .map(|occurrence| (&occurrence.locator, occurrence))
            .collect();
        let mut by_method = BTreeMap::<String, Vec<_>>::new();
        let verified_prefixes = self.wrappers.iter().flat_map(|calls| {
            calls
                .iter()
                .take_while(|call| dispatches.contains_key(&call.dispatch))
        });
        for wrapper in verified_prefixes {
            let dispatch = dispatches[&wrapper.dispatch];
            if dispatch.targets.is_empty()
                && let Some(key) = self.bind_key(wrapper)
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
                let signature = &self.methods[&target.identity.name.to_ascii_lowercase()].signature;
                let shape = self
                    .non_positional_calls
                    .get(&call.locator)
                    .unwrap_or(&positional_only);
                let Some(arguments) = shape.bind(&call.call_arguments, signature) else {
                    continue;
                };
                for (wrapper, key, details) in wrappers {
                    let Some(parts) = key
                        .parts
                        .iter()
                        .map(|part| match part {
                            BoundPart::Literal(string) => Some(*string),
                            BoundPart::Slot(index) => arguments.get(*index)?.map(String::as_str),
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

    fn bind_key<'a>(&'a self, wrapper: &Wrapper) -> Option<BoundKey<'a>> {
        let class = &wrapper.event_class;
        let constructor = self.methods.get(&format!("{class}::__construct"))?;
        let arguments = wrapper
            .constructor_shape
            .bind(&wrapper.constructor_arguments, &constructor.signature)?;
        let key = self
            .methods
            .get(&format!("{class}::{}", wrapper.key_method))?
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
                let prop = match part {
                    KeyPart::Literal(value) => return Some(BoundPart::Literal(value)),
                    KeyPart::Property(name) => name,
                    KeyPart::Getter(method) => {
                        let getter = self
                            .methods
                            .get(&format!("{class}::{method}"))?
                            .getter
                            .as_ref()?;
                        if key.requires_strings && !getter.preserves_string {
                            return None;
                        }
                        &getter.property
                    }
                };
                if effects.dynamic_property || effects.properties.contains(prop) {
                    return None;
                }
                let binding = constructor.constructor_slots.get(prop)?;
                let forwarded = arguments.get(binding.slot)?.as_ref()?;
                if key.requires_strings
                    && (!binding.preserves_string || !forwarded.preserves_string)
                {
                    return None;
                }
                Some(BoundPart::Slot(forwarded.slot))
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

enum BoundPart<'a> {
    Literal(&'a str),
    Slot(usize),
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
        let (object, selector) = match call {
            Call::Method(call) => (call.object, &call.method),
            Call::NullSafeMethod(call) => (call.object, &call.method),
            _ => return,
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

fn variable<'arena>(expression: &Expression<'arena>) -> Option<&'arena [u8]> {
    match expression.unparenthesized() {
        Expression::Variable(Variable::Direct(variable)) => Some(variable.name),
        _ => None,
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

fn property<'arena>(expression: &Expression<'arena>) -> Option<&'arena [u8]> {
    let Expression::Access(Access::Property(prop)) = expression.unparenthesized() else {
        return None;
    };
    let ClassLikeMemberSelector::Identifier(name) = prop.property else {
        return None;
    };
    (variable(prop.object) == Some(b"$this")).then_some(name.value)
}

fn assignment<'arena>(statement: &Statement<'arena>) -> Option<&'arena Assignment<'arena>> {
    let Statement::Expression(statement) = statement else {
        return None;
    };
    let Expression::Assignment(assignment) = statement.expression.unparenthesized() else {
        return None;
    };
    assignment.operator.is_assign().then_some(assignment)
}

fn positional<'a, 'arena>(
    arguments: &'a ArgumentList<'arena>,
) -> impl Iterator<Item = &'arena Expression<'arena>> + 'a {
    arguments
        .arguments
        .iter()
        .map_while(|argument| match argument {
            Argument::Positional(argument) if argument.ellipsis.is_none() => Some(argument.value),
            _ => None,
        })
}

fn method_name(selector: &ClassLikeMemberSelector<'_>) -> Option<String> {
    let ClassLikeMemberSelector::Identifier(name) = selector else {
        return None;
    };
    Some(str::from_utf8(name.value).ok()?.to_ascii_lowercase())
}

fn wrapper_dispatch<'arena>(
    statement: &Statement<'arena>,
    object: &[u8],
) -> Option<(&'arena MethodCall<'arena>, String)> {
    let Statement::Expression(statement) = statement else {
        return None;
    };
    let Expression::Call(Call::Method(call)) = statement.expression.unparenthesized() else {
        return None;
    };
    let (event, name, unpacked) = dispatch_arguments(&call.argument_list);
    if unpacked || variable(event?)? != object {
        return None;
    }
    let Expression::Call(Call::Method(name)) = name?.unparenthesized() else {
        return None;
    };
    if variable(name.object)? != object || !name.argument_list.arguments.is_empty() {
        return None;
    }
    Some((call, method_name(&name.method)?))
}

fn literal(expression: &Expression<'_>) -> Option<String> {
    let Expression::Literal(Literal::String(string)) = expression.unparenthesized() else {
        return None;
    };
    Some(str::from_utf8(string.value?).ok()?.to_owned())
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

fn key_part(expression: &Expression<'_>) -> Option<KeyPart> {
    if let Some(text) = literal(expression) {
        return Some(KeyPart::Literal(text));
    }
    if let Some(name) = property(expression) {
        return Some(KeyPart::Property(name.to_vec()));
    }
    let Expression::Call(Call::Method(call)) = expression.unparenthesized() else {
        return None;
    };
    if variable(call.object)? != b"$this" || !call.argument_list.arguments.is_empty() {
        return None;
    }
    Some(KeyPart::Getter(method_name(&call.method)?))
}

fn sprintf_parts(arguments: &ArgumentList<'_>) -> Option<Vec<KeyPart>> {
    let mut args = positional(arguments);
    let format = literal(args.next()?)?;
    let values = args.collect::<Vec<_>>();
    if values.len() + 1 != arguments.arguments.len() {
        return None;
    }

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
        parts.push(key_part(values.get(index)?)?);
        used[index] = true;
    }
    if !rest.is_empty() {
        parts.push(KeyPart::Literal(rest.to_owned()));
    }
    // PHP evaluates unused arguments too. Even a property read can throw.
    if values
        .iter()
        .zip(used)
        .any(|(value, used)| !used && literal(value).is_none())
    {
        return None;
    }
    Some(parts)
}

fn key_expression(
    expression: &Expression<'_>,
    class: &[u8],
    names: &ResolvedNames<'_>,
    metadata: &CodebaseMetadata,
) -> Option<KeyExpression> {
    let mut delimiter = String::new();
    let mut parts = Vec::new();
    let mut requires_strings = true;
    if let Expression::Call(Call::Function(call)) = expression.unparenthesized() {
        let Expression::Identifier(identifier) = call.function.unparenthesized() else {
            return None;
        };
        let function = crate::facts::function_candidates(names, identifier)
            .find_map(|name| metadata.get_function(name))?;
        let name = function.original_name.as_ref();
        if name.eq_ignore_ascii_case(b"sprintf") {
            parts = sprintf_parts(&call.argument_list)?;
        } else {
            let implode = name.eq_ignore_ascii_case(b"implode");
            if !implode && !name.eq_ignore_ascii_case(b"join") {
                return None;
            }
            let mut arguments = positional(&call.argument_list);
            match call.argument_list.arguments.len() {
                1 => {}
                2 => delimiter = literal(arguments.next()?)?,
                _ => return None,
            }
            let elements = match arguments.next()?.unparenthesized() {
                Expression::Array(array) => &array.elements,
                Expression::LegacyArray(array) => &array.elements,
                _ => return None,
            };
            for element in elements {
                let ArrayElement::Value(element) = element else {
                    return None;
                };
                parts.push(key_part(element.value)?);
            }
            // Preserve the original two-argument implode path for getter-only keys.
            requires_strings = !implode
                || call.argument_list.arguments.len() != 2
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
                            StringPart::Expression(expr) => key_part(expr)?,
                            StringPart::BracedExpression(expr) => key_part(expr.expression)?,
                        });
                    }
                }
                other => parts.push(key_part(other)?),
            }
        }
        if parts.iter().all(|part| matches!(part, KeyPart::Literal(_))) {
            return None;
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
        // Accessing a different field during construction can change the key.
        let fields = &metadata.get_class_like(class)?.declaring_property_ids;
        if fields.keys().any(|name| {
            metadata
                .get_declaring_property(class, name.as_bytes())
                .is_none_or(|field| !field.hooks.is_empty())
        }) || [b"__get", b"__set"]
            .iter()
            .any(|method| metadata.method_exists(class, *method))
        {
            return None;
        }
    }
    Some(KeyExpression {
        delimiter,
        parts,
        requires_strings,
    })
}
