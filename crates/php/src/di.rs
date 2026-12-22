use std::collections::{BTreeMap, BTreeSet};

use mago_analyzer::artifacts::editor::{EditorFileData, MethodReference};
use mago_analyzer::plugin::{
    context::HookContext,
    hook::{ExpressionHook, HookResult},
    provider::{Provider, ProviderMeta},
};
use mago_codex::{metadata::CodebaseMetadata, ttype::get_named_object};
use mago_names::ResolvedNames;
use mago_span::HasSpan;
use mago_syntax::{cst::*, walker::MutWalker};
use symgraph_graph::{
    ConstructorBinding, ConstructorSlot, ConstructorWiring, Locator, Relation, Resolution, Role,
    ScalarKind,
};

type Offsets = (u32, u32);

#[derive(Clone, Copy)]
struct Site<'a> {
    read: Offsets,
    receiver: Offsets,
    binding: Binding<'a>,
}

#[derive(Clone, Copy)]
struct Binding<'a> {
    concrete: &'a [u8],
    ordinary: bool,
    dispatcher: Option<(&'a str, bool)>,
}

struct Hook(BTreeMap<Offsets, Vec<u8>>);

impl Provider for Hook {
    fn meta() -> &'static ProviderMeta {
        static META: ProviderMeta =
            ProviderMeta::new("symgraph-di", "SymGraph DI", "Visible constructor wiring");
        &META
    }
}

impl ExpressionHook for Hook {
    fn after_expression(
        &self,
        expr: &Expression<'_>,
        context: &mut HookContext<'_, '_>,
    ) -> HookResult<()> {
        if let Some(concrete) = self.0.get(&expr.span().to_offset_tuple()) {
            let class = context.codebase().get_class_like(concrete);
            if let Some(class) = class {
                context.set_expression_type(expr, get_named_object(class.name, None));
            }
        }
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct Sites<'a>(BTreeMap<Offsets, Site<'a>>);

impl Sites<'_> {
    pub(super) fn plugins(&self) -> Option<mago_analyzer::plugin::PluginRegistry> {
        if self.0.is_empty() {
            return None;
        }
        let mut plugins = mago_analyzer::plugin::PluginRegistry::with_library_providers();
        plugins.register_expression_hook(Hook(
            self.0
                .values()
                .map(|site| (site.read, site.binding.concrete.to_vec()))
                .collect(),
        ));
        Some(plugins)
    }

    pub(super) fn annotate(
        &self,
        metadata: &CodebaseMetadata,
        baseline: &EditorFileData,
        refined: &EditorFileData,
        occurrences: &mut [symgraph_graph::Occurrence],
    ) {
        let baseline = references(baseline);
        let refined = references(refined);
        for occurrence in occurrences {
            let Locator::Php { start, end, .. } = occurrence.locator else {
                continue;
            };
            if !matches!(occurrence.relation, Relation::Calls | Relation::Dispatches) {
                continue;
            }
            let span = (start, end);
            let Some(site) = self.0.get(&span) else {
                continue;
            };
            let (Some(original), Some(hooked)) = (
                certain(baseline.get(&span), site.receiver),
                certain(refined.get(&span), site.receiver),
            ) else {
                continue;
            };
            if !metadata
                .get_class_like(original.method.get_class_name().as_ref())
                .is_some_and(|class| class.kind.is_interface())
                || !hooked
                    .receiver_class
                    .as_ref()
                    .eq_ignore_ascii_case(site.binding.concrete)
                || !metadata
                    .get_class_like(hooked.method.get_class_name().as_ref())
                    .is_some_and(|class| class.kind.is_class() || class.kind.is_trait())
                || metadata.method_is_abstract(
                    site.binding.concrete,
                    hooked.method.get_method_name().as_ref(),
                )
            {
                continue;
            }
            if occurrence.relation == Relation::Dispatches {
                if let Some((id, separate)) = site.binding.dispatcher
                    && super::facts::dispatcher_contract(metadata, original)
                    && super::facts::dispatcher_contract(metadata, hooked)
                {
                    occurrence.details.dispatcher = Some(id.to_owned());
                    occurrence.details.separate_dispatcher = separate;
                    if separate {
                        for target in &mut occurrence.targets {
                            target.identity.dispatcher = Some(id.to_owned());
                        }
                    }
                }
                continue;
            }
            if !site.binding.ordinary {
                continue;
            }
            let identity = super::facts::method_identity(metadata, hooked.method);
            for target in &mut occurrence.targets {
                if target.role == Some(Role::Candidate)
                    && target.resolution == Resolution::Possible
                    && target.identity == identity
                {
                    target.di_supported = true;
                }
            }
        }
    }
}

