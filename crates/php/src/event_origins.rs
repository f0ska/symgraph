//! Build-local wrapper origins and PHP argument binding.

mod messenger;

use messenger::MessengerOrigins;

use std::collections::{BTreeMap, BTreeSet};

use mago_analyzer::artifacts::{
    AnalysisArtifacts,
    editor::{EditorFileData, ExpressionClasses},
};
use mago_codex::{
    metadata::CodebaseMetadata,
    ttype::{
        atomic::array::{TArray, key::ArrayKey},
        union::TUnion,
    },
};
use mago_names::ResolvedNames;
use mago_php_version::{PHPVersion, feature::Feature};
use mago_span::HasSpan;
use mago_syntax::{
    cst::*,
    walker::{MutWalker, walk_arrow_function_mut, walk_closure_mut},
};
use symgraph_graph::*;

use crate::{
    locator,
    method_references::MethodReferences,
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
    messenger: MessengerOrigins,
    non_positional_calls: BTreeMap<Locator, CallShape<String>>,
}

#[derive(Default)]
struct MethodSummary {
    getter: Option<Getter>,
    key: Option<KeyExpression>,
    constructor_slots: BTreeMap<Vec<u8>, StringBinding>,
    effects: PropertyEffects,
    signature: Signature,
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

struct Wrapper {
    name: Identity,
    dispatch: Locator,
    event_class: String,
    key_method: String,
    saved_key_method: Option<String>,
    constructor_arguments: Vec<Option<ConstructorValue>>,
    constructor_shape: CallShape<ConstructorValue>,
}

#[derive(Default)]
pub(super) struct Signature {
    pub(super) names: Vec<Vec<u8>>,
    pub(super) required: Vec<usize>,
    pub(super) variadic: bool,
}

// Named values are build-local. The graph's callers filter still sees only the
// positional prefix, independent of which candidate method is being examined.
#[derive(Clone)]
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

struct BoundArguments<'a, T> {
    explicit: Vec<Option<&'a T>>,
    supplied: BTreeSet<usize>,
    prefix_len: usize,
    uncertain: bool,
}

impl<'a, T> BoundArguments<'a, T> {
    fn definitely_omitted(&self, index: usize) -> bool {
        !self.uncertain && index >= self.prefix_len && !self.supplied.contains(&index)
    }
}

fn exact_string(ty: &TUnion) -> Option<String> {
    if ty.possibly_undefined() {
        return None;
    }
    let class = ty.get_single_class_string_value();
    let bytes = ty
        .get_single_literal_string_value()
        .or_else(|| class.as_ref().map(AsRef::as_ref))?;
    str::from_utf8(bytes).ok().map(str::to_owned)
}

#[derive(Clone, Copy)]
struct ArgumentTypes<'a, 'arena> {
    artifacts: &'a AnalysisArtifacts,
    scope: Option<(&'a [u8], &'a ResolvedNames<'arena>, &'a CodebaseMetadata)>,
}

impl<'a, 'arena> ArgumentTypes<'a, 'arena> {
    fn new(artifacts: &'a AnalysisArtifacts) -> Self {
        Self {
            artifacts,
            scope: None,
        }
    }

    fn get(self, expression: &Expression<'arena>) -> Option<&'a TUnion> {
        let expression = expression.unparenthesized();
        self.artifacts
            .get_expression_type(expression)
            .or_else(|| self.constant_type(expression))
    }

    fn constant_type(self, expression: &Expression<'arena>) -> Option<&'a TUnion> {
        let (owner, names, metadata) = self.scope?;
        let Expression::Access(Access::ClassConstant(access)) = expression.unparenthesized() else {
            return None;
        };
        let ClassLikeConstantSelector::Identifier(constant) = &access.constant else {
            return None;
        };
        let class = match access.class.unparenthesized() {
            Expression::Self_(_) => owner,
            Expression::Identifier(identifier) => names.resolve(identifier)?,
            _ => return None,
        };
        let constant = metadata.get_class_constant(class, constant.value)?;
        if !class.eq_ignore_ascii_case(owner) && !constant.visibility.is_public() {
            return None;
        }
        constant.inferred_type.as_ref()
    }

    fn key_string(self, expression: &Expression<'arena>) -> Option<String> {
        literal(expression).or_else(|| {
            if constant_read_is_safe(expression, self) {
                exact_string(self.get(expression)?)
            } else {
                None
            }
        })
    }
}

#[derive(Clone)]
pub(super) enum ArgumentValue<'arena> {
    Syntax(&'arena Expression<'arena>),
    Inferred(&'arena Expression<'arena>, TUnion),
}

impl<'arena> ArgumentValue<'arena> {
    fn expression(&self) -> Option<&'arena Expression<'arena>> {
        match self {
            Self::Syntax(expression) => Some(expression),
            Self::Inferred(..) => None,
        }
    }

