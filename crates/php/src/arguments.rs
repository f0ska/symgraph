//! Build-local PHP argument evidence, binding and evaluation safety.

use std::collections::{BTreeMap, BTreeSet};

use mago_analyzer::artifacts::{AnalysisArtifacts, editor::ExpressionClasses};
use mago_codex::{
    metadata::{CodebaseMetadata, parameter::FunctionLikeParameterMetadata},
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

#[derive(Default)]
pub(super) struct Signature {
    pub(super) names: Vec<Vec<u8>>,
    pub(super) required: Vec<usize>,
    pub(super) variadic: bool,
}

// Named values are build-local. The graph's callers filter still sees only the
// positional prefix, independent of which candidate method is being examined.
#[derive(Clone)]
pub(super) struct CallShape<T> {
    pub(super) arguments: Vec<CallArgument<T>>,
    pub(super) invalid: bool,
}

#[derive(Clone)]
pub(super) enum CallArgument<T> {
    Positional(Option<T>),
    Named(Vec<u8>, Option<T>),
    UnknownSpread,
}

pub(super) struct BoundArguments<'a, T> {
    pub(super) explicit: Vec<Option<&'a T>>,
    supplied: BTreeSet<usize>,
    prefix_len: usize,
    uncertain: bool,
}

impl<'a, T> BoundArguments<'a, T> {
    pub(super) fn definitely_omitted(&self, index: usize) -> bool {
        !self.uncertain && index >= self.prefix_len && !self.supplied.contains(&index)
    }
}

pub(super) fn exact_string(ty: &TUnion) -> Option<String> {
    if ty.possibly_undefined() {
        return None;
    }
    let class = ty.get_single_class_string_value();
    let bytes = ty
        .get_single_literal_string_value()
        .or_else(|| class.as_ref().map(AsRef::as_ref))?;
    str::from_utf8(bytes).ok().map(str::to_owned)
}

/// The text of every value of `ty` when Mago knows them all.
pub(super) fn known_strings(ty: &TUnion) -> Option<Vec<String>> {
    if ty.possibly_undefined() || ty.types.is_empty() {
        return None;
    }
    ty.types
        .iter()
        .map(|atomic| {
            if let Some(integer) = atomic.get_literal_int_value() {
                return Some(integer.to_string());
            }
            let class = atomic.get_class_string_value();
            let text = atomic
                .get_literal_string_value()
                .or_else(|| class.as_ref().map(AsRef::as_ref))?;
            str::from_utf8(text).ok().map(str::to_owned)
        })
        .collect()
}

#[derive(Clone, Copy)]
pub(super) struct ArgumentTypes<'a, 'arena> {
    pub(super) artifacts: &'a AnalysisArtifacts,
    pub(super) scope: Option<(&'a [u8], &'a ResolvedNames<'arena>, &'a CodebaseMetadata)>,
}

impl<'a, 'arena> ArgumentTypes<'a, 'arena> {
    pub(super) fn new(artifacts: &'a AnalysisArtifacts) -> Self {
        Self {
            artifacts,
            scope: None,
        }
    }