fn references(editor: &EditorFileData) -> BTreeMap<Offsets, Vec<&MethodReference>> {
    let mut result = BTreeMap::<_, Vec<_>>::new();
    for reference in &editor.methods {
        result
            .entry(reference.expression_span)
            .or_default()
            .push(reference);
    }
    result
}

fn certain<'a>(
    references: Option<&Vec<&'a MethodReference>>,
    receiver: Offsets,
) -> Option<&'a MethodReference> {
    let [reference] = references?.as_slice() else {
        return None;
    };
    (reference.receiver_span == receiver
        && !reference.static_access
        && !reference.dynamic
        && !reference.magic
        && !reference.uncertain
        && reference.declaration.is_some())
    .then_some(*reference)
}

pub(super) struct Bindings<'a> {
    metadata: &'a CodebaseMetadata,
    wiring: &'a ConstructorWiring,
    clone_overrides: CloneOverrides,
    bindings: BTreeMap<Vec<u8>, Vec<&'a ConstructorBinding>>,
}

impl<'a> Bindings<'a> {
    pub(super) fn new(
        metadata: &'a CodebaseMetadata,
        wiring: &'a ConstructorWiring,
        clone_overrides: CloneOverrides,
    ) -> Self {
        let mut bindings = BTreeMap::<_, Vec<_>>::new();
        for binding in &wiring.bindings {
            if let Some(class) = metadata.get_class_like(class_name(&binding.class)) {
                bindings
                    .entry(class.name.as_ref().to_vec())
                    .or_default()
                    .push(binding);
            }
        }
        Self {
            metadata,
            wiring,
            clone_overrides,
            bindings,
        }
    }

    pub(super) fn sites<'arena>(
        &self,
        program: &Program<'arena>,
        names: &ResolvedNames<'arena>,
    ) -> Sites<'a> {
        let mut sites = Sites::default();
        if !self.bindings.is_empty() {
            Classes {
                bindings: self,
                names,
            }
            .walk_program(program, &mut sites);
        }
        sites
    }

    fn concrete(&self, owner: &[u8], interface: &[u8], slot: usize) -> Option<Binding<'a>> {
        let expected = self.metadata.get_class_like(interface)?;
        if !expected.kind.is_interface() {
            return None;
        }
        let class = self.metadata.get_class_like(owner)?;
        // Clone can reinitialize the readonly property, including through a helper.
        if self.metadata.method_exists(owner, b"__clone")
            || self
                .clone_overrides
                .in_declaring_scope(self.metadata, class.name.as_ref())
        {
            return None;
        }
        let mut concrete = None;
        let mut common_id = None;
        let mut ids_agree = true;
        let mut ordinary = true;
        for name in std::iter::once(class.name).chain(self.metadata.get_all_descendants(owner)) {
            let Some(bindings) = self.bindings.get(name.as_ref()) else {
                continue;
            };
            if self
                .metadata
                .get_declaring_method_class(name.as_ref(), b"__construct")?
                != class.name
                || self.metadata.method_exists(name.as_ref(), b"__clone")
            {
                return None;
            }
            for binding in bindings {
                let ConstructorSlot::Service(slot) = binding.slots.as_ref()?.get(slot)? else {
                    return None;
                };
                let target = self
                    .metadata
                    .get_class_like(&class_name(&slot.class).to_ascii_lowercase())?;
                ordinary &= slot.ordinary;
                ids_agree &= common_id.is_none_or(|id| id == slot.id);
                common_id = Some(slot.id.as_str());
                if !target.kind.is_class()
                    || target.flags.is_abstract()
                    || !self
                        .metadata
                        .is_instance_of(target.name.as_ref(), expected.name.as_ref())
                    || concrete.is_some_and(|previous| previous != target.name.as_ref())
                {
                    return None;
                }
                concrete = Some(target.name.as_ref());
            }
        }
        // Word stores an interned name with static lifetime.
        let dispatcher = common_id.filter(|_| ids_agree).and_then(|id| {
            if self.wiring.default_dispatcher.as_deref() == Some(id) {
                Some((id, false))
            } else if self.wiring.separate_dispatchers.contains(id) {
                Some((id, true))
            } else {
                None
            }
        });
        Some(Binding {
            concrete: concrete?,
            ordinary,
            dispatcher,
        })
    }
}