    fn source(&self) -> &'arena Expression<'arena> {
        match self {
            Self::Syntax(expression) | Self::Inferred(expression, _) => expression,
        }
    }

    fn ty<'a>(&'a self, artifacts: &'a AnalysisArtifacts) -> Option<&'a TUnion> {
        match self {
            Self::Syntax(expression) => artifacts
                .get_expression_type(*expression)
                .or_else(|| artifacts.get_expression_type(expression.unparenthesized())),
            Self::Inferred(_, ty) => Some(ty),
        }
        .filter(|ty| !ty.possibly_undefined())
    }

    pub(super) fn string(&self, artifacts: &AnalysisArtifacts) -> Option<String> {
        self.ty(artifacts)
            .and_then(exact_string)
            .or_else(|| literal(self.expression()?))
    }

    pub(super) fn is_null(&self, artifacts: &AnalysisArtifacts) -> bool {
        self.ty(artifacts).is_some_and(TUnion::is_null)
            || self.expression().is_some_and(|expression| {
                matches!(
                    expression.unparenthesized(),
                    Expression::Literal(Literal::Null(_))
                )
            })
    }

    pub(super) fn event_classes(&self, editor: &EditorFileData) -> Vec<String> {
        match self {
            Self::Syntax(expression) => editor
                .expression_classes
                .iter()
                .filter(|row| {
                    row.span == expression.span().to_offset_tuple()
                        || row.span == expression.unparenthesized().span().to_offset_tuple()
                })
                .flat_map(|row| row.classes.iter().map(ToString::to_string))
                .collect(),
            Self::Inferred(_, ty) => self
                .classes_from_union(ty)
                .into_iter()
                .flat_map(|row| row.classes.into_vec())
                .map(|class| class.to_string())
                .collect(),
        }
    }

    fn classes_from_union(&self, ty: &TUnion) -> Option<ExpressionClasses> {
        ExpressionClasses::from_union(self.source().span().to_offset_tuple(), ty)
    }

    fn key_string(&self, types: ArgumentTypes<'_, 'arena>) -> Option<String> {
        match self {
            Self::Syntax(expression) => types.key_string(expression),
            Self::Inferred(_, ty) => exact_string(ty),
        }
    }
}

impl<T> Default for CallShape<T> {
    fn default() -> Self {
        Self {
            arguments: Vec::new(),
            invalid: false,
        }
    }
}

impl<T> CallShape<T> {
    fn decompose<'ast, 'arena>(
        arguments: &'ast ArgumentList<'arena>,
        value: impl Fn(&'arena Expression<'arena>) -> Option<T>,
        tail: Option<(
            PHPVersion,
            ArgumentTypes<'_, 'arena>,
            impl Fn(&'arena Expression<'arena>, &TUnion) -> Option<T>,
        )>,
    ) -> (Vec<Option<T>>, Self) {
        let mut arguments = arguments.arguments.iter().peekable();
        let mut positional = Vec::new();
        while let Some(argument) =
            arguments.next_if(|argument| argument.is_positional() && !argument.is_unpacked())
        {
            positional.push(value(argument.value()));
        }
        let shape = match tail {
            Some((version, types, spread)) => {
                Self::from_tail(arguments, version, types, value, spread)
            }
            None => Self::default(),
        };
        (positional, shape)
    }

