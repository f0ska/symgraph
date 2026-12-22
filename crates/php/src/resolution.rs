use mago_analyzer::artifacts::editor::MethodReference;
use mago_codex::{identifier::method::MethodIdentifier, metadata::CodebaseMetadata};
use mago_names::ResolvedNames;
use mago_syntax::cst::{Expression, Identifier};

pub(crate) fn function_candidates<'arena>(
    names: &ResolvedNames<'arena>,
    identifier: &Identifier<'arena>,
) -> impl std::clone::Clone + Iterator<Item = &'arena [u8]> {
    let raw = identifier.value();
    let name = names.resolve(identifier).unwrap_or(raw);
    let fallback = (!names.is_imported(identifier) && !raw.contains(&b'\\')).then_some(raw);
    std::iter::once(name).chain(fallback)
}

pub(super) fn is_private_method(metadata: &CodebaseMetadata, method: &MethodIdentifier) -> bool {
    metadata
        .get_method_visibility_by_id(method)
        .is_some_and(|visibility| visibility.is_private())
}

pub(crate) fn method_overrides(
    metadata: &CodebaseMetadata,
    reference: &MethodReference,
    object: &Expression<'_>,
) -> Vec<MethodIdentifier> {
    let receiver = reference.receiver_class;
    if reference.static_access
        || exact_construction(object)
        || metadata
            .get_class_like(receiver.as_ref())
            .is_some_and(|class| class.flags.is_final())
    {
        return Vec::new();
    }
    let selector = reference.method.get_method_name();
    metadata
        .get_all_descendants(receiver.as_ref())
        .into_iter()
        .filter_map(|child| {
            let declaring =
                metadata.get_declaring_method_class(child.as_ref(), selector.as_ref())?;
            let method = MethodIdentifier::new(declaring, selector);
            (method != reference.method
                && !metadata.method_is_abstract(child.as_ref(), selector.as_ref()))
            .then_some(method)
        })
        .collect()
}

fn exact_construction(mut receiver: &Expression<'_>) -> bool {
    while let Expression::Parenthesized(parenthesized) = receiver {
        receiver = parenthesized.expression;
    }
    if let Expression::Instantiation(new) = receiver {
        let mut class = new.class;
        while let Expression::Parenthesized(parenthesized) = class {
            class = parenthesized.expression;
        }
        // Late static binding and dynamic class expressions may construct subclasses.
        return matches!(
            class,
            Expression::Identifier(_) | Expression::Self_(_) | Expression::Parent(_)
        );
    }
    matches!(receiver, Expression::AnonymousClass(_))
}