#[derive(Default)]
pub(super) struct CloneOverrides(BTreeSet<Vec<u8>>);

impl CloneOverrides {
    pub(super) fn scan<'arena>(
        &mut self,
        program: &Program<'arena>,
        names: &ResolvedNames<'arena>,
    ) {
        // Name resolution already visits every call. Only walk files with a
        // possible global clone call to determine arguments and lexical scope.
        if names
            .iter()
            .any(|(_, _, name, _)| name.eq_ignore_ascii_case(b"clone"))
        {
            CloneScopes { names, scope: None }.walk_program(program, self);
        }
    }

    fn in_declaring_scope(&self, metadata: &CodebaseMetadata, owner: &[u8]) -> bool {
        if self.0.is_empty() {
            return false;
        }
        let mut pending = vec![owner.to_ascii_lowercase()];
        let mut visited = BTreeSet::new();
        while let Some(name) = pending.pop() {
            if !visited.insert(name.clone()) {
                continue;
            }
            if self.0.contains(&name) {
                return true;
            }
            if let Some(class) = metadata.get_class_like(&name) {
                pending.extend(
                    class
                        .direct_trait_names()
                        .map(|name| name.as_ref().to_ascii_lowercase()),
                );
            }
        }
        false
    }
}

struct CloneScopes<'a, 'arena> {
    names: &'a ResolvedNames<'arena>,
    scope: Option<&'arena [u8]>,
}

impl<'ast, 'arena> MutWalker<'ast, 'arena, CloneOverrides> for CloneScopes<'_, 'arena> {
    fn walk_class(&mut self, class: &'ast Class<'arena>, overrides: &mut CloneOverrides) {
        let previous = std::mem::replace(&mut self.scope, self.names.resolve(&class.name));
        for member in &class.members {
            self.walk_class_like_member(member, overrides);
        }
        self.scope = previous;
    }

    fn walk_trait(&mut self, node: &'ast Trait<'arena>, overrides: &mut CloneOverrides) {
        let previous = std::mem::replace(&mut self.scope, self.names.resolve(&node.name));
        for member in &node.members {
            self.walk_class_like_member(member, overrides);
        }
        self.scope = previous;
    }

    fn walk_enum(&mut self, node: &'ast Enum<'arena>, overrides: &mut CloneOverrides) {
        let previous = self.scope.take();
        for member in &node.members {
            self.walk_class_like_member(member, overrides);
        }
        self.scope = previous;
    }

    fn walk_anonymous_class(
        &mut self,
        class: &'ast AnonymousClass<'arena>,
        overrides: &mut CloneOverrides,
    ) {
        if let Some(arguments) = &class.argument_list {
            self.walk_partial_argument_list(arguments, overrides);
        }
        let previous = self.scope.take();
        for member in &class.members {
            self.walk_class_like_member(member, overrides);
        }
        self.scope = previous;
    }

    fn walk_function(&mut self, function: &'ast Function<'arena>, overrides: &mut CloneOverrides) {
        let previous = self.scope.take();
        self.walk_block(&function.body, overrides);
        self.scope = previous;
    }

    fn walk_in_function_call(
        &mut self,
        call: &'ast FunctionCall<'arena>,
        overrides: &mut CloneOverrides,
    ) {
        if let Some(scope) = self.scope
            && let Expression::Identifier(identifier) = call.function
            && self
                .names
                .resolve(identifier)
                .is_some_and(|name| name.eq_ignore_ascii_case(b"clone"))
            && (call.argument_list.arguments.len() > 1
                || call
                    .argument_list
                    .arguments
                    .iter()
                    .any(|arg| matches!(arg, Argument::Positional(arg) if arg.ellipsis.is_some())))
        {
            overrides.0.insert(scope.to_ascii_lowercase());
        }
    }
}

