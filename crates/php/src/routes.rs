//! Calls that pass a route name to the Symfony URL generator or a controller helper.

use mago_analyzer::artifacts::{AnalysisArtifacts, editor::MethodReference};
use mago_codex::{identifier::method::MethodIdentifier, metadata::CodebaseMetadata};
use mago_names::ResolvedNames;
use mago_php_version::PHPVersion;
use mago_span::HasSpan;
use mago_syntax::cst::*;

use crate::{
    arguments::{ArgumentTypes, ArgumentValue, CallShape, metadata_signature},
    method_references::MethodReferences,
};

#[derive(Clone, Copy, PartialEq)]
enum Target {
    Stock,
    Override,
    Unrelated,
}

/// Returns the route name a call passes to Symfony, or the reason it cannot be checked.
/// Returns `None` for a call that is not a route reference.
pub(super) fn route_name<'arena>(
    call: &Call<'arena>,
    version: PHPVersion,
    (artifacts, names, metadata, methods): (
        &AnalysisArtifacts,
        &ResolvedNames<'arena>,
        &CodebaseMetadata,
        &MethodReferences<'_>,
    ),
) -> Option<Result<String, &'static str>> {
    let selector = match call {
        Call::Function(_) => return None,
        Call::Method(call) => &call.method,
        Call::NullSafeMethod(call) => &call.method,
        Call::StaticMethod(call) => &call.method,
    };
    let references = methods.at(call.span().to_offset_tuple());
    if references.is_empty() {
        let ClassLikeMemberSelector::Identifier(selector) = selector else {
            return None;
        };
        return [&b"generate"[..], b"generateUrl", b"redirectToRoute"]
            .iter()
            .any(|name| selector.value.eq_ignore_ascii_case(name))
            .then_some(Err("receiver_unresolved"));
    }
    let targets: Vec<_> = references
        .iter()
        .map(|reference| target(metadata, reference))
        .collect();
    if targets.iter().all(|target| *target == Target::Unrelated) {
        return None;
    }
    if targets.contains(&Target::Override) {
        return Some(Err("route_method_overridden"));
    }
    if targets.contains(&Target::Unrelated) {
        return Some(Err("receiver_ambiguous"));
    }

    let types = ArgumentTypes {
        artifacts,
        scope: Some((b"", names, metadata)),
    };
    let (positional, shape) = CallShape::decompose(
        call.get_argument_list(),
        |expression| ArgumentValue::Syntax(expression).string(artifacts),
        Some((version, types, |_: &Expression<'_>, ty: &_| {
            crate::arguments::exact_string(ty)
        })),
    );
    let mut known = references.iter().map(|reference| {
        let method = metadata.get_method_by_id(&reference.method)?;
        let signature = metadata_signature(&method.parameters, version)?;
        let bound = shape.bind(&positional, &signature)?;
        bound.explicit.first().copied().flatten().cloned()
    });
    let first = known.next().flatten();
    Some(
        first
            .filter(|name| known.all(|other| other.as_ref() == Some(name)))
            .ok_or("route_name_unknown"),
    )
}

fn target(metadata: &CodebaseMetadata, reference: &MethodReference) -> Target {
    if is_stock(metadata, &reference.method) {
        return Target::Stock;
    }
    // A trait can declare the override, so the receiver's ancestors matter too.
    let declaring = reference.method.get_class_name();
    let overrides = [declaring, reference.receiver_class]
        .iter()
        .filter_map(|class| metadata.get_class_like(class.as_ref()))
        .flat_map(|class| {
            class
                .all_parent_classes
                .iter()
                .chain(&class.all_parent_interfaces)
        })
        .any(|ancestor| {
            let method = MethodIdentifier::new(*ancestor, reference.method.get_method_name());
            is_stock(metadata, &method)
        });
    if overrides {
        Target::Override
    } else {
        Target::Unrelated
    }
}

fn is_stock(metadata: &CodebaseMetadata, method: &MethodIdentifier) -> bool {
    let class = method.get_class_name();
    let class = class.as_ref();
    let selector = method.get_method_name();
    let selector = selector.as_ref();
    let candidate = if selector.eq_ignore_ascii_case(b"generate") {
        const ROUTING: &[u8] = b"Symfony\\Component\\Routing\\";
        class
            .get(..ROUTING.len())
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(ROUTING))
    } else {
        (selector.eq_ignore_ascii_case(b"generateUrl")
            || selector.eq_ignore_ascii_case(b"redirectToRoute"))
            && [
                &b"Symfony\\Bundle\\FrameworkBundle\\Controller\\AbstractController"[..],
                b"Symfony\\Bundle\\FrameworkBundle\\Controller\\ControllerHelper",
            ]
            .iter()
            .any(|name| class.eq_ignore_ascii_case(name))
    };
    candidate && metadata.get_method_by_id(method).is_some()
}
