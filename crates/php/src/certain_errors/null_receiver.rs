//! Method calls on a variable that a condition in the same function proved to be empty.

use std::collections::BTreeSet;

use mago_codex::{consts::POSSIBLY_FALSY_CLASS_NAMES, metadata::CodebaseMetadata};
use mago_span::{HasSpan, Span};
use mago_syntax::cst::*;

use crate::{declaration_limits::DeclarationLimits, local_changes::LocalChanges, syntax};

use super::Verdict;

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum Empty {
    Null,
    /// The value can also be an object of a class that converts to false.
    Falsy,
}

/// What the value of `variable` is whenever `call` runs, or None when no condition proves it.
pub(super) fn proven_empty(
    statements: &[Statement<'_>],
    call: Span,
    variable: &[u8],
    changes: &LocalChanges<'_>,
) -> Option<Empty> {
    let mut path = Path {
        call,
        variable,
        conditions: Vec::new(),
        loops: Vec::new(),
    };
    path.statements(statements);
    let mut proven = path
        .conditions
        .iter()
        .filter(|condition| {
            let changed = condition
                .spans
                .iter()
                .any(|&(start, end)| changes.binds_between(variable, start, end));
            // An earlier pass of a loop can run a binding that follows the call.
            let changed_in_loop = path.loops[condition.outer_loops..]
                .iter()
                .any(|span| changes.binds_between(variable, span.start.offset, span.end.offset));
            !changed && !changed_in_loop
        })
        .map(|condition| condition.empty)
        .collect::<Vec<_>>();
    proven.sort_by_key(|empty| *empty == Empty::Falsy);
    proven.first().copied()
}

struct Condition {
    empty: Empty,
    /// The source that can run between the condition and the call.
    spans: Vec<(u32, u32)>,
    outer_loops: usize,
}

/// The conditions and loops on the way from the start of a function to a call.
struct Path<'a> {
    call: Span,
    variable: &'a [u8],
    conditions: Vec<Condition>,
    loops: Vec<Span>,
}

