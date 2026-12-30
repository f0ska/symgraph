//! The known and unknown parts of a string that PHP code composes.
//!
//! Mago knows the whole value when it knows every operand. Otherwise its type loses the known
//! text, and the parts come from the operands here.

use mago_codex::identifier::method::MethodIdentifier;
use mago_syntax::cst::*;

use super::Source;
use crate::{
    local_changes::{Body, LocalChanges},
    resolution::function_candidates,
    syntax::variable,
};

/// More combinations than this make the operand with several values an unknown part.
pub(super) const MAX_SEQUENCES: usize = 128;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum Part {
    Literal(String),
    Unknown,
    /// The unchanged parameter of the enclosing method at this position.
    Parameter(usize),
}

pub(super) type Sequence = Vec<Part>;

/// The function around an expression.
pub(super) struct Scope<'ast, 'arena> {
    /// Set when calls of the function can be found.
    pub(super) method: Option<MethodIdentifier>,
    pub(super) parameters: Option<&'ast FunctionLikeParameterList<'arena>>,
    pub(super) body: Body<'ast, 'arena>,
    pub(super) returns_reference: bool,
    pub(super) captured: Option<&'ast ClosureUseClause<'arena>>,
    pub(super) changes: Option<LocalChanges<'arena>>,
}

impl<'ast, 'arena> Scope<'ast, 'arena> {
    fn parameter(&self, name: &[u8]) -> Option<(usize, &'ast FunctionLikeParameter<'arena>)> {
        self.parameters?
            .parameters
            .iter()
            .enumerate()
            .find(|(_, parameter)| parameter.variable.name == name)
    }

    fn captures(&self, name: &[u8]) -> bool {
        self.captured.is_some_and(|captured| {
            captured
                .variables
                .iter()
                .any(|captured| captured.variable.name == name)
        })
    }
}

pub(super) struct Reader<'x, 'ast, 'arena> {
    pub(super) source: Source<'x, 'arena>,
    /// The enclosing function with its changes, when Mago analyzed it.
    pub(super) scope: Option<&'x Scope<'ast, 'arena>>,
}

impl<'arena> Reader<'_, '_, 'arena> {
    /// Every value that `expression` can have, each as a sequence of parts.
    pub(super) fn sequences(&self, expression: &Expression<'arena>) -> Vec<Sequence> {
        self.read(expression, true, &mut Vec::new())
    }

    /// Every value of `expression` when all are known.
    pub(super) fn known(&self, expression: &Expression<'arena>) -> Option<Vec<String>> {
        (!self.reads_hidden(expression))
            .then(|| self.source.known(expression))
            .flatten()
    }

