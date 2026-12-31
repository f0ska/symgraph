//! Method calls whose arguments every reachable method rejects by its native signature.

use std::collections::BTreeSet;

use mago_codex::{
    metadata::{
        CodebaseMetadata, class_like::ClassLikeMetadata, function_like::FunctionLikeMetadata,
        parameter::FunctionLikeParameterMetadata, ttype::TypeMetadata,
    },
    ttype::{
        TType,
        atomic::{TAtomic, object::TObject},
        union::TUnion,
    },
};
use mago_span::HasSpan;
use mago_syntax::cst::*;

use crate::{
    declaration_limits::DeclarationLimits,
    syntax::{this_property, variable},
};

use super::{Sites, Verdict};

#[derive(Clone)]
pub(super) struct RejectedCall {
    /// The native classes of the receiver. The value is an instance of one of them.
    receivers: Vec<Vec<u8>>,
    /// Classes of the native type that a receiver covers as its descendants.
    merged: Vec<Vec<u8>>,
    /// The call runs the method of the named class, never an override.
    exact: bool,
    method: Vec<u8>,
    positional: usize,
    named: Vec<Vec<u8>>,
    /// The argument that is null, or None when the call lacks an argument.
    null: Option<Slot>,
}

#[derive(Clone)]
enum Slot {
    Position(usize),
    Name(Vec<u8>),
}

struct Receiver {
    /// Each entry holds the parts of one intersection type, or one class.
    classes: Vec<Vec<Vec<u8>>>,
    exact: bool,
}

impl Receiver {
    fn class(class: &[u8], exact: bool) -> Self {
        Self {
            classes: vec![vec![class.to_vec()]],
            exact,
        }
    }
}

impl<'arena> Sites<'_, '_, 'arena> {
    /// The call with the native classes of its receiver, or None when they are not certain.
    /// `null` is the index of the argument that is null.
    pub(super) fn rejected_method_call(
        &self,
        call: &Call<'arena>,
        null: Option<usize>,
    ) -> Option<RejectedCall> {
        let selector = match call {
            Call::Function(_) => return None,
            Call::Method(call) => &call.method,
            Call::NullSafeMethod(call) => &call.method,
            Call::StaticMethod(call) => &call.method,
        };
        let ClassLikeMemberSelector::Identifier(method) = selector else {
            return None;
        };
        let references = self.file.methods.at(call.span().to_offset_tuple());
        let certain = !references.is_empty()
            && references.iter().all(|reference| {
                !reference.uncertain
                    && !reference.magic
                    && !reference.dynamic
                    && reference.declaration.is_some_and(|declaration| {
                        self.locations
                            .get(&declaration.file_id)
                            .is_some_and(|location| self.application.contains(&location.path))
                    })
            });
        if !certain {
            return None;
        }

        let receiver = self.receiver(call)?;
        // The native type must lead to the same declarations as Mago's type.
        let is_receiver = |class: &[u8], name: &[u8]| {
            let resolve = |name| self.metadata.get_class_like(name).map(|class| class.name);
            resolve(class).is_some() && resolve(class) == resolve(name)
        };
        if !references.iter().all(|reference| {
            receiver
                .classes
                .iter()
                .flatten()
                .any(|class| is_receiver(class, reference.receiver_class.as_ref()))
        }) {
            return None;
        }
        // Mago reduces a union of a class and its descendant to the class. The verdict on the
        // class then covers the descendant.
        let is_referenced = |class: &[u8]| {
            references
                .iter()
                .any(|reference| is_receiver(class, reference.receiver_class.as_ref()))
        };
        let (merged, receivers): (Vec<_>, Vec<_>) = receiver.classes.iter().partition(|parts| {
            !parts.iter().any(|class| is_referenced(class))
                && receiver.classes.iter().any(|other| {
                    matches!(other.as_slice(), [other] if is_referenced(other)
                        && parts.iter().any(|class| self.metadata.is_instance_of(class, other)))
                })
        });
        let receivers: Vec<_> = receivers
            .into_iter()
            .map(|parts| {
                parts.iter().find(|class| {
                    let declaring = self
                        .metadata
                        .get_declaring_method_class(class, method.value);
                    references.iter().any(|reference| {
                        is_receiver(class, reference.receiver_class.as_ref())
                            && declaring == Some(reference.method.get_class_name())
                    }) && self.is_accessible(class, method.value)
                })
            })
            .map(|class| class.cloned())
            .collect::<Option<_>>()?;
        let is_private = |class: &Vec<u8>| {
            self.metadata
                .get_method_visibility(class, method.value)
                .is_some_and(|visibility| visibility.is_private())
        };

        let arguments = &call.get_argument_list().arguments;
        if arguments.iter().any(Argument::is_unpacked) {
            return None;
        }
        let named: Vec<_> = arguments
            .iter()
            .filter_map(|argument| match argument {
                Argument::Named(argument) => Some(argument.name.value.to_vec()),
                Argument::Positional(_) => None,
            })
            .collect();
        Some(RejectedCall {
            exact: receiver.exact || receivers.iter().all(is_private),
            receivers,
            merged: merged.into_iter().flatten().cloned().collect(),
            method: method.value.to_vec(),
            positional: arguments.len() - named.len(),
            named,
            null: match null {
                None => None,
                Some(index) => Some(match arguments.iter().nth(index)? {
                    Argument::Positional(_) => Slot::Position(index),
                    Argument::Named(argument) => Slot::Name(argument.name.value.to_vec()),
                }),
            },
        })
    }