fn class_name(name: &str) -> &[u8] {
    name.trim_start_matches('\\').as_bytes()
}

struct Classes<'a, 'w, 'arena> {
    bindings: &'w Bindings<'a>,
    names: &'w ResolvedNames<'arena>,
}

impl<'ast, 'arena, 'a> MutWalker<'ast, 'arena, Sites<'a>> for Classes<'a, '_, 'arena> {
    fn walk_in_class(&mut self, class: &'ast Class<'arena>, sites: &mut Sites<'a>) {
        let Some(owner) = self.names.resolve(&class.name) else {
            return;
        };
        let owner = owner.to_ascii_lowercase();
        let constructor = class.members.iter().find_map(|member| match member {
            ClassLikeMember::Method(method)
                if method.name.value.eq_ignore_ascii_case(b"__construct") =>
            {
                Some(method)
            }
            _ => None,
        });
        let Some(constructor) = constructor else {
            return;
        };
        let readonly = class.modifiers.iter().any(Modifier::is_readonly);
        let mut properties: BTreeMap<_, _> = constructor
            .parameter_list
            .parameters
            .iter()
            .enumerate()
            .filter_map(|(slot, parameter)| {
                if !parameter.modifiers.iter().any(Modifier::is_private)
                    || !(readonly || parameter.modifiers.iter().any(Modifier::is_readonly))
                    || parameter.hooks.is_some()
                {
                    return None;
                }
                let Some(Hint::Identifier(hint)) = &parameter.hint else {
                    return None;
                };
                let interface = self.names.resolve(hint)?.to_ascii_lowercase();
                let concrete = self.bindings.concrete(&owner, &interface, slot)?;
                Some((parameter.variable.name.strip_prefix(b"$")?, concrete))
            })
            .collect();
        if let MethodBody::Concrete(body) = &constructor.body {
            self.explicit_bindings(class, constructor, body, &owner, readonly, &mut properties);
        }
        if properties.is_empty() {
            return;
        }
        let mut reads = Reads {
            properties: &properties,
        };
        for member in &class.members {
            if let ClassLikeMember::Method(method) = member
                && !method.modifiers.iter().any(Modifier::is_static)
                && let MethodBody::Concrete(block) = &method.body
            {
                reads.walk_block(block, sites);
            }
        }
    }
}