    /// `first` is set for the operand at the start of the text. `visited` holds the variables
    /// whose start is being read.
    fn read(
        &self,
        expression: &Expression<'arena>,
        first: bool,
        visited: &mut Vec<&'arena [u8]>,
    ) -> Vec<Sequence> {
        let expression = expression.unparenthesized();
        if let Some(values) = self.known(expression) {
            return values
                .into_iter()
                .map(|value| vec![Part::Literal(value)])
                .collect();
        }
        match expression {
            Expression::Binary(binary) if binary.operator.is_concatenation() => join([
                self.read(binary.lhs, first, visited),
                self.read(binary.rhs, false, visited),
            ]),
            Expression::Binary(binary)
                if matches!(binary.operator, BinaryOperator::NullCoalesce(_)) =>
            {
                either([
                    self.read(binary.lhs, first, visited),
                    self.read(binary.rhs, first, visited),
                ])
            }
            Expression::Conditional(conditional) => either([
                self.read(
                    conditional.then.unwrap_or(conditional.condition),
                    first,
                    visited,
                ),
                self.read(conditional.r#else, first, visited),
            ]),
            Expression::Match(matched) => either(
                matched
                    .arms
                    .iter()
                    .map(|arm| self.read(arm.expression(), first, visited))
                    .collect::<Vec<_>>(),
            ),
            Expression::CompositeString(string)
                if !matches!(string, CompositeString::ShellExecute(_)) =>
            {
                join(
                    string
                        .parts()
                        .iter()
                        .enumerate()
                        .map(|(index, part)| match part {
                            StringPart::Literal(part) => vec![vec![text(part.value)]],
                            StringPart::Expression(value) => {
                                self.read(value, first && index == 0, visited)
                            }
                            StringPart::BracedExpression(part) => {
                                self.read(part.expression, first && index == 0, visited)
                            }
                        })
                        .collect::<Vec<_>>(),
                )
            }
            Expression::Literal(Literal::String(string)) => vec![vec![text(string.value)]],
            Expression::Literal(Literal::Integer(integer)) => {
                vec![vec![integer.value.map_or(Part::Unknown, |value| {
                    Part::Literal(value.to_string())
                })]]
            }
            Expression::UnaryPrefix(unary)
                if matches!(unary.operator, UnaryPrefixOperator::StringCast(..)) =>
            {
                self.read(unary.operand, first, visited)
            }
            Expression::Assignment(assignment) => match assignment.operator {
                AssignmentOperator::Assign(_) => self.read(assignment.rhs, first, visited),
                AssignmentOperator::Concat(_) => join([
                    self.start(assignment.lhs, visited),
                    self.read(assignment.rhs, false, visited),
                ]),
                _ => unknown(),
            },
            Expression::Call(Call::Function(call)) => self
                .format(call)
                .map_or_else(unknown, |formats| self.formatted(call, formats, visited)),
            Expression::Variable(_) if first => self.start(expression, visited),
            Expression::Variable(_) => self.parameter(expression).unwrap_or_else(unknown),
            _ => unknown(),
        }
    }

    /// Whether the text comes from a variable that can change through a reference. Mago keeps
    /// the old value of such a variable in its type.
    fn reads_hidden(&self, expression: &Expression<'arena>) -> bool {
        let Some(changes) = self.scope.and_then(|scope| scope.changes.as_ref()) else {
            return false;
        };
        match expression.unparenthesized() {
            Expression::Variable(_) => {
                variable(expression).is_none_or(|name| changes.is_hidden(name))
            }
            Expression::Binary(binary)
                if binary.operator.is_concatenation()
                    || matches!(binary.operator, BinaryOperator::NullCoalesce(_)) =>
            {
                self.reads_hidden(binary.lhs) || self.reads_hidden(binary.rhs)
            }
            Expression::UnaryPrefix(unary) => self.reads_hidden(unary.operand),
            Expression::Conditional(conditional) => {
                self.reads_hidden(conditional.then.unwrap_or(conditional.condition))
                    || self.reads_hidden(conditional.r#else)
            }
            Expression::Match(matched) => matched
                .arms
                .iter()
                .any(|arm| self.reads_hidden(arm.expression())),
            Expression::Assignment(assignment) => {
                matches!(assignment.operator, AssignmentOperator::Concat(_))
                    && self.reads_hidden(assignment.lhs)
                    || self.reads_hidden(assignment.rhs)
            }
            Expression::CompositeString(string) => string.parts().iter().any(|part| match part {
                StringPart::Literal(_) => false,
                StringPart::Expression(value) => self.reads_hidden(value),
                StringPart::BracedExpression(part) => self.reads_hidden(part.expression),
            }),
            Expression::Call(Call::Function(call)) if self.format(call).is_some() => call
                .argument_list
                .arguments
                .iter()
                .any(|argument| self.reads_hidden(argument.value())),
            _ => false,
        }
    }

    fn parameter(&self, expression: &Expression<'arena>) -> Option<Vec<Sequence>> {
        let name = variable(expression)?;
        let scope = self.scope?;
        let changes = scope.changes.as_ref()?;
        let (index, parameter) = scope.parameter(name)?;
        (scope.method.is_some()
            && !parameter.is_reference()
            && !parameter.is_variadic()
            && !changes.is_hidden(name)
            && !changes.binds(name))
        .then(|| vec![vec![Part::Parameter(index)]])
    }

    /// The text that a variable begins with. Statement order is not evaluated, so an unknown
    /// part follows it for every `.=` that can run before this use.
    fn start(
        &self,
        expression: &Expression<'arena>,
        visited: &mut Vec<&'arena [u8]>,
    ) -> Vec<Sequence> {
        if let Some(parameter) = self.parameter(expression) {
            return parameter;
        }
        let (Some(name), Some(scope)) = (variable(expression), self.scope) else {
            return unknown();
        };
        let parameter = scope.parameter(name);
        let values = scope
            .changes
            .as_ref()
            .filter(|_| parameter.is_none_or(|(_, parameter)| !parameter.is_reference()))
            .and_then(|changes| changes.assigned_values(name))
            .unwrap_or_default();
        if values.is_empty() || visited.contains(&name) {
            return unknown();
        }
        visited.push(name);
        let mut starts = Vec::new();
        for value in values {
            for sequence in self.read(value, true, visited) {
                let start: Sequence = sequence
                    .into_iter()
                    .take_while(|part| matches!(part, Part::Literal(_)))
                    .chain([Part::Unknown])
                    .collect();
                if !starts.contains(&start) {
                    starts.push(start);
                }
            }
        }
        visited.pop();
        // The value from outside the function can still be there.
        if (parameter.is_some() || scope.captures(name)) && !starts.contains(&vec![Part::Unknown]) {
            starts.push(vec![Part::Unknown]);
        }
        starts
    }

    /// The parsed formats of a `sprintf` call, or None for another call or an unknown format.
    pub(super) fn format(&self, call: &FunctionCall<'arena>) -> Option<Vec<Vec<FormatPart>>> {
        let Expression::Identifier(name) = call.function.unparenthesized() else {
            return None;
        };
        if !function_candidates(self.source.names, name)
            .any(|name| name.eq_ignore_ascii_case(b"sprintf"))
        {
            return None;
        }
        let arguments = &call.argument_list.arguments;
        if !arguments
            .iter()
            .all(|argument| argument.is_positional() && !argument.is_unpacked())
        {
            return None;
        }
        self.source
            .known(arguments.first()?.value())?
            .iter()
            .map(|format| parse_format(format))
            .collect()
    }

    fn formatted(
        &self,
        call: &FunctionCall<'arena>,
        formats: Vec<Vec<FormatPart>>,
        visited: &mut Vec<&'arena [u8]>,
    ) -> Vec<Sequence> {
        let arguments = &call.argument_list.arguments;
        either(
            formats
                .into_iter()
                .map(|format| {
                    join(
                        format
                            .into_iter()
                            .enumerate()
                            .map(|(position, part)| match part {
                                FormatPart::Literal(text) => vec![vec![Part::Literal(text)]],
                                FormatPart::Argument(index) => arguments
                                    .iter()
                                    .nth(index)
                                    .map_or_else(unknown, |argument| {
                                        self.read(argument.value(), position == 0, visited)
                                    }),
                                FormatPart::Unknown => unknown(),
                            })
                            .collect::<Vec<_>>(),
                    )
                })
                .collect::<Vec<_>>(),
        )
    }
}

fn unknown() -> Vec<Sequence> {
    vec![vec![Part::Unknown]]
}

fn text(value: Option<&[u8]>) -> Part {
    value
        .and_then(|value| str::from_utf8(value).ok())
        .map_or(Part::Unknown, |value| Part::Literal(value.to_owned()))
}

/// Every combination of the operands in their order.
fn join(operands: impl IntoIterator<Item = Vec<Sequence>>) -> Vec<Sequence> {
    let mut joined = vec![Vec::new()];
    for mut operand in operands {
        if joined.len() * operand.len() > MAX_SEQUENCES {
            operand = unknown();
        }
        joined = joined
            .iter()
            .flat_map(|start: &Sequence| {
                operand
                    .iter()
                    .map(move |end| start.iter().chain(end).cloned().collect())
            })
            .collect();
    }
    joined
}

fn either(branches: impl IntoIterator<Item = Vec<Sequence>>) -> Vec<Sequence> {
    let mut values: Vec<_> = Vec::new();
    for value in branches.into_iter().flatten() {
        if !values.contains(&value) {
            values.push(value);
        }
    }
    if values.is_empty() || values.len() > MAX_SEQUENCES {
        return unknown();
    }
    values
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum FormatPart {
    Literal(String),
    /// The unchanged text of the argument at this position of the call.
    Argument(usize),
    Unknown,
}

/// Returns None for a format that PHP rejects.
fn parse_format(format: &str) -> Option<Vec<FormatPart>> {
    let mut parts = Vec::new();
    let mut rest = format;
    let mut next = 1;
    while let Some(start) = rest.find('%') {
        parts.push(FormatPart::Literal(rest[..start].to_owned()));
        rest = &rest[start + 1..];
        if let Some(after) = rest.strip_prefix('%') {
            parts.push(FormatPart::Literal("%".into()));
            rest = after;
            continue;
        }
        let digits = rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_digit()).len();
        let position = rest[digits..]
            .starts_with('$')
            .then(|| rest[..digits].parse::<usize>().ok())
            .flatten();
        if position.is_some() {
            rest = &rest[digits + 1..];
        }
        let argument = position.unwrap_or(next);
        if let Some(after) = rest.strip_prefix('s') {
            parts.push(FormatPart::Argument(argument));
            rest = after;
        } else {
            // Flags, a width or a precision change the text.
            let mut characters = rest.chars();
            loop {
                match characters.next()? {
                    '\'' => {
                        characters.next()?;
                    }
                    '*' => return None,
                    '-' | '+' | ' ' | '.' | '0'..='9' => {}
                    _ => break,
                }
            }
            parts.push(FormatPart::Unknown);
            rest = characters.as_str();
        }
        next += usize::from(position.is_none());
    }
    parts.push(FormatPart::Literal(rest.to_owned()));
    parts.retain(|part| !matches!(part, FormatPart::Literal(text) if text.is_empty()));
    Some(parts)
}