impl Path<'_> {
    fn contains(&self, node: &impl HasSpan) -> bool {
        let span = node.span();
        span.start.offset <= self.call.start.offset && self.call.end.offset <= span.end.offset
    }

    fn reached_after(&mut self, empty: Empty, start: u32, other_conditions: Vec<(u32, u32)>) {
        let mut spans = other_conditions;
        spans.push((start, self.call.start.offset));
        self.conditions.push(Condition {
            empty,
            spans,
            outer_loops: self.loops.len(),
        });
    }

    /// Returns whether the call is in `statements`.
    fn statements(&mut self, statements: &[Statement<'_>]) -> bool {
        let Some(index) = statements
            .iter()
            .position(|statement| self.contains(statement))
        else {
            return false;
        };
        for statement in &statements[..index] {
            if let Statement::If(earlier) = statement
                && !earlier.body.has_else_clause()
                && !earlier.body.has_else_if_clauses()
                && leaves(earlier.body.statements())
                && let Some(empty) = self.when_false(earlier.condition)
            {
                self.reached_after(empty, earlier.span().end.offset, Vec::new());
            }
        }
        self.statement(&statements[index]);
        true
    }

    fn statement(&mut self, statement: &Statement<'_>) {
        match statement {
            Statement::Block(block) => {
                self.statements(block.statements.as_slice());
            }
            Statement::If(branches) => self.branches(branches),
            Statement::Foreach(foreach) => self.repeated(statement, foreach.body.statements()),
            Statement::For(repeated) => self.repeated(statement, repeated.body.statements()),
            Statement::While(repeated) => self.repeated(statement, repeated.body.statements()),
            Statement::DoWhile(repeated) => {
                self.repeated(statement, std::slice::from_ref(repeated.statement))
            }
            Statement::Switch(switch) => {
                for case in switch.body.cases() {
                    if self.statements(case.statements()) {
                        break;
                    }
                }
            }
            Statement::Try(attempt) => {
                let blocks = std::iter::once(&attempt.block)
                    .chain(attempt.catch_clauses.iter().map(|clause| &clause.block))
                    .chain(attempt.finally_clause.iter().map(|clause| &clause.block));
                for block in blocks {
                    if self.statements(block.statements.as_slice()) {
                        break;
                    }
                }
            }
            _ => {}
        }
    }

    fn repeated(&mut self, statement: &Statement<'_>, body: &[Statement<'_>]) {
        self.loops.push(statement.span());
        self.statements(body);
    }

    fn branches(&mut self, branches: &If<'_>) {
        let body = &branches.body;
        let condition_end = branches.condition.span().end.offset;
        if body
            .statements()
            .iter()
            .any(|statement| self.contains(statement))
        {
            if let Some(empty) = self.when_true(branches.condition) {
                self.reached_after(empty, condition_end, Vec::new());
            }
            self.statements(body.statements());
            return;
        }
        if let Some(alternative) = body.else_statements()
            && let Some(first) = alternative.first()
            && alternative.iter().any(|statement| self.contains(statement))
        {
            if let Some(empty) = self.when_false(branches.condition) {
                let others = body
                    .else_if_clauses()
                    .iter()
                    .map(|(condition, _)| condition.span().to_offset_tuple())
                    .collect();
                self.reached_after(empty, first.span().start.offset, others);
            }
            self.statements(alternative);
            return;
        }
        for statements in body.else_if_statements() {
            if self.statements(statements) {
                break;
            }
        }
    }

    fn when_true(&self, condition: &Expression<'_>) -> Option<Empty> {
        match condition.unparenthesized() {
            Expression::UnaryPrefix(UnaryPrefix {
                operator: UnaryPrefixOperator::Not(_),
                operand,
            }) => self.is_variable(operand).then_some(Empty::Falsy),
            Expression::Construct(Construct::Empty(empty)) => {
                self.is_variable(empty.value).then_some(Empty::Falsy)
            }
            Expression::Binary(comparison)
                if matches!(comparison.operator, BinaryOperator::Identical(_)) =>
            {
                self.compares_with_null(comparison)
            }
            _ => None,
        }
    }

    fn when_false(&self, condition: &Expression<'_>) -> Option<Empty> {
        match condition.unparenthesized() {
            Expression::Binary(comparison)
                if matches!(comparison.operator, BinaryOperator::NotIdentical(_)) =>
            {
                self.compares_with_null(comparison)
            }
            condition => self.is_variable(condition).then_some(Empty::Falsy),
        }
    }

    fn is_variable(&self, expression: &Expression<'_>) -> bool {
        syntax::variable(expression) == Some(self.variable)
    }

    fn compares_with_null(&self, comparison: &Binary<'_>) -> Option<Empty> {
        let null = matches!(
            comparison.rhs.unparenthesized(),
            Expression::Literal(Literal::Null(_))
        );
        (null && self.is_variable(comparison.lhs)).then_some(Empty::Null)
    }
}

/// Whether control never continues after the last of `statements`.
fn leaves(statements: &[Statement<'_>]) -> bool {
    match statements.last() {
        Some(Statement::Block(block)) => leaves(block.statements.as_slice()),
        Some(Statement::Return(_) | Statement::Continue(_) | Statement::Break(_)) => true,
        Some(Statement::Expression(statement)) => matches!(
            statement.expression.unparenthesized(),
            Expression::Throw(_) | Expression::Construct(Construct::Exit(_) | Construct::Die(_))
        ),
        _ => false,
    }
}

/// Whether the call throws on every object that converts to false too.
pub(super) fn falsy_object_verdict(
    method: &[u8],
    metadata: &CodebaseMetadata,
    limits: &DeclarationLimits,
) -> Verdict {
    let mut classes = BTreeSet::new();
    for name in POSSIBLY_FALSY_CLASS_NAMES {
        classes.insert(name.to_ascii_lowercase());
        classes.extend(
            metadata
                .get_all_descendants(name)
                .iter()
                .map(|class| class.as_ref().to_vec()),
        );
    }
    let answers = |class: &Vec<u8>| {
        [method, b"__call"]
            .iter()
            .any(|name| metadata.get_declaring_method(class, name).is_some())
    };
    if classes.iter().any(answers) || limits.is_repeated(&classes) {
        Verdict::Dismissed
    } else if limits.can_hide(super::rejected_call::known_names(metadata, &classes)) {
        Verdict::ClassUnread
    } else {
        Verdict::Throws
    }
}