impl<'a, 'arena> Classes<'a, '_, 'arena> {
    fn explicit_bindings(
        &self,
        class: &Class<'arena>,
        constructor: &Method<'arena>,
        body: &Block<'arena>,
        owner: &[u8],
        readonly: bool,
        properties: &mut BTreeMap<&'arena [u8], Binding<'a>>,
    ) {
        let mut scan = ConstructorScan {
            names: self.names,
            inputs: &constructor.parameter_list,
            parameters: BTreeSet::new(),
            fields: BTreeMap::new(),
        };
        let mut candidates = BTreeMap::new();
        let supplied: Vec<_> = self
            .bindings
            .metadata
            .get_class_like(owner)
            .into_iter()
            .flat_map(|class| {
                std::iter::once(class.name).chain(self.bindings.metadata.get_all_descendants(owner))
            })
            .filter_map(|name| self.bindings.bindings.get(name.as_ref()))
            .flatten()
            .filter_map(|binding| binding.slots.as_deref())
            .collect();
        let overridable = !class.modifiers.iter().any(Modifier::is_final)
            && self
                .bindings
                .metadata
                .get_all_descendants(owner)
                .into_iter()
                .any(|child| self.bindings.bindings.contains_key(child.as_ref()));
        for member in &class.members {
            let ClassLikeMember::Property(Property::Plain(property)) = member else {
                continue;
            };
            // An inherited non-private property can have a setter in a subclass.
            let private = property.modifiers.iter().any(Modifier::is_private);
            if (!private && overridable && !property.modifiers.iter().any(Modifier::is_final))
                || property.modifiers.iter().any(Modifier::is_static)
            {
                continue;
            }
            for item in &property.items {
                let Some(name) = item.variable().name.strip_prefix(b"$") else {
                    continue;
                };
                let hint = match &property.hint {
                    Some(Hint::Nullable(nullable)) => Some(nullable.hint),
                    hint => hint.as_ref(),
                };
                scan.fields.insert(name, hint);
                if private
                    && (readonly || property.modifiers.iter().any(Modifier::is_readonly))
                    && let Some(Hint::Identifier(hint)) = hint
                {
                    candidates.insert(name, hint);
                }
            }
        }
        if candidates.is_empty() {
            return;
        }
        let mut sources = Sources::default();
        for (slot, parameter) in constructor.parameter_list.parameters.iter().enumerate() {
            // Promotion runs before the body. An overridable setter can initialize
            // the explicit field and call methods even if construction later fails.
            // Weak coercion can call application code before the body runs.
            let incompatible = parameter.hint.as_ref().is_some_and(|hint| {
                let base = match hint {
                    Hint::Nullable(inner) => inner.hint,
                    hint => hint,
                };
                if !matches!(base, Hint::String(_) | Hint::Integer(_) | Hint::Union(_)) {
                    return false;
                }
                supplied.iter().any(|slots| {
                    let arguments = if parameter.ellipsis.is_some() {
                        slots.get(slot..)
                    } else {
                        slots.get(slot..slot + 1)
                    };
                    arguments.into_iter().flatten().any(|argument| {
                        !matches!(argument, ConstructorSlot::Scalar(kind) if accepts_scalar(hint, *kind))
                    })
                })
            });
            if incompatible
                || parameter.hooks.is_some()
                || parameter.default_value.as_ref().is_some_and(|default| {
                    !simple_default(class, default.value, parameter.hint.as_ref())
                })
                || (overridable
                    && parameter.is_promoted_property()
                    && !parameter.modifiers.iter().any(Modifier::is_private))
            {
                return;
            }
            scan.parameters.insert(parameter.variable.name);
            if parameter.ampersand.is_some() {
                continue;
            }
            if parameter.ellipsis.is_none() {
                sources.locals.insert(parameter.variable.name, slot);
            }
            if parameter.is_promoted_property()
                && let Some(name) = parameter.variable.name.strip_prefix(b"$")
            {
                scan.fields.insert(name, parameter.hint.as_ref());
                sources.fields.insert(name, Some(slot));
            }
        }
        // Keep proven initializations before the first unknown effect.
        let _ = scan.visit(body.statements.as_slice(), &mut sources);
        for (name, hint) in candidates {
            if let Some(Some(slot)) = sources.fields.get(name)
                && let Some(interface) = self.names.resolve(hint)
                && let Some(binding) =
                    self.bindings
                        .concrete(owner, &interface.to_ascii_lowercase(), *slot)
            {
                properties.insert(name, binding);
            }
        }
    }
}

fn accepts_scalar(hint: &Hint<'_>, kind: ScalarKind) -> bool {
    match hint {
        Hint::Nullable(inner) => kind == ScalarKind::Null || accepts_scalar(inner.hint, kind),
        Hint::Union(union) => accepts_scalar(union.left, kind) || accepts_scalar(union.right, kind),
        Hint::Parenthesized(inner) => accepts_scalar(inner.hint, kind),
        Hint::String(_) => kind == ScalarKind::String,
        Hint::Integer(_) => kind == ScalarKind::Integer,
        Hint::Float(_) => matches!(kind, ScalarKind::Float | ScalarKind::Integer),
        Hint::Bool(_) => kind == ScalarKind::Boolean,
        Hint::Null(_) => kind == ScalarKind::Null,
        _ => false,
    }
}

