//! Where a function body changes its local variables.

use std::collections::BTreeSet;

use mago_codex::metadata::{
    CodebaseMetadata, function_like::FunctionLikeMetadata, parameter::FunctionLikeParameterMetadata,
};
use mago_names::ResolvedNames;
use mago_span::{HasSpan, Span};
use mago_syntax::{cst::*, walker::MutWalker};

use crate::{
    method_references::MethodReferences, resolution::function_candidates, syntax::variable,
};

#[derive(Clone, Copy)]
pub(crate) enum Body<'ast, 'arena> {
    Statements(&'ast [Statement<'arena>]),
    Expression(&'arena Expression<'arena>),
}

#[derive(Default)]
pub(crate) struct LocalChanges<'arena> {
    /// A variable and the offset after which it has its new value.
    bindings: Vec<(Vec<u8>, u32)>,
    /// The variables that `=` and `.=` write as a whole, with the value of `=`.
    assignments: Vec<(&'arena [u8], Option<&'arena Expression<'arena>>)>,
    /// Variables that can change where no binding is visible, such as references.
    hidden: BTreeSet<Vec<u8>>,
    all_hidden: bool,
}

impl<'arena> LocalChanges<'arena> {
    /// `captured` are the variables that a closure takes from its parent.
    pub(crate) fn of(
        body: Body<'_, 'arena>,
        returns_reference: bool,
        captured: Option<&ClosureUseClause<'_>>,
        names: &ResolvedNames<'arena>,
        metadata: &CodebaseMetadata,
        methods: &MethodReferences<'_>,
    ) -> Self {
        let mut changes = Self {
            // A generator can yield a local variable by reference.
            all_hidden: returns_reference,
            ..Self::default()
        };
        changes.capture_references(captured);
        let mut walker = Changes {
            names,
            metadata,
            methods,
        };
        match body {
            Body::Statements(statements) => {
                for statement in statements {
                    walker.walk_statement(statement, &mut changes);
                }
            }
            Body::Expression(expression) => walker.walk_expression(expression, &mut changes),
        }
        changes
    }

    /// A variable captured by reference can change in the closure and in its parent.
    fn capture_references(&mut self, captured: Option<&ClosureUseClause<'_>>) {
        for captured in captured
            .into_iter()
            .flat_map(|captured| captured.variables.iter())
            .filter(|captured| captured.ampersand.is_some())
        {
            self.hidden.insert(captured.variable.name.to_vec());
        }
    }

    pub(crate) fn is_hidden(&self, variable: &[u8]) -> bool {
        self.all_hidden || self.hidden.contains(variable)
    }

    pub(crate) fn binds(&self, variable: &[u8]) -> bool {
        self.binds_between(variable, 0, u32::MAX)
    }

    pub(crate) fn binds_between(&self, variable: &[u8], start: u32, end: u32) -> bool {
        self.bindings
            .iter()
            .any(|(name, offset)| name == variable && (start..=end).contains(offset))
    }

    /// The values that `=` gives `variable`, or None when anything except `=` and `.=` can
    /// write it.
    pub(crate) fn assigned_values(
        &self,
        variable: &[u8],
    ) -> Option<Vec<&'arena Expression<'arena>>> {
        let assignments = || {
            self.assignments
                .iter()
                .filter(|(name, _)| *name == variable)
        };
        let writes = self
            .bindings
            .iter()
            .filter(|(name, _)| name == variable)
            .count();
        (!self.is_hidden(variable) && writes == assignments().count())
            .then(|| assignments().filter_map(|(_, value)| *value).collect())
    }

    fn bind(&mut self, target: &Expression<'_>, offset: u32) {
        match target.unparenthesized() {
            Expression::Array(Array { elements, .. })
            | Expression::LegacyArray(LegacyArray { elements, .. })
            | Expression::List(List { elements, .. }) => {
                for value in elements.iter().filter_map(ArrayElement::get_value) {
                    self.bind(value, offset);
                }
            }
            // Writing to an element of null or of an empty string creates an array.
            Expression::Access(Access::Property(access)) => {
                if !matches!(access.object.unparenthesized(), Expression::Variable(_)) {
                    self.bind(access.object, offset);
                }
            }
            target => {
                if let Some(name) = root_variable(target) {
                    self.bindings.push((name.to_vec(), offset));
                }
            }
        }
    }

    fn hide(&mut self, expression: &Expression<'_>) {
        if let Some(name) = root_variable(expression) {
            self.hidden.insert(name.to_vec());
        }
    }
}

/// The variable that holds the array element, or the variable itself.
fn root_variable<'arena>(mut expression: &Expression<'arena>) -> Option<&'arena [u8]> {
    loop {
        expression = match expression.unparenthesized() {
            Expression::ArrayAccess(access) => access.array,
            Expression::ArrayAppend(append) => append.array,
            expression => return variable(expression),
        };
    }
}

