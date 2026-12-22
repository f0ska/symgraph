use mago_syntax::cst::*;

pub(crate) fn this_property<'arena>(expression: &Expression<'arena>) -> Option<&'arena [u8]> {
    let Expression::Access(Access::Property(property)) = expression.unparenthesized() else {
        return None;
    };
    let ClassLikeMemberSelector::Identifier(name) = &property.property else {
        return None;
    };
    (variable(property.object) == Some(b"$this")).then_some(name.value)
}

pub(crate) fn variable<'arena>(expression: &Expression<'arena>) -> Option<&'arena [u8]> {
    match expression.unparenthesized() {
        Expression::Variable(Variable::Direct(variable)) => Some(variable.name),
        _ => None,
    }
}

pub(crate) fn simple_assignment<'ast, 'arena>(
    expression: &'ast Expression<'arena>,
) -> Option<&'ast Assignment<'arena>> {
    let Expression::Assignment(assignment) = expression.unparenthesized() else {
        return None;
    };
    assignment.operator.is_assign().then_some(assignment)
}

pub(crate) fn instance_call<'ast, 'arena>(
    call: &'ast Call<'arena>,
) -> Option<(
    &'arena Expression<'arena>,
    &'ast ClassLikeMemberSelector<'arena>,
)> {
    match call {
        Call::Method(call) => Some((call.object, &call.method)),
        Call::NullSafeMethod(call) => Some((call.object, &call.method)),
        _ => None,
    }
}

pub(crate) fn assignment_statement<'ast, 'arena>(
    statement: &'ast Statement<'arena>,
) -> Option<&'ast Assignment<'arena>> {
    let Statement::Expression(statement) = statement else {
        return None;
    };
    simple_assignment(statement.expression)
}

pub(crate) fn statement_value<'arena>(
    statement: &Statement<'arena>,
) -> Option<&'arena Expression<'arena>> {
    match statement {
        Statement::Expression(statement) => Some(statement.expression),
        Statement::Return(statement) => statement.value,
        _ => None,
    }
}

pub(crate) fn ordinary_local(name: &[u8]) -> bool {
    !matches!(
        name,
        b"$this"
            | b"$GLOBALS"
            | b"$_SESSION"
            | b"$_GET"
            | b"$_POST"
            | b"$_COOKIE"
            | b"$_SERVER"
            | b"$_ENV"
            | b"$_FILES"
            | b"$_REQUEST"
    )
}