// A constant expression may still autoload a class or invoke an error handler.
fn simple_default(class: &Class<'_>, value: &Expression<'_>, hint: Option<&Hint<'_>>) -> bool {
    let hint = match hint {
        Some(Hint::Nullable(inner)) => Some(inner.hint),
        other => other,
    };
    match value.unparenthesized() {
        Expression::Literal(literal) => matches!(
            (hint, literal),
            (None | Some(Hint::Mixed(_)), _)
                | (_, Literal::Null(_))
                | (Some(Hint::Integer(_)), Literal::Integer(_))
                | (
                    Some(Hint::Float(_)),
                    Literal::Integer(_) | Literal::Float(_)
                )
                | (Some(Hint::String(_)), Literal::String(_))
                | (Some(Hint::Bool(_)), Literal::True(_) | Literal::False(_))
        ),
        Expression::MagicConstant(_) => !matches!(hint, Some(Hint::Integer(_) | Hint::Union(_))),
        Expression::Array(array) => array.elements.iter().all(|item| match item {
            ArrayElement::KeyValue(pair) => {
                matches!(
                    pair.key.unparenthesized(),
                    Expression::Literal(Literal::Integer(_) | Literal::String(_))
                ) && simple_default(class, pair.value, None)
            }
            ArrayElement::Value(element) => simple_default(class, element.value, None),
            _ => false,
        }),
        Expression::Access(Access::ClassConstant(access))
            if matches!(access.class, Expression::Self_(_)) =>
        {
            let ClassLikeConstantSelector::Identifier(name) = &access.constant else {
                return false;
            };
            class.members.iter().any(|member| matches!(member, ClassLikeMember::Constant(decl)
                if decl.items.iter().any(|item| item.name.value == name.value && item.value.unparenthesized().is_literal() && simple_default(class, item.value, hint) && simple_default(class, item.value, decl.hint.as_ref()))))
        }
        _ => false,
    }
}

#[derive(Clone, Default)]
struct Sources<'arena> {
    locals: BTreeMap<&'arena [u8], usize>,
    // An entry without a slot prevents a later write from claiming a unique source.
    fields: BTreeMap<&'arena [u8], Option<usize>>,
}

impl Sources<'_> {
    fn merge(&mut self, other: Self) {
        self.locals
            .retain(|name, slot| other.locals.get(name) == Some(slot));
        for (name, slot) in &mut self.fields {
            if other.fields.get(name) != Some(slot) {
                *slot = None;
            }
        }
        for name in other.fields.into_keys() {
            self.fields.entry(name).or_default();
        }
    }
}

struct ConstructorScan<'a, 'arena> {
    inputs: &'a FunctionLikeParameterList<'arena>,
    names: &'a ResolvedNames<'arena>,
    parameters: BTreeSet<&'arena [u8]>,
    fields: BTreeMap<&'arena [u8], Option<&'a Hint<'arena>>>,
}

enum Flow {
    Continue,
    Throw,
}