    fn receiver(&self, call: &Call<'arena>) -> Option<Receiver> {
        // Another class can be bound to a closure, so `self` and `$this` have no certain class.
        let class = self.own_class();
        let object = match call {
            Call::Function(_) => return None,
            Call::StaticMethod(call) => {
                return match call.class.unparenthesized() {
                    Expression::Identifier(name) => {
                        Some(Receiver::class(self.file.names.get(name), true))
                    }
                    Expression::Self_(_) => Some(Receiver::class(class?.name.as_ref(), true)),
                    Expression::Parent(_) => Some(Receiver::class(
                        class?.direct_parent_class.as_ref()?.as_ref(),
                        true,
                    )),
                    _ => None,
                };
            }
            Call::Method(call) => call.object,
            Call::NullSafeMethod(call) => call.object,
        };
        if let Expression::Instantiation(new) = object.unparenthesized() {
            let Expression::Identifier(name) = new.class.unparenthesized() else {
                return None;
            };
            return Some(Receiver::class(self.file.names.get(name), true));
        }
        if variable(object) == Some(b"$this") {
            return Some(Receiver::class(class?.name.as_ref(), false));
        }
        let native = match this_property(object) {
            Some(property) => self.property_type(class?, property)?,
            None => self.parameter_type(variable(object)?)?,
        };
        // PHP skips a nullsafe call and its arguments on null.
        if matches!(call, Call::NullSafeMethod(_)) && native.accepts_null() {
            return None;
        }
        Some(Receiver {
            classes: named_classes(native)?,
            exact: false,
        })
    }

    fn own_class(&self) -> Option<&ClassLikeMetadata> {
        self.class
            .filter(|_| !self.function.as_ref().is_some_and(|scope| scope.rebindable))
    }

    fn property_type(&self, class: &ClassLikeMetadata, name: &[u8]) -> Option<&TUnion> {
        let name = [b"$", name].concat();
        let declaring = self
            .metadata
            .get_declaring_property_class(class.name.as_ref(), &name)?;
        let property = self
            .metadata
            .get_property(class.name.as_ref(), &name)
            .or_else(|| self.metadata.get_property(declaring.as_ref(), &name))?;
        let is_accessible = !property.read_visibility.is_private()
            || declaring == class.name
            || self
                .metadata
                .get_class_like(declaring.as_ref())
                .is_some_and(|declaring| declaring.kind.is_trait());
        if property.flags.is_static() || !is_accessible {
            return None;
        }
        native_type(&property.type_declaration_metadata, &property.type_metadata)
    }

