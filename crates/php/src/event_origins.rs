//! Build-local summaries for event names computed from a wrapper's positional arguments.

use std::collections::{BTreeMap, BTreeSet};

use mago_codex::metadata::CodebaseMetadata;
use mago_names::ResolvedNames;
use mago_span::HasSpan;
use mago_syntax::{cst::*, walker::MutWalker};
use symgraph_graph::*;

use crate::{facts::dispatch_arguments, locator};

#[derive(Default)]
pub(crate) struct EventOrigins {
    methods: BTreeMap<String, MethodSummary>,
    wrappers: Vec<Vec<Wrapper>>,
    non_positional_calls: BTreeMap<Locator, CallShape>,
}

#[derive(Default)]
struct MethodSummary {
    getter: Option<Vec<u8>>,
    key: Option<KeyExpression>,
    constructor_slots: BTreeMap<Vec<u8>, usize>,
    effects: PropertyEffects,
    required: Vec<(usize, Vec<u8>)>,
}

struct KeyExpression {
    delimiter: String,
    parts: Vec<KeyPart>,
}

enum KeyPart {
    Literal(String),
    Getter(String),
}

struct Wrapper {
    name: Identity,
    dispatch: Locator,
    event_class: String,
    key_method: String,
    constructor_arguments: Vec<Option<usize>>,
    constructor_shape: CallShape,
}

#[derive(Clone, Default)]
struct CallShape {
    named: BTreeSet<Vec<u8>>,
    unpacked: bool,
}

impl CallShape {
    fn from_arguments(arguments: &ArgumentList<'_>) -> Self {
        let mut shape = Self::default();
        for argument in &arguments.arguments {
            match argument {
                Argument::Named(argument) => {
                    let mut name = Vec::with_capacity(argument.name.value.len() + 1);
                    name.push(b'$');
                    name.extend_from_slice(argument.name.value);
                    shape.named.insert(name);
                }
                Argument::Positional(argument) => shape.unpacked |= argument.ellipsis.is_some(),
            }
        }
        shape
    }

    fn supplies(&self, positional: usize, required: &[(usize, Vec<u8>)]) -> bool {
        self.unpacked
            || required
                .iter()
                .all(|(index, name)| *index < positional || self.named.contains(name))
    }
}

impl EventOrigins {
    pub(crate) fn record_call(&mut self, path: &str, call: &Call<'_>) {
        let args = call.get_argument_list();
        if !matches!(call, Call::Function(_)) && positional(args).count() != args.arguments.len() {
            self.non_positional_calls
                .insert(locator(path, call.span()), CallShape::from_arguments(args));
        }
    }

    pub(crate) fn record_method(
        &mut self,
        identity: &Identity,
        method: &Method<'_>,
        names: &ResolvedNames<'_>,
        metadata: &CodebaseMetadata,
        path: &str,
    ) {
        let MethodBody::Concrete(body) = &method.body else {
            return;
        };
        let parameters: Vec<_> = method.parameter_list.parameters.iter().collect();
        let position = |name| {
            parameters.iter().position(|param| {
                param.variable.name == name && param.ampersand.is_none() && param.ellipsis.is_none()
            })
        };

        let mut summary = MethodSummary {
            required: parameters
                .iter()
                .enumerate()
                .filter(|(_, param)| param.default_value.is_none() && param.ellipsis.is_none())
                .map(|(index, param)| (index, param.variable.name.to_vec()))
                .collect(),
            ..MethodSummary::default()
        };
        if parameters.is_empty()
            && let Some(Statement::Return(return_)) = body.statements.iter().next()
            && body.statements.len() == 1
            && let Some(value) = return_.value
        {
            summary.getter = property(value).map(<[u8]>::to_vec);
            summary.key = key_expression(value, names, metadata);
        }

        let constructor = identity
            .name
            .to_ascii_lowercase()
            .ends_with("::__construct");
        let mut assignments = BTreeMap::new();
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
        summary.constructor_slots = assignments
            .into_iter()
            .filter_map(|(name, slot)| Some((name, slot?)))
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
        let constructor_arguments: Vec<_> = positional(arguments)
            .map(|value| variable(value).and_then(position))
            .collect();

        let mut dispatches = Vec::new();
        for statement in statements {
            let Some((call, key_method)) = wrapper_dispatch(statement, object) else {
                break;
            };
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
                constructor_shape: CallShape::from_arguments(arguments),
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
                let required = &self.methods[&target.identity.name.to_ascii_lowercase()].required;
                let shape = self
                    .non_positional_calls
                    .get(&call.locator)
                    .unwrap_or(&positional_only);
                if !shape.supplies(call.call_arguments.len(), required) {
                    continue;
                }
                for (wrapper, key, details) in wrappers {
                    let Some(parts) = key
                        .parts
                        .iter()
                        .map(|part| match part {
                            BoundPart::Literal(string) => Some(*string),
                            BoundPart::Slot(index) => call.call_arguments.get(*index)?.as_deref(),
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
        if !wrapper
            .constructor_shape
            .supplies(wrapper.constructor_arguments.len(), &constructor.required)
        {
            return None;
        }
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
            .map(|part| match part {
                KeyPart::Literal(value) => Some(BoundPart::Literal(value)),
                KeyPart::Getter(method) => {
                    let prop = self
                        .methods
                        .get(&format!("{class}::{method}"))?
                        .getter
                        .as_ref()?;
                    if effects.dynamic_property || effects.properties.contains(prop) {
                        return None;
                    }
                    let ctor_slot = *constructor.constructor_slots.get(prop)?;
                    Some(BoundPart::Slot(
                        (*wrapper.constructor_arguments.get(ctor_slot)?)?,
                    ))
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
            if seen.insert(method.clone())
                && let Some(summary) = methods.get(&method)
            {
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

fn key_expression(
    expression: &Expression<'_>,
    names: &ResolvedNames<'_>,
    metadata: &CodebaseMetadata,
) -> Option<KeyExpression> {
    let Expression::Call(Call::Function(call)) = expression.unparenthesized() else {
        return None;
    };
    let Expression::Identifier(identifier) = call.function.unparenthesized() else {
        return None;
    };
    let function = crate::facts::function_candidates(names, identifier)
        .find_map(|name| metadata.get_function(name))?;
    if !function
        .original_name
        .as_ref()
        .eq_ignore_ascii_case(b"implode")
        || call.argument_list.arguments.len() != 2
    {
        return None;
    }
    let mut arguments = positional(&call.argument_list);
    let delimiter = literal(arguments.next()?)?;
    let elements = match arguments.next()?.unparenthesized() {
        Expression::Array(array) => &array.elements,
        Expression::LegacyArray(array) => &array.elements,
        _ => return None,
    };
    let parts = elements
        .iter()
        .map(|element| {
            let ArrayElement::Value(element) = element else {
                return None;
            };
            if let Some(text) = literal(element.value) {
                return Some(KeyPart::Literal(text));
            }
            let Expression::Call(Call::Method(call)) = element.value.unparenthesized() else {
                return None;
            };
            if variable(call.object)? != b"$this" || !call.argument_list.arguments.is_empty() {
                return None;
            }
            Some(KeyPart::Getter(method_name(&call.method)?))
        })
        .collect::<Option<_>>()?;
    Some(KeyExpression { delimiter, parts })
}