impl<'arena> ConstructorScan<'_, 'arena> {
    fn visit(
        &self,
        statements: &[Statement<'arena>],
        sources: &mut Sources<'arena>,
    ) -> Option<Flow> {
        for statement in statements {
            match statement {
                Statement::Noop(_) => {}
                Statement::Block(block) => {
                    if let Flow::Throw = self.visit(block.statements.as_slice(), sources)? {
                        return Some(Flow::Throw);
                    }
                }
                Statement::If(branch)
                    if guard_condition(branch.condition, sources)
                        && !branch.body.has_else_if_clauses() =>
                {
                    // Publish only evidence shared by both arms. A failed scan in
                    // either arm must leave the outer prefix untouched.
                    let mut yes = sources.clone();
                    let mut no = sources.clone();
                    let yes_flow = self.visit(branch.body.statements(), &mut yes)?;
                    let no_flow = match branch.body.else_statements() {
                        Some(otherwise) => self.visit(otherwise, &mut no)?,
                        None => Flow::Continue,
                    };
                    *sources = match (yes_flow, no_flow) {
                        (Flow::Throw, Flow::Throw) => return Some(Flow::Throw),
                        (Flow::Throw, Flow::Continue) => no,
                        (Flow::Continue, Flow::Throw) => yes,
                        (Flow::Continue, Flow::Continue) => {
                            yes.merge(no);
                            yes
                        }
                    };
                }
                Statement::Expression(statement) => match statement.expression.unparenthesized() {
                    Expression::Throw(rejection)
                        if self.simple_rejection(rejection.exception, sources) =>
                    {
                        return Some(Flow::Throw);
                    }
                    Expression::Assignment(copy) if copy.operator.is_assign() => {
                        self.assign(copy, sources)?
                    }
                    _ => return None,
                },
                _ => return None,
            }
        }
        Some(Flow::Continue)
    }

    fn simple_rejection(&self, exception: &Expression<'arena>, sources: &Sources<'arena>) -> bool {
        if let Some(name) = variable(exception) {
            return sources.locals.contains_key(name);
        }
        let Expression::Instantiation(new) = exception.unparenthesized() else {
            return false;
        };
        let Expression::Identifier(class) = new.class else {
            return false;
        };
        // A user-defined exception constructor can call back into the consumer.
        let Some(name) = self.names.resolve(class) else {
            return false;
        };
        if !matches!(
            name.to_ascii_lowercase().as_slice(),
            b"exception"
                | b"invalidargumentexception"
                | b"logicexception"
                | b"runtimeexception"
                | b"unexpectedvalueexception"
        ) {
            return false;
        }
        new.argument_list.as_ref().is_none_or(|args| {
            args.arguments.iter().enumerate().all(|(position, arg)| {
                let Argument::Positional(arg) = arg else {
                    return false;
                };
                arg.ellipsis.is_none()
                    && matches!(
                        (position, arg.value.unparenthesized()),
                        (0, Expression::Literal(Literal::String(_)))
                            | (1, Expression::Literal(Literal::Integer(_)))
                            | (2, Expression::Literal(Literal::Null(_)))
                    )
            })
        })
    }

    fn assign(&self, copy: &Assignment<'arena>, sources: &mut Sources<'arena>) -> Option<()> {
        let slot = if let Some(input) = variable(copy.rhs) {
            Some(*sources.locals.get(input)?)
        } else if let Some(field) = this_property(copy.rhs) {
            Some((*sources.fields.get(field)?)?)
        } else if copy.rhs.unparenthesized().is_literal() {
            None
        } else {
            return None;
        };
        if let Some(local) = variable(copy.lhs) {
            // Replacing a parameter can release the last reference to an object
            // and run a destructor. Superglobals can change outside local scope.
            if self.parameters.contains(local)
                || matches!(
                    local,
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
            {
                return None;
            }
            if let Some(slot) = slot {
                sources.locals.insert(local, slot);
            } else {
                sources.locals.remove(local);
            }
        } else {
            let name = this_property(copy.lhs)?;
            let hint = match self.fields.get(name)? {
                Some(Hint::Nullable(nullable)) => Some(nullable.hint),
                hint => *hint,
            };
            // Coercion can invoke __toString or a user error handler.
            match (hint, copy.rhs.unparenthesized()) {
                (Some(Hint::String(_)), Expression::Literal(Literal::String(_)))
                | (Some(Hint::Integer(_)), Expression::Literal(Literal::Integer(_))) => {}
                (Some(Hint::String(_) | Hint::Integer(_)), _) => {
                    let source = self.inputs.parameters[slot?].hint.as_ref();
                    if !matches!(
                        (hint, source),
                        (Some(Hint::String(_)), Some(Hint::String(_)))
                            | (Some(Hint::Integer(_)), Some(Hint::Integer(_)))
                    ) {
                        return None;
                    }
                }
                (Some(Hint::Union(_)), _) => return None,
                _ => {}
            }
            // A replacement can release the previous object. A self-copy is safe.
            if let Some(previous) = sources.fields.insert(name, slot)
                && (slot.is_none() || previous != slot)
            {
                sources.fields.insert(name, None);
                return None;
            }
        }
        Some(())
    }
}

struct Reads<'w, 'a, 'arena> {
    properties: &'w BTreeMap<&'arena [u8], Binding<'a>>,
}

impl<'a> Reads<'_, 'a, '_> {
    fn record(&self, call: &Call<'_>, read: &Expression<'_>, sites: &mut Sites<'a>) {
        let Some(receiver) = receiver(call) else {
            return;
        };
        let read = read.unparenthesized();
        let Some(name) = this_property(read) else {
            return;
        };
        if let Some(&binding) = self.properties.get(name) {
            sites.0.insert(
                call.span().to_offset_tuple(),
                Site {
                    read: read.span().to_offset_tuple(),
                    receiver: receiver.span().to_offset_tuple(),
                    binding,
                },
            );
        }
    }
}