    pub(super) fn get(self, expression: &Expression<'arena>) -> Option<&'a TUnion> {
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

    pub(super) fn key_string(self, expression: &Expression<'arena>) -> Option<String> {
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
    pub(super) fn expression(&self) -> Option<&'arena Expression<'arena>> {
        match self {
            Self::Syntax(expression) => Some(expression),
            Self::Inferred(..) => None,
        }
    }

    pub(super) fn source(&self) -> &'arena Expression<'arena> {
        match self {
            Self::Syntax(expression) | Self::Inferred(expression, _) => expression,
        }
    }

    /// The type of the value, unless the variable that holds it can be undefined.
    pub(super) fn ty<'a>(&'a self, artifacts: &'a AnalysisArtifacts) -> Option<&'a TUnion> {
        self.ty_when_defined(artifacts)
            .filter(|ty| !ty.possibly_undefined())
    }

    pub(super) fn ty_when_defined<'a>(
        &'a self,
        artifacts: &'a AnalysisArtifacts,
    ) -> Option<&'a TUnion> {
        match self {
            Self::Syntax(expression) => artifacts
                .get_expression_type(*expression)
                .or_else(|| artifacts.get_expression_type(expression.unparenthesized())),
            Self::Inferred(_, ty) => Some(ty),
        }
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

    pub(super) fn classes_from_union(&self, ty: &TUnion) -> Option<ExpressionClasses> {
        ExpressionClasses::from_union(self.source().span().to_offset_tuple(), ty)
    }

    pub(super) fn key_string(&self, types: ArgumentTypes<'_, 'arena>) -> Option<String> {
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
    pub(super) fn decompose<'ast, 'arena>(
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

    pub(super) fn from_tail<'ast, 'arena: 'ast>(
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

    pub(super) fn bind<'a>(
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
    pub(super) fn known_arguments(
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

// Literal and Mago-inferred arrays share PHP's merge rules. Integer keys
// are discarded when appending to a parent, while string keys overwrite.
pub(super) struct UnpackedArray<T> {
    pub(super) entries: Vec<(ArrayKey, Option<T>)>,
    indices: BTreeMap<ArrayKey, usize>,
    pub(super) ordered: bool,
    has_names: bool,
    max_index: Option<i64>,
    pub(super) uncertain: bool,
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
    pub(super) fn read<'arena>(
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

    pub(super) fn from_type(
        ty: Option<&TUnion>,
        value: impl Fn(&TUnion) -> Option<T>,
    ) -> Option<Self> {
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
pub(super) fn visit_array_values<'arena>(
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
pub(super) struct ArgumentEffects {
    pub(super) variables: BTreeSet<Vec<u8>>,
    pub(super) may_write: bool,
    pub(super) may_run_user_code: bool,
    pub(super) may_convert_object_to_string: bool,
    pub(super) may_interrupt: bool,
    pub(super) dynamic: bool,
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
            self.dynamic |= crate::resolution::function_candidates(names, function)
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

pub(super) fn empty_arguments<'arena>(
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

pub(super) fn argument_value_is_safe<'arena>(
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

pub(super) fn constant_read_is_safe<'arena>(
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

pub(super) fn discarded_arguments_are_safe<'arena>(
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

pub(super) fn syntax_signature(method: &Method<'_>, version: PHPVersion) -> Signature {
    let parameters = &method.parameter_list.parameters;
    let names = parameters
        .iter()
        .take_while(|parameter| !parameter.is_variadic())
        .map(|parameter| {
            parameter
                .variable
                .name
                .strip_prefix(b"$")
                .unwrap_or(parameter.variable.name)
                .to_vec()
        })
        .collect();
    let required = parameters
        .iter()
        .enumerate()
        .filter(|(_, parameter)| parameter.default_value.is_none() && !parameter.is_variadic())
        .map(|(index, _)| index)
        .collect();
    Signature {
        names,
        required: required_slots(version, required),
        variadic: parameters
            .last()
            .is_some_and(|parameter| parameter.is_variadic()),
    }
}

fn required_slots(version: PHPVersion, required: Vec<usize>) -> Vec<usize> {
    // PHP 8.0 allows named calls to skip defaults before required parameters.
    if version >= PHPVersion::PHP81
        && let Some(&last) = required.last()
    {
        return (0..=last).collect();
    }
    required
}

pub(super) fn metadata_signature(
    parameters: &[FunctionLikeParameterMetadata],
    version: PHPVersion,
) -> Option<Signature> {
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
    Some(Signature {
        variadic: names.len() < parameters.len(),
        names,
        required: required_slots(version, required),
    })
}

pub(super) fn call_strings(
    call: &Call<'_>,
    version: PHPVersion,
    artifacts: &AnalysisArtifacts,
) -> (Vec<Option<String>>, CallShape<String>) {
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
    CallShape::decompose(
        call.get_argument_list(),
        string_value,
        (!matches!(call, Call::Function(_))).then_some((
            version,
            ArgumentTypes::new(artifacts),
            |_: &Expression<'_>, ty: &TUnion| exact_string(ty),
        )),
    )
}
pub(super) fn literal(expression: &Expression<'_>) -> Option<String> {
    let Expression::Literal(Literal::String(string)) = expression.unparenthesized() else {
        return None;
    };
    Some(str::from_utf8(string.value?).ok()?.to_owned())
}