    fn parameter_type(&self, name: &[u8]) -> Option<&TUnion> {
        let function = self.function.as_ref()?;
        let parameter = function
            .metadata?
            .parameters
            .iter()
            .find(|parameter| parameter.name.0.as_ref() == name)?;
        if parameter.flags.is_by_reference() || parameter.flags.is_variadic() {
            return None;
        }
        let changes = self.changes(function);
        if changes.is_hidden(name) || changes.binds(name) {
            return None;
        }
        native_type(
            &parameter.type_declaration_metadata,
            &parameter.type_metadata,
        )
    }

    /// Whether PHP lets the site call the method, instead of a magic handler or another method.
    fn is_accessible(&self, class: &[u8], method: &[u8]) -> bool {
        let owner = method_owner(self.metadata, class, method);
        let Some(visibility) = self.metadata.get_method_visibility(class, method) else {
            return false;
        };
        let Some(scope) = self.own_class() else {
            return visibility.is_public();
        };
        let scope = scope.name.as_ref();
        if owner.as_deref() == Some(scope) {
            return true;
        }
        // PHP prefers a private method of the calling class over the method of the object.
        let shadowed = self
            .metadata
            .get_method_visibility(scope, method)
            .is_some_and(|visibility| visibility.is_private())
            && method_owner(self.metadata, scope, method).as_deref() == Some(scope);
        !shadowed
            && (visibility.is_public()
                || visibility.is_protected()
                    && owner.is_some_and(|owner| {
                        self.metadata.is_instance_of(&owner, scope)
                            || self.metadata.is_instance_of(scope, &owner)
                    }))
    }
}

/// The class that declares the method itself or takes it from a trait.
fn method_owner(metadata: &CodebaseMetadata, class: &[u8], method: &[u8]) -> Option<Vec<u8>> {
    let mut owner = metadata.get_class_like(class)?;
    let declaring = metadata.get_declaring_method_class(class, method)?;
    while owner.name != declaring
        && let Some(parent) = &owner.direct_parent_class
        && metadata.get_declaring_method_class(parent.as_ref(), method) == Some(declaring)
    {
        owner = metadata.get_class_like(parent.as_ref())?;
    }
    Some(owner.name.as_ref().to_vec())
}

/// The native type when PHPDoc does not give another one.
fn native_type<'a>(
    declared: &'a Option<TypeMetadata>,
    effective: &Option<TypeMetadata>,
) -> Option<&'a TUnion> {
    let declared = &declared.as_ref()?.type_union;
    effective
        .as_ref()
        .is_none_or(|effective| effective.type_union.get_id() == declared.get_id())
        .then_some(declared)
}

fn named_classes(native: &TUnion) -> Option<Vec<Vec<Vec<u8>>>> {
    fn parts(atomic: &TAtomic) -> Option<Vec<Vec<u8>>> {
        let TAtomic::Object(object @ (TObject::Named(_) | TObject::Enum(_))) = atomic else {
            return None;
        };
        let mut classes = vec![object.get_name()?.as_ref().to_vec()];
        for part in atomic.get_intersection_types().into_iter().flatten() {
            classes.extend(parts(part)?);
        }
        Some(classes)
    }
    let classes: Vec<_> = native
        .types
        .iter()
        .filter(|atomic| !atomic.is_null())
        .map(parts)
        .collect::<Option<_>>()?;
    (!classes.is_empty()).then_some(classes)
}

/// The names under which other PHP can refer to `classes`.
pub(super) fn known_names<'a>(
    metadata: &'a CodebaseMetadata,
    classes: &'a BTreeSet<Vec<u8>>,
) -> impl Iterator<Item = &'a [u8]> {
    classes.iter().flat_map(|class| {
        let aliases = metadata
            .get_class_like(class)
            .into_iter()
            .flat_map(|class| class.aliases.iter().map(AsRef::as_ref));
        std::iter::once(class.as_slice()).chain(aliases)
    })
}

