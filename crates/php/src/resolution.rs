use std::collections::BTreeSet;

use mago_analyzer::artifacts::{AnalysisArtifacts, editor::MethodReference};
use mago_codex::{
    identifier::method::MethodIdentifier,
    metadata::{CodebaseMetadata, class_like::ClassLikeMetadata},
    ttype::{
        TType,
        atomic::{
            TAtomic,
            object::TObject,
            scalar::{TScalar, class_like_string::TClassLikeString},
        },
        union::TUnion,
    },
};
use mago_names::ResolvedNames;
use mago_syntax::cst::{ClassLikeMemberSelector, Expression, Identifier};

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

/// The classes of the objects or class names in `ty`. Each entry holds the parts of one
/// intersection type, or one class. The exact name of a class has no entry.
fn receivers(ty: &TUnion) -> Vec<Vec<Vec<u8>>> {
    let of_atomic = |atomic: &TAtomic| {
        let mut all = match atomic {
            TAtomic::Object(TObject::Named(object)) => vec![vec![object.name.as_ref().to_vec()]],
            TAtomic::Object(TObject::Enum(object)) => vec![vec![object.name.as_ref().to_vec()]],
            TAtomic::GenericParameter(parameter) => receivers(&parameter.constraint),
            TAtomic::Scalar(TScalar::ClassLikeString(
                TClassLikeString::OfType { constraint, .. }
                | TClassLikeString::Generic { constraint, .. },
            )) => receivers(&TUnion::from_atomic((**constraint).clone())),
            _ => Vec::new(),
        };
        for part in atomic.get_intersection_types().unwrap_or_default() {
            let others = receivers(&TUnion::from_atomic(part.clone()));
            if all.is_empty() {
                all = others;
            } else if !others.is_empty() {
                all = all
                    .iter()
                    .flat_map(|parts| others.iter().map(|other| [&parts[..], other].concat()))
                    .collect();
            }
        }
        all
    };
    ty.types.iter().flat_map(of_atomic).collect()
}

/// The named descendants of `classes` that can have instances and are an instance of each.
fn concrete_descendants<'a>(
    metadata: &'a CodebaseMetadata,
    classes: &[Vec<u8>],
) -> Vec<&'a ClassLikeMetadata> {
    let Some((first, others)) = classes.split_first() else {
        return Vec::new();
    };
    metadata
        .get_all_descendants(first)
        .into_iter()
        .filter_map(|name| metadata.get_class_like(name.as_ref()))
        .filter(|class| {
            (class.kind.is_class() || class.kind.is_enum())
                && !class.flags.is_abstract()
                && class.name_span.is_some()
                && others
                    .iter()
                    .all(|other| metadata.is_instance_of(class.name.as_ref(), other))
        })
        .collect()
}

/// The descendants that an object of the type `ty` can be an instance of. Mago reduces a union
/// of a class and its descendant to the class, so the type does not name them.
pub(crate) fn possible_descendants<'a>(
    metadata: &'a CodebaseMetadata,
    ty: &TUnion,
) -> Vec<&'a ClassLikeMetadata> {
    receivers(ty)
        .iter()
        .flat_map(|classes| concrete_descendants(metadata, classes))
        .collect()
}

/// The methods of descendants that a call or callable on `object` can reach, without those that
/// [`method_overrides`] finds when it is not static. `own_class` is the class around it.
pub(crate) fn descendant_methods(
    metadata: &CodebaseMetadata,
    artifacts: &AnalysisArtifacts,
    (object, selector): (&Expression<'_>, &ClassLikeMemberSelector<'_>),
    own_class: Option<&str>,
    is_static: bool,
) -> BTreeSet<MethodIdentifier> {
    let receivers = match object.unparenthesized() {
        Expression::Identifier(_) | Expression::Self_(_) | Expression::Parent(_) => Vec::new(),
        Expression::Static(_) => own_class
            .and_then(|class| metadata.get_class_like(class.as_bytes()))
            .map(|class| vec![class.name.as_ref().to_vec()])
            .into_iter()
            .collect(),
        object if exact_construction(object) => Vec::new(),
        object => artifacts
            .get_expression_type(object)
            .map(receivers)
            .unwrap_or_default(),
    };
    let literals = |ty: Option<&TUnion>| -> Vec<Vec<u8>> {
        ty.into_iter()
            .flat_map(|ty| ty.types.iter())
            .filter_map(|atomic| atomic.get_literal_string_value().map(<[u8]>::to_vec))
            .collect()
    };
    let names = match selector {
        ClassLikeMemberSelector::Identifier(name) => vec![name.value.to_vec()],
        ClassLikeMemberSelector::Variable(name) => literals(artifacts.get_expression_type(name)),
        ClassLikeMemberSelector::Expression(name) => {
            literals(artifacts.get_expression_type(name.expression))
        }
        ClassLikeMemberSelector::Missing(_) => Vec::new(),
    };
    let mut methods = BTreeSet::new();
    for name in &names {
        let declared = |class: &[u8]| {
            let method = metadata
                .get_declaring_method(class, name)
                .filter(|method| !method.flags.is_magic_method())?;
            let owner = metadata.get_declaring_method_class(class, name)?;
            Some(MethodIdentifier::new(owner, method.name))
        };
        for classes in &receivers {
            let own: Vec<_> = classes.iter().filter_map(|class| declared(class)).collect();
            if !is_static && !own.is_empty() {
                continue;
            }
            methods.extend(
                concrete_descendants(metadata, classes)
                    .into_iter()
                    .filter_map(|class| declared(class.name.as_ref()))
                    .filter(|method| !own.contains(method) && !is_private_method(metadata, method)),
            );
        }
    }
    methods
}

pub(crate) fn exact_construction(mut receiver: &Expression<'_>) -> bool {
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