impl<'ast, 'arena, 'a> MutWalker<'ast, 'arena, Sites<'a>> for Reads<'_, 'a, 'arena> {
    fn walk_in_call(&mut self, call: &'ast Call<'arena>, sites: &mut Sites<'a>) {
        if let Some(object) = receiver(call) {
            self.record(call, object, sites);
        }
    }

    fn walk_in_block(&mut self, block: &'ast Block<'arena>, sites: &mut Sites<'a>) {
        for (assignment, next) in block.statements.iter().zip(block.statements.iter().skip(1)) {
            let (Statement::Expression(assignment), Some(Expression::Call(call))) = (
                assignment,
                statement_value(next).map(Expression::unparenthesized),
            ) else {
                continue;
            };
            if let Expression::Assignment(assignment) = assignment.expression.unparenthesized()
                && assignment.operator.is_assign()
                && let Some(local) = variable(assignment.lhs)
                && local != b"$this"
                && receiver(call).and_then(variable) == Some(local)
            {
                self.record(call, assignment.rhs, sites);
            }
        }
    }

    fn walk_closure(&mut self, _: &'ast Closure<'arena>, _: &mut Sites<'a>) {}
    fn walk_arrow_function(&mut self, _: &'ast ArrowFunction<'arena>, _: &mut Sites<'a>) {}
    fn walk_function(&mut self, _: &'ast Function<'arena>, _: &mut Sites<'a>) {}
    fn walk_method(&mut self, _: &'ast Method<'arena>, _: &mut Sites<'a>) {}
    fn walk_class(&mut self, _: &'ast Class<'arena>, _: &mut Sites<'a>) {}

    fn walk_anonymous_class(&mut self, class: &'ast AnonymousClass<'arena>, sites: &mut Sites<'a>) {
        // Constructor arguments are evaluated in the enclosing instance scope.
        if let Some(arguments) = &class.argument_list {
            self.walk_partial_argument_list(arguments, sites);
        }
    }
}

fn guard_condition(expression: &Expression<'_>, sources: &Sources<'_>) -> bool {
    match expression.unparenthesized() {
        Expression::Variable(Variable::Direct(var)) => sources.locals.contains_key(var.name),
        Expression::Literal(_) | Expression::Identifier(_) => true,
        Expression::UnaryPrefix(unary) => {
            matches!(unary.operator, UnaryPrefixOperator::Not(_))
                && guard_condition(unary.operand, sources)
        }
        Expression::Binary(binary) => {
            (matches!(
                binary.operator,
                BinaryOperator::Identical(_) | BinaryOperator::NotIdentical(_)
            ) || binary.operator.is_logical()
                || matches!(binary.operator, BinaryOperator::Instanceof(_)))
                && guard_condition(binary.lhs, sources)
                && guard_condition(binary.rhs, sources)
        }
        _ => false,
    }
}

fn this_property<'arena>(expression: &Expression<'arena>) -> Option<&'arena [u8]> {
    let Expression::Access(Access::Property(property)) = expression.unparenthesized() else {
        return None;
    };
    let ClassLikeMemberSelector::Identifier(name) = &property.property else {
        return None;
    };
    (variable(property.object) == Some(b"$this")).then_some(name.value)
}

fn variable<'arena>(expression: &Expression<'arena>) -> Option<&'arena [u8]> {
    match expression.unparenthesized() {
        Expression::Variable(Variable::Direct(variable)) => Some(variable.name),
        _ => None,
    }
}

fn receiver<'arena>(call: &Call<'arena>) -> Option<&'arena Expression<'arena>> {
    match call {
        Call::Method(call) if matches!(call.method, ClassLikeMemberSelector::Identifier(_)) => {
            Some(call.object)
        }
        Call::NullSafeMethod(call)
            if matches!(call.method, ClassLikeMemberSelector::Identifier(_)) =>
        {
            Some(call.object)
        }
        _ => None,
    }
}

fn statement_value<'arena>(statement: &Statement<'arena>) -> Option<&'arena Expression<'arena>> {
    match statement {
        Statement::Expression(statement) => Some(statement.expression),
        Statement::Return(statement) => statement.value,
        _ => None,
    }
}
