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

pub(crate) fn positional_prefix<'a, 'arena>(
    arguments: &'a ArgumentList<'arena>,
) -> impl Iterator<Item = &'arena Expression<'arena>> + 'a {
    arguments
        .arguments
        .iter()
        .take_while(|argument| argument.is_positional() && !argument.is_unpacked())
        .map(Argument::value)
}

pub(crate) fn dispatch_arguments<'arena>(
    args: &ArgumentList<'arena>,
) -> (
    Option<&'arena Expression<'arena>>,
    Option<&'arena Expression<'arena>>,
    bool,
) {
    let mut event = None;
    let mut name = None;
    let mut unpacked = false;
    for (index, argument) in args.arguments.iter().enumerate() {
        match argument {
            _ if argument.is_unpacked() => unpacked = true,
            Argument::Positional(arg) if index == 0 => event = Some(arg.value),
            Argument::Positional(arg) if index == 1 => name = Some(arg.value),
            Argument::Named(arg) if arg.name.value == b"event" => event = Some(arg.value),
            Argument::Named(arg) if arg.name.value == b"eventName" => name = Some(arg.value),
            _ => {}
        }
    }
    (event, name, unpacked)
}