    fn from_tail<'ast, 'arena: 'ast>(
        arguments: impl Iterator<Item = &'ast Argument<'arena>>,
        version: PHPVersion,
        types: ArgumentTypes<'_, 'arena>,
        value: impl Fn(&'arena Expression<'arena>) -> Option<T>,
        spread: impl Fn(&'arena Expression<'arena>, &TUnion) -> Option<T>,
    ) -> Self {
        let mut shape = Self::default();
        let mut explicit_name = false;
        let mut unpacked = false;
        for argument in arguments {
            match argument {
                Argument::Named(argument) => {
                    explicit_name = true;
                    shape.invalid |= !version.is_supported(Feature::NamedArguments)
                        || (unpacked && version < PHPVersion::PHP81);
                    shape.arguments.push(CallArgument::Named(
                        argument.name.value.to_vec(),
                        value(argument.value),
                    ));
                }
                Argument::Positional(_) => {
                    shape.invalid |= explicit_name;
                    if argument.is_unpacked() {
                        unpacked = true;
                        let Some(array) =
                            UnpackedArray::read(argument.value(), version, types, &value, &spread)
                        else {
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
        let mut named = false;
        for (key, item) in array.entries {
            let value = if array.uncertain { None } else { item };
            match key {
                ArrayKey::Integer(_) => {
                    self.invalid |= named && !array.unknown_before_name;
                    self.arguments.push(CallArgument::Positional(value));
                }
                ArrayKey::String(name) => {
                    named = true;
                    self.invalid |= !version.is_supported(Feature::NamedArguments);
                    self.arguments
                        .push(CallArgument::Named(name.as_bytes().to_vec(), value));
                }
                ArrayKey::ClassLikeConstant { .. } => unreachable!("unresolved array key"),
            }
        }
    }

    fn bind<'a>(
        &'a self,
        positional: &'a [Option<T>],
        signature: &Signature,
    ) -> Option<BoundArguments<'a, T>> {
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
        Some(BoundArguments {
            explicit: slots,
            supplied,
            prefix_len: positional.len(),
            uncertain,
        })
    }
}

impl<'arena> CallShape<ArgumentValue<'arena>> {
    fn known_arguments(
        arguments: &ArgumentList<'arena>,
        version: PHPVersion,
        types: ArgumentTypes<'_, 'arena>,
    ) -> Option<(Vec<Option<ArgumentValue<'arena>>>, Self)> {
        let (prefix, shape) = Self::decompose(
            arguments,
            |expr| Some(ArgumentValue::Syntax(expr)),
            Some((version, types, |expr, ty: &TUnion| {
                Some(ArgumentValue::Inferred(expr, ty.clone()))
            })),
        );
        (!shape.invalid
            && !shape
                .arguments
                .iter()
                .any(|argument| matches!(argument, CallArgument::UnknownSpread)))
        .then_some((prefix, shape))
    }
}

pub(super) fn first_arguments<'arena>(
    arguments: &ArgumentList<'arena>,
    version: PHPVersion,
    artifacts: &AnalysisArtifacts,
    signatures: impl IntoIterator<Item = Option<Signature>>,
) -> Vec<Option<ArgumentValue<'arena>>> {
    let types = ArgumentTypes::new(artifacts);
    let Some((prefix, shape)) = CallShape::known_arguments(arguments, version, types) else {
        return vec![None];
    };
    signatures
        .into_iter()
        .map(|signature| {
            let bound = shape.bind(&prefix, &signature?)?;
            if !discarded_arguments_are_safe(arguments, &bound.explicit, types) {
                return None;
            }
            bound.explicit.first()?.cloned()
        })
        .collect()
}

pub(super) type DispatchArguments<'arena> =
    (Option<ArgumentValue<'arena>>, Option<ArgumentValue<'arena>>);

pub(super) struct DispatchSignature {
    pub(super) names: Vec<Vec<u8>>,
    pub(super) event_optional: bool,
    pub(super) name_defaults_to_null: bool,
}

pub(super) fn dispatch_arguments<'arena>(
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

// Literal and Mago-inferred arrays share PHP's merge rules. Integer keys
// are discarded when appending to a parent, while string keys overwrite.
struct UnpackedArray<T> {
    entries: Vec<(ArrayKey, Option<T>)>,
    indices: BTreeMap<ArrayKey, usize>,
    ordered: bool,
    has_names: bool,
    max_index: Option<i64>,
    uncertain: bool,
    unknown_before_name: bool,
}

impl<T> Default for UnpackedArray<T> {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
            indices: BTreeMap::new(),
            ordered: true,
            has_names: false,
            max_index: None,
            uncertain: false,
            unknown_before_name: false,
        }
    }
}

