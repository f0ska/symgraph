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
use symgraph_graph::{ConstructorBinding, ConstructorWiring, Locator, Relation, Resolution, Role};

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
                let slot = binding.slots.as_ref()?.get(slot)?.as_ref()?;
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
        let properties: BTreeMap<_, _> = constructor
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

struct Reads<'w, 'a, 'arena> {
    properties: &'w BTreeMap<&'arena [u8], Binding<'a>>,
}

impl<'a> Reads<'_, 'a, '_> {
    fn record(&self, call: &Call<'_>, read: &Expression<'_>, sites: &mut Sites<'a>) {
        let Some(receiver) = receiver(call) else {
            return;
        };
        let read = read.unparenthesized();
        let Expression::Access(Access::Property(property)) = read else {
            return;
        };
        if variable(property.object) != Some(b"$this") {
            return;
        }
        let ClassLikeMemberSelector::Identifier(name) = &property.property else {
            return;
        };
        if let Some(&binding) = self.properties.get(name.value) {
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