struct Changes<'a, 'arena> {
    names: &'a ResolvedNames<'arena>,
    metadata: &'a CodebaseMetadata,
    methods: &'a MethodReferences<'a>,
}

impl<'a, 'arena> Changes<'a, 'arena> {
    /// Hides every argument variable unless each of `targets` takes it by value.
    fn arguments(
        &self,
        arguments: &ArgumentList<'arena>,
        targets: Option<Vec<&FunctionLikeMetadata>>,
        changes: &mut LocalChanges<'arena>,
    ) {
        let mut unpacked = false;
        for (index, argument) in arguments.arguments.iter().enumerate() {
            unpacked |= argument.is_unpacked();
            let by_value = !unpacked
                && targets.as_ref().is_some_and(|targets| {
                    targets.iter().all(|target| {
                        parameter(target, argument, index)
                            .is_none_or(|parameter| !parameter.flags.is_by_reference())
                    })
                });
            if !by_value {
                changes.hide(argument.value());
            }
        }
    }

    /// The methods that a call can reach, or None when Mago does not resolve it.
    /// An override keeps the reference parameters of its parent, but it can add an optional one.
    fn called_methods(&self, span: Span) -> Option<Vec<&'a FunctionLikeMetadata>> {
        let references = self.methods.at(span.to_offset_tuple());
        if references.is_empty() {
            return None;
        }
        references
            .iter()
            .flat_map(|reference| {
                let resolved = !reference.uncertain && !reference.magic;
                let declared = resolved
                    .then(|| self.metadata.get_method_by_id(&reference.method))
                    .flatten();
                let name = reference.method.get_method_name();
                let overrides = self
                    .metadata
                    .get_all_descendants(reference.receiver_class.as_ref())
                    .into_iter()
                    .filter_map(move |class| {
                        self.metadata
                            .get_declaring_method(class.as_ref(), name.as_ref())
                    })
                    .map(Some);
                std::iter::once(declared).chain(overrides)
            })
            .collect()
    }

    fn constructor(&self, class: &Expression<'arena>) -> Option<Vec<&'a FunctionLikeMetadata>> {
        let Expression::Identifier(name) = class else {
            return None;
        };
        let class = self.metadata.get_class_like(self.names.get(name))?;
        let constructor = self
            .metadata
            .get_declaring_method(class.name.as_ref(), b"__construct");
        (constructor.is_some() || !class.has_incomplete_hierarchy())
            .then(|| constructor.into_iter().collect())
    }
}

/// The parameter that takes an argument, or None when the function ignores or rejects it.
fn parameter<'a>(
    function: &'a FunctionLikeMetadata,
    argument: &Argument<'_>,
    index: usize,
) -> Option<&'a FunctionLikeParameterMetadata> {
    let declared = match argument {
        Argument::Positional(_) => function.parameters.get(index),
        Argument::Named(argument) => function.parameters.iter().find(|parameter| {
            !parameter.flags.is_variadic()
                && parameter.name.0.as_ref().strip_prefix(b"$") == Some(argument.name.value)
        }),
    };
    declared.or_else(|| {
        function
            .parameters
            .last()
            .filter(|parameter| parameter.flags.is_variadic())
    })
}