impl<T> UnpackedArray<T> {
    fn read<'arena>(
        expression: &'arena Expression<'arena>,
        version: PHPVersion,
        types: ArgumentTypes<'_, 'arena>,
        value: &impl Fn(&'arena Expression<'arena>) -> Option<T>,
        spread: &impl Fn(&'arena Expression<'arena>, &TUnion) -> Option<T>,
    ) -> Option<Self> {
        // Literal syntax preserves insertion order and overwritten expressions.
        // For other operands, the inferred shape determines what we can use.
        let elements = match expression.unparenthesized() {
            Expression::Array(array) => &array.elements,
            Expression::LegacyArray(array) => &array.elements,
            _ => {
                return Some(
                    Self::from_type(types.get(expression), |ty| spread(expression, ty))
                        .unwrap_or_else(|| Self {
                            uncertain: true,
                            ..Self::default()
                        }),
                );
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
                        array.insert(ArrayKey::String("".into()), value(pair.value));
                        continue;
                    }
                    let index = if let Some(key) = literal(pair.key) {
                        if let ArrayKey::Integer(index) = ArrayKey::from_string(key.as_str().into())
                        {
                            index
                        } else {
                            array.insert(ArrayKey::String(key.as_str().into()), value(pair.value));
                            continue;
                        }
                    } else if let Some(index) = integer_key(pair.key) {
                        index
                    } else {
                        // Mago stores the expression type before PHP coerces array keys.
                        let Some(ty) = types.get(pair.key).filter(|ty| !ty.possibly_undefined())
                        else {
                            array.uncertain = true;
                            continue;
                        };
                        match ty.get_single_array_key() {
                            Some(ArrayKey::Integer(index)) => index,
                            Some(ArrayKey::String(name)) => {
                                array.insert(ArrayKey::String(name), value(pair.value));
                                continue;
                            }
                            None if ty.is_null() => {
                                array.insert(ArrayKey::String("".into()), value(pair.value));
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
                    array.insert(ArrayKey::Integer(index), value(pair.value));
                    if index >= 0 || version >= PHPVersion::PHP83 {
                        array.max_index = Some(array.max_index.map_or(index, |max| max.max(index)));
                    }
                }
                ArrayElement::Variadic(item) => {
                    if version < PHPVersion::PHP74 {
                        return None;
                    }
                    let nested = Self::read(item.value, version, types, value, spread)?;
                    if nested.has_names
                        && !version.is_supported(Feature::ArrayUnpackingWithStringKeys)
                    {
                        return None;
                    }
                    let previous_count = array.entries.len();
                    array.uncertain |= nested.unknown_before_name;
                    for (key, value) in nested.entries {
                        match key {
                            ArrayKey::Integer(_) => array.append(value)?,
                            ArrayKey::String(_) => array.insert(key, value),
                            ArrayKey::ClassLikeConstant { .. } => {
                                unreachable!("unresolved array key")
                            }
                        }
                    }
                    array.ordered &= nested.ordered || array.entries.len() - previous_count <= 1;
                    array.uncertain |= nested.uncertain;
                }
                ArrayElement::Missing(_) => return None,
            }
        }
        Some(array)
    }

    fn from_type(ty: Option<&TUnion>, value: impl Fn(&TUnion) -> Option<T>) -> Option<Self> {
        let ty = ty.filter(|ty| !ty.possibly_undefined())?;
        let mut arguments = Self::default();
        if ty.is_empty_array() {
            return Some(arguments);
        }
        let array = ty.get_single_array()?;
        match array {
            TArray::List(list) => {
                if let Some(elements) = &list.known_elements {
                    match list.known_count {
                        Some(count) if count == elements.len() => {}
                        None if array.is_sealed() => {}
                        _ => return None,
                    }
                    for (position, (&index, (optional, ty))) in elements.iter().enumerate() {
                        if index != position || *optional || ty.possibly_undefined() {
                            return None;
                        }
                        arguments.append(value(ty))?;
                    }
                } else {
                    // Counts can come from PHPDoc. Bound expansion before allocating slots.
                    const MAX_INFERRED_LIST_COUNT: usize = 1024;
                    let count = list
                        .known_count
                        .filter(|&count| count <= MAX_INFERRED_LIST_COUNT)?;
                    let ty = list.get_element_type();
                    for _ in 0..count {
                        arguments.append(value(ty))?;
                    }
                }
            }
            TArray::Keyed(array) if array.parameters.is_none() => {
                let items = array.known_items.as_ref()?;
                arguments.ordered = items.len() <= 1;
                for (key, (optional, ty)) in items.iter() {
                    if *optional || ty.possibly_undefined() {
                        return None;
                    }
                    match key {
                        ArrayKey::String(_) => arguments.insert(*key, value(ty)),
                        ArrayKey::Integer(_) if items.len() == 1 => arguments.append(value(ty))?,
                        _ => return None,
                    }
                }
            }
            _ => return None,
        }
        Some(arguments)
    }

    fn insert(&mut self, key: ArrayKey, value: Option<T>) {
        if let Some(&index) = self.indices.get(&key) {
            self.entries[index].1 = value;
        } else {
            if matches!(key, ArrayKey::String(_)) && !self.has_names {
                self.has_names = true;
                self.unknown_before_name = self.uncertain;
            }
            self.indices.insert(key, self.entries.len());
            self.entries.push((key, value));
        }
    }

    fn append(&mut self, value: Option<T>) -> Option<()> {
        let next = self.max_index.unwrap_or(-1).checked_add(1)?;
        self.insert(ArrayKey::Integer(next), value);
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
    may_run_user_code: bool,
    may_convert_object_to_string: bool,
    may_interrupt: bool,
    dynamic: bool,
}

impl<'ast, 'arena> MutWalker<'ast, 'arena, ArgumentTypes<'_, 'arena>> for ArgumentEffects {
    // Creating a callable does not execute its body. Preserve the other
    // conservative effect evidence when a callee could use the callable.
    fn walk_arrow_function(
        &mut self,
        function: &'ast ArrowFunction<'arena>,
        types: &mut ArgumentTypes<'_, 'arena>,
    ) {
        let may_interrupt = self.may_interrupt;
        walk_arrow_function_mut(self, function, types);
        self.may_interrupt = may_interrupt;
    }

    fn walk_closure(
        &mut self,
        closure: &'ast Closure<'arena>,
        types: &mut ArgumentTypes<'_, 'arena>,
    ) {
        let may_interrupt = self.may_interrupt;
        walk_closure_mut(self, closure, types);
        self.may_interrupt = may_interrupt;
    }

    fn walk_conditional(
        &mut self,
        conditional: &'ast Conditional<'arena>,
        types: &mut ArgumentTypes<'_, 'arena>,
    ) {
        self.walk_expression(conditional.condition, types);
        let condition = conditional.condition.unparenthesized();
        let ty = types
            .get(condition)
            .filter(|ty| !ty.possibly_undefined() && !ty.is_never());
        let falsy = matches!(condition, Expression::Literal(Literal::False(_)))
            || ty.is_some_and(TUnion::is_always_falsy);
        let truthy = matches!(condition, Expression::Literal(Literal::True(_)))
            || ty.is_some_and(TUnion::is_always_truthy);
        if !falsy && let Some(then) = conditional.then {
            self.walk_expression(then, types);
        }
        if !truthy {
            self.walk_expression(conditional.r#else, types);
        }
    }

    fn walk_in_expression(
        &mut self,
        expression: &'ast Expression<'arena>,
        types: &mut ArgumentTypes<'_, 'arena>,
    ) {
        match expression {
            Expression::Variable(Variable::Direct(var)) => {
                self.variables.insert(var.name.to_vec());
            }
            Expression::Variable(_) | Expression::Construct(_) => self.dynamic = true,
            _ => {}
        }
        self.may_run_user_code |= matches!(
            expression,
            Expression::Access(
                Access::Property(_) | Access::NullSafeProperty(_) | Access::StaticProperty(_)
            ) | Expression::ArrayAccess(_)
                | Expression::Clone(_)
                | Expression::Pipe(_)
        );
        let is_literal = |expression: &Expression<'_>| {
            matches!(expression.unparenthesized(), Expression::Literal(_))
        };
        self.may_convert_object_to_string |= match expression {
            Expression::UnaryPrefix(op) => {
                matches!(op.operator, UnaryPrefixOperator::StringCast(..))
                    && !is_literal(op.operand)
            }
            Expression::Binary(op) => {
                matches!(op.operator, BinaryOperator::StringConcat(_))
                    && !(is_literal(op.lhs) && is_literal(op.rhs))
            }
            Expression::CompositeString(string) => {
                let parts = match string {
                    CompositeString::Document(string) => &string.parts,
                    CompositeString::Interpolated(string) => &string.parts,
                    CompositeString::ShellExecute(string) => &string.parts,
                };
                parts
                    .iter()
                    .any(|part| !matches!(part, StringPart::Literal(_)))
            }
            _ => false,
        };
        self.may_interrupt |= matches!(expression, Expression::Throw(_) | Expression::Yield(_))
            || types.get(expression).is_some_and(TUnion::is_never);
        if let Expression::Binary(binary) = expression
            && matches!(
                binary.operator,
                BinaryOperator::Division(_) | BinaryOperator::Modulo(_)
            )
        {
            self.may_interrupt |= types.get(binary.rhs).is_some_and(|ty| {
                ty.get_single_literal_int_value() == Some(0)
                    || ty.get_single_literal_float_value() == Some(0.0)
            });
        }
        if let Expression::Call(Call::Function(call)) = expression
            && let Expression::Identifier(function) = call.function.unparenthesized()
            && let Some((_, names, metadata)) = types.scope
        {
            self.dynamic |= crate::facts::function_candidates(names, function)
                .find_map(|name| metadata.get_function(name))
                .is_some_and(|function| {
                    function
                        .original_name
                        .as_ref()
                        .eq_ignore_ascii_case(b"extract")
                });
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
    pub(super) fn version(&self) -> PHPVersion {
        self.version
    }

    pub(crate) fn new(version: PHPVersion) -> Self {
        Self {
            version,
            methods: BTreeMap::new(),
            wrappers: Vec::new(),
            messenger: MessengerOrigins::default(),
            non_positional_calls: BTreeMap::new(),
        }
    }

    pub(super) fn messenger_payload<'arena>(
        &self,
        path: &str,
        span: mago_span::Span,
        args: &ArgumentList<'arena>,
        (artifacts, names, metadata, methods): (
            &AnalysisArtifacts,
            &ResolvedNames<'arena>,
            &CodebaseMetadata,
            &MethodReferences<'_>,
        ),
        signatures: impl IntoIterator<Item = Option<Signature>>,
    ) -> messenger::MessageTargets {
        self.messenger.payload(
            locator(path, span),
            args,
            self.version,
            ArgumentTypes {
                artifacts,
                scope: Some((b"", names, metadata)),
            },
            methods,
            signatures,
        )
    }

    pub(crate) fn record_call<'arena>(
        &mut self,
        path: &str,
        call: &Call<'arena>,
        artifacts: &AnalysisArtifacts,
        (names, metadata, methods, excluded_overrides): (
            &ResolvedNames<'arena>,
            &CodebaseMetadata,
            &MethodReferences<'_>,
            BTreeSet<Identity>,
        ),
        string_value: impl Fn(&Expression<'arena>) -> Option<String>,
    ) -> Vec<Option<String>> {
        if !matches!(call, Call::Function(_)) {
            self.messenger.record_call(
                path,
                call,
                self.version,
                ArgumentTypes {
                    artifacts,
                    scope: Some((b"", names, metadata)),
                },
                methods,
                excluded_overrides,
            );
        }
        let (positional, shape) = CallShape::decompose(
            call.get_argument_list(),
            string_value,
            (!matches!(call, Call::Function(_))).then_some((
                self.version,
                ArgumentTypes::new(artifacts),
                |_: &Expression<'arena>, ty: &TUnion| exact_string(ty),
            )),
        );
        if shape.invalid || !shape.arguments.is_empty() {
            self.non_positional_calls
                .insert(locator(path, call.span()), shape);
        }
        positional
    }

    pub(crate) fn record_method(
        &mut self,
        identity: &Identity,
        method: &Method<'_>,
        artifacts: &AnalysisArtifacts,
        names: &ResolvedNames<'_>,
        (metadata, methods): (&CodebaseMetadata, &MethodReferences<'_>),
        path: &str,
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
        if method_metadata.is_some_and(|method| !method.flags.has_yield()) {
            self.messenger.record_method(
                identity,
                method,
                path,
                self.version,
                types,
                (metadata, methods),
            );
        }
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
            signature: Signature {
                names: parameters
                    .iter()
                    .take_while(|p| !p.is_variadic())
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
                        .filter(|(_, p)| p.default_value.is_none() && !p.is_variadic())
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
                variadic: parameters.last().is_some_and(|p| p.is_variadic()),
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
            || (bound.contains(object)
                && (dynamic_write.is_some()
                    || writes.contains_key(object)
                    || constructor_locals.contains(object)))
        {
            return;
        }
        bound.insert(object);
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
            position(name)
                .map(string_binding)
                .map(ConstructorValue::Forwarded)
                .or_else(|| locals.get(name).cloned().flatten())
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
                !bound.contains(name)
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
                bound.insert(local);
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
                dispatch: locator(path, call.span()),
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
                bound.insert(local);
                tracked.results.insert(local);
            }
        }
        if !dispatches.is_empty() {
            self.wrappers.push(dispatches);
        }
    }

    pub(crate) fn extend(self, evidence: &mut Evidence, metadata: &CodebaseMetadata) {
        self.messenger.extend(evidence, &self.methods, metadata);
        let dispatches: BTreeMap<_, _> = evidence
            .occurrences
            .iter()
            .filter(|occurrence| occurrence.relation == Relation::Dispatches)
            .map(|occurrence| (&occurrence.locator, occurrence))
            .collect();
        let mut by_method = BTreeMap::<String, Vec<_>>::new();
        let verified_prefixes = self.wrappers.iter().flat_map(|calls| {
            calls.iter().take_while(|call| {
                dispatches.contains_key(&call.dispatch)
                    && call
                        .saved_key_method
                        .as_ref()
                        .is_none_or(|method| self.bind_key(call, method).is_some())
            })
        });
        for wrapper in verified_prefixes {
            let dispatch = dispatches[&wrapper.dispatch];
            if dispatch.targets.is_empty()
                && let Some(key) = self.bind_key(wrapper, &wrapper.key_method)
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
                let method = &self.methods[&target.identity.name.to_ascii_lowercase()];
                let shape = self
                    .non_positional_calls
                    .get(&call.locator)
                    .unwrap_or(&positional_only);
                let Some(arguments) = shape.bind(&call.call_arguments, &method.signature) else {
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

    fn bind_key<'a>(&'a self, wrapper: &'a Wrapper, key_method: &str) -> Option<BoundKey<'a>> {
        let class = &wrapper.event_class;
        let constructor = self.methods.get(&format!("{class}::__construct"))?;
        let arguments = wrapper
            .constructor_shape
            .bind(&wrapper.constructor_arguments, &constructor.signature)?;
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
        crate::facts::dispatch_signature(metadata, references, receiver, version)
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
                        .chain(crate::facts::method_overrides(
                            metadata, reference, receiver,
                        ))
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

fn empty_arguments<'arena>(
    arguments: &ArgumentList<'arena>,
    version: PHPVersion,
    types: ArgumentTypes<'_, 'arena>,
) -> bool {
    CallShape::known_arguments(arguments, version, types).is_some_and(|(prefix, shape)| {
        prefix.is_empty()
            && shape.arguments.is_empty()
            && discarded_arguments_are_safe(arguments, &[], types)
    })
}

fn argument_value_is_safe<'arena>(
    expression: &Expression<'arena>,
    types: ArgumentTypes<'_, 'arena>,
) -> bool {
    let expression = expression.unparenthesized();
    let defined = |expression| {
        types
            .get(expression)
            .is_some_and(|ty| !ty.possibly_undefined() && !ty.is_never())
    };
    match expression {
        Expression::Literal(_) => true,
        Expression::Variable(Variable::Direct(_)) => defined(expression),
        Expression::Binary(binary) if binary.operator.is_concatenation() => {
            literal(binary.lhs).is_some() && literal(binary.rhs).is_some()
        }
        Expression::ArrayAccess(access) => {
            defined(expression)
                && types
                    .get(access.array)
                    .is_some_and(|ty| ty.get_single_array().is_some())
                && (literal(access.index).is_some()
                    || integer_key(access.index).is_some()
                    || (types.get(access.index).is_some_and(|ty| {
                        !ty.possibly_undefined() && ty.get_single_array_key().is_some()
                    }) && argument_value_is_safe(access.index, types)))
                && argument_value_is_safe(access.array, types)
        }
        Expression::Conditional(conditional) => {
            argument_value_is_safe(conditional.condition, types)
                && conditional
                    .then
                    .is_none_or(|value| argument_value_is_safe(value, types))
                && argument_value_is_safe(conditional.r#else, types)
        }
        Expression::Binary(binary)
            if matches!(binary.operator, BinaryOperator::NullCoalesce(_)) =>
        {
            argument_value_is_safe(binary.lhs, types) && argument_value_is_safe(binary.rhs, types)
        }
        Expression::Match(matched) => {
            if !argument_value_is_safe(matched.expression, types) {
                return false;
            }
            let mut has_true = false;
            let mut has_false = false;
            let mut has_default = false;
            for arm in &matched.arms {
                if !argument_value_is_safe(arm.expression(), types) {
                    return false;
                }
                match arm {
                    MatchArm::Default(_) => has_default = true,
                    MatchArm::Expression(arm) => {
                        for condition in &arm.conditions {
                            if !argument_value_is_safe(condition, types) {
                                return false;
                            }
                            has_true |= matches!(
                                condition.unparenthesized(),
                                Expression::Literal(Literal::True(_))
                            );
                            has_false |= matches!(
                                condition.unparenthesized(),
                                Expression::Literal(Literal::False(_))
                            );
                        }
                    }
                }
            }
            has_default
                || (has_true
                    && has_false
                    && types.get(matched.expression).is_some_and(TUnion::is_bool))
        }
        _ => constant_read_is_safe(expression, types),
    }
}

fn constant_read_is_safe<'arena>(
    expression: &Expression<'arena>,
    types: ArgumentTypes<'_, 'arena>,
) -> bool {
    let expression = expression.unparenthesized();
    let Some(ty) = types.get(expression) else {
        return false;
    };
    if ty.possibly_undefined() || ty.is_mixed() || ty.is_never() {
        return false;
    }
    match expression {
        Expression::ConstantAccess(_) => {
            ty.get_single_array().is_some() || exact_string(ty).is_some()
        }
        Expression::Access(Access::ClassConstant(access)) => {
            matches!(
                access.class.unparenthesized(),
                Expression::Identifier(_) | Expression::Self_(_)
            ) && matches!(access.constant, ClassLikeConstantSelector::Identifier(_))
                && (ty.get_single_array().is_some() || exact_string(ty).is_some())
        }
        Expression::ArrayAccess(access) => {
            (literal(access.index).is_some() || integer_key(access.index).is_some())
                && types
                    .get(access.array.unparenthesized())
                    .is_some_and(|ty| ty.get_single_array().is_some())
                && constant_read_is_safe(access.array, types)
        }
        _ => false,
    }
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
fn discarded_arguments_are_safe<'arena>(
    arguments: &ArgumentList<'arena>,
    slots: &[Option<&ArgumentValue<'arena>>],
    types: ArgumentTypes<'_, 'arena>,
) -> bool {
    let retained: BTreeSet<_> = slots
        .iter()
        .flatten()
        .filter_map(|value| Some(value.expression()?.span().to_offset_tuple()))
        .collect();
    let mut all_safe = true;
    for argument in &arguments.arguments {
        if argument.is_unpacked() {
            visit_array_values(argument.value(), &mut |value| {
                all_safe &= retained.contains(&value.span().to_offset_tuple())
                    || argument_value_is_safe(value, types);
            });
        }
    }
    all_safe
}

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
        let function = crate::facts::function_candidates(names, identifier)
            .find_map(|name| metadata.get_function(name))?;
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