impl RejectedCall {
    pub(super) fn verdict(
        &self,
        metadata: &CodebaseMetadata,
        limits: &DeclarationLimits,
    ) -> Verdict {
        // Another declaration of such a class can have no relation to the receiver.
        let merged = self
            .merged
            .iter()
            .filter_map(|class| metadata.get_class_like(class))
            .flat_map(|class| {
                std::iter::once(&class.name)
                    .chain(&class.all_parent_classes)
                    .chain(&class.used_traits)
            })
            .map(|class| class.as_ref().to_vec())
            .collect();
        if limits.is_repeated(&merged) {
            return Verdict::Dismissed;
        }
        let mut unread = false;
        for receiver in &self.receivers {
            match self.receiver_verdict(receiver, metadata, limits) {
                Verdict::Throws => {}
                Verdict::ClassUnread => unread = true,
                Verdict::Dismissed => return Verdict::Dismissed,
            }
        }
        if unread {
            Verdict::ClassUnread
        } else {
            Verdict::Throws
        }
    }

    fn receiver_verdict(
        &self,
        receiver: &[u8],
        metadata: &CodebaseMetadata,
        limits: &DeclarationLimits,
    ) -> Verdict {
        let Some(class) = metadata.get_class_like(receiver) else {
            return Verdict::Dismissed;
        };
        let name = class.name.as_ref();
        let exact = self.exact
            || limits.is_final(name)
            || class.name_span.is_none()
            || metadata.method_is_final(name, &self.method);
        let mut classes = BTreeSet::from([name.to_vec()]);
        if !exact {
            classes.extend(
                metadata
                    .get_all_descendants(name)
                    .iter()
                    .map(|class| class.as_ref().to_vec()),
            );
        }

        let mut declaring = classes.clone();
        declaring.extend(
            class
                .all_parent_classes
                .iter()
                .chain(&class.used_traits)
                .map(|parent| parent.as_ref().to_vec()),
        );
        for class in &classes {
            match metadata.get_declaring_method(class, &self.method) {
                Some(method) if !method.flags.is_magic_method() && self.is_rejected_by(method) => {
                    declaring.extend(
                        metadata
                            .get_declaring_method_class(class, &self.method)
                            .map(|class| class.as_ref().to_vec()),
                    );
                }
                None if class.as_slice() != name
                    && metadata.get_class_like(class).is_some_and(|class| {
                        class.flags.is_abstract()
                            || class.kind.is_interface()
                            || class.kind.is_trait()
                    }) => {}
                _ => return Verdict::Dismissed,
            }
        }
        if limits.is_repeated(&declaring) {
            Verdict::Dismissed
        } else if !exact && limits.can_hide(known_names(metadata, &classes)) {
            Verdict::ClassUnread
        } else {
            Verdict::Throws
        }
    }

    fn is_rejected_by(&self, method: &FunctionLikeMetadata) -> bool {
        let parameters = &method.parameters;
        let is_named = |parameter: &FunctionLikeParameterMetadata, name: &[u8]| {
            parameter.name.0.as_ref().strip_prefix(b"$") == Some(name)
        };
        let Some(null) = &self.null else {
            return parameters.iter().skip(self.positional).any(|parameter| {
                !parameter.flags.has_default()
                    && !parameter.flags.is_variadic()
                    && !self.named.iter().any(|name| is_named(parameter, name))
            });
        };
        let parameter = match null {
            Slot::Position(index) => parameters.get(*index),
            Slot::Name(name) => parameters
                .iter()
                .find(|parameter| !parameter.flags.is_variadic() && is_named(parameter, name)),
        }
        .or_else(|| {
            parameters
                .last()
                .filter(|parameter| parameter.flags.is_variadic())
        });
        // An internal method converts null to a scalar parameter type.
        !method.flags.is_built_in()
            && parameter
                .and_then(|parameter| parameter.type_declaration_metadata.as_ref())
                .is_some_and(|declared| !declared.type_union.accepts_null())
    }
}