impl<'ast, 'arena> MutWalker<'ast, 'arena, LocalChanges<'arena>> for Changes<'_, 'arena> {
    // Nested functions and classes have their own variables.
    fn walk_function(
        &mut self,
        _: &'ast mago_syntax::cst::Function<'arena>,
        _: &mut LocalChanges<'arena>,
    ) {
    }
    fn walk_class(&mut self, _: &'ast Class<'arena>, _: &mut LocalChanges<'arena>) {}
    fn walk_interface(&mut self, _: &'ast Interface<'arena>, _: &mut LocalChanges<'arena>) {}
    fn walk_trait(&mut self, _: &'ast Trait<'arena>, _: &mut LocalChanges<'arena>) {}
    fn walk_enum(&mut self, _: &'ast Enum<'arena>, _: &mut LocalChanges<'arena>) {}
    fn walk_arrow_function(
        &mut self,
        _: &'ast ArrowFunction<'arena>,
        _: &mut LocalChanges<'arena>,
    ) {
    }

    fn walk_closure(&mut self, closure: &'ast Closure<'arena>, changes: &mut LocalChanges<'arena>) {
        changes.capture_references(closure.use_clause.as_ref());
    }

    fn walk_anonymous_class(
        &mut self,
        class: &'ast AnonymousClass<'arena>,
        changes: &mut LocalChanges<'arena>,
    ) {
        if let Some(arguments) = &class.argument_list {
            self.walk_partial_argument_list(arguments, changes);
        }
    }

    fn walk_in_partial_argument_list(
        &mut self,
        arguments: &'ast PartialArgumentList<'arena>,
        changes: &mut LocalChanges<'arena>,
    ) {
        for value in arguments
            .arguments
            .iter()
            .filter_map(PartialArgument::value)
        {
            changes.hide(value);
        }
    }

    fn walk_in_assignment(
        &mut self,
        assignment: &'ast Assignment<'arena>,
        changes: &mut LocalChanges<'arena>,
    ) {
        changes.bind(assignment.lhs, assignment.span().end.offset);
        if let Some(name) = variable(assignment.lhs)
            && (assignment.operator.is_assign()
                || matches!(assignment.operator, AssignmentOperator::Concat(_)))
        {
            let value = assignment.operator.is_assign().then_some(assignment.rhs);
            changes.assignments.push((name, value));
        }
        if let Expression::UnaryPrefix(UnaryPrefix {
            operator: UnaryPrefixOperator::Reference(_),
            ..
        }) = assignment.rhs.unparenthesized()
        {
            changes.hide(assignment.lhs);
        }
    }

    fn walk_in_unary_prefix(
        &mut self,
        unary: &'ast UnaryPrefix<'arena>,
        changes: &mut LocalChanges<'arena>,
    ) {
        match unary.operator {
            UnaryPrefixOperator::Reference(_) => changes.hide(unary.operand),
            UnaryPrefixOperator::PreIncrement(_) | UnaryPrefixOperator::PreDecrement(_) => {
                changes.bind(unary.operand, unary.span().end.offset);
            }
            _ => {}
        }
    }

    fn walk_in_unary_postfix(
        &mut self,
        unary: &'ast UnaryPostfix<'arena>,
        changes: &mut LocalChanges<'arena>,
    ) {
        changes.bind(unary.operand, unary.span().end.offset);
    }

    fn walk_in_foreach(
        &mut self,
        foreach: &'ast Foreach<'arena>,
        changes: &mut LocalChanges<'arena>,
    ) {
        let offset = foreach.target.span().end.offset;
        if let Some(key) = foreach.target.key() {
            changes.bind(key, offset);
        }
        changes.bind(foreach.target.value(), offset);
    }

    fn walk_in_try_catch_clause(
        &mut self,
        clause: &'ast TryCatchClause<'arena>,
        changes: &mut LocalChanges<'arena>,
    ) {
        if let Some(variable) = &clause.variable {
            changes
                .bindings
                .push((variable.name.to_vec(), variable.span.end.offset));
        }
    }

    fn walk_in_unset(&mut self, unset: &'ast Unset<'arena>, changes: &mut LocalChanges<'arena>) {
        for value in &unset.values {
            changes.bind(value, unset.span().end.offset);
        }
    }

    fn walk_in_global(&mut self, global: &'ast Global<'arena>, changes: &mut LocalChanges<'arena>) {
        for variable in &global.variables {
            if let Variable::Direct(variable) = variable {
                changes.hidden.insert(variable.name.to_vec());
            }
        }
    }

    fn walk_in_static(
        &mut self,
        statics: &'ast Static<'arena>,
        changes: &mut LocalChanges<'arena>,
    ) {
        for item in &statics.items {
            changes.hidden.insert(item.variable().name.to_vec());
        }
    }

    fn walk_in_indirect_variable(
        &mut self,
        _: &'ast IndirectVariable<'arena>,
        changes: &mut LocalChanges<'arena>,
    ) {
        changes.all_hidden = true;
    }

    fn walk_in_nested_variable(
        &mut self,
        _: &'ast NestedVariable<'arena>,
        changes: &mut LocalChanges<'arena>,
    ) {
        changes.all_hidden = true;
    }

    /// A jump makes the source order useless.
    fn walk_in_goto(&mut self, _: &'ast Goto<'arena>, changes: &mut LocalChanges<'arena>) {
        changes.all_hidden = true;
    }

    fn walk_in_construct(
        &mut self,
        construct: &'ast Construct<'arena>,
        changes: &mut LocalChanges<'arena>,
    ) {
        changes.all_hidden |= construct.is_import() || matches!(construct, Construct::Eval(_));
    }

    fn walk_in_instantiation(
        &mut self,
        new: &'ast Instantiation<'arena>,
        changes: &mut LocalChanges<'arena>,
    ) {
        if let Some(arguments) = &new.argument_list {
            self.arguments(arguments, self.constructor(new.class), changes);
        }
    }

    fn walk_in_call(&mut self, call: &'ast Call<'arena>, changes: &mut LocalChanges<'arena>) {
        let targets = match call {
            Call::Function(function) => match function.function.unparenthesized() {
                Expression::Identifier(name) => {
                    let mut candidates = function_candidates(self.names, name);
                    changes.all_hidden |= candidates
                        .clone()
                        .any(|name| name.eq_ignore_ascii_case(b"extract"));
                    candidates
                        .find_map(|name| self.metadata.get_function(name))
                        .map(|function| vec![function])
                }
                _ => None,
            },
            _ => self.called_methods(call.span()),
        };
        self.arguments(call.get_argument_list(), targets, changes);
    }
}
