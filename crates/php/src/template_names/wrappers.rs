//! Calls of the method that composes a name from its parameters.
//!
//! Mago resolves each call. It has no index of the calls of a method and does not tell whether
//! the calls that it found are all of them, so both are decided here.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use mago_allocator::LocalArena;
use mago_analyzer::artifacts::editor::{ExpressionClasses, MethodReference};
use mago_codex::{
    identifier::method::MethodIdentifier,
    metadata::{CodebaseMetadata, class_like::ClassLikeMetadata},
    ttype::{atomic::TAtomic, union::TUnion},
};
use mago_database::file::{File, FileId, FileType};
use mago_names::resolver::NameResolver;
use mago_php_version::PHPVersion;
use mago_span::HasSpan;
use mago_syntax::{cst::*, parser::parse_file};

use super::{
    Origin, Sites, TemplateNames,
    sequences::{MAX_SEQUENCES, Part, Sequence},
};
use crate::{
    SourceLocation,
    arguments::{ArgumentTypes, CallShape, known_strings, metadata_signature},
    resolution::{is_private_method, method_overrides},
};

/// The calls of application methods, and the code that can reach a method in another way.
#[derive(Default)]
pub(super) struct Accesses {
    calls: BTreeMap<MethodIdentifier, Vec<usize>>,
    arguments: Vec<Arguments>,
    /// By each class around the code.
    indirect: BTreeMap<Vec<u8>, Vec<Indirect>>,
}

struct Arguments {
    positional: Vec<Option<Vec<String>>>,
    shape: CallShape<Vec<String>>,
}

/// A callable, or a call whose method Mago does not resolve.
#[derive(Clone)]
struct Indirect {
    /// None is an unknown name.
    method: Option<Vec<u8>>,
    receiver: Receiver,
}

#[derive(Clone)]
enum Receiver {
    Unknown,
    /// A string, which can name a class but holds no object.
    ClassName,
    Classes(Vec<Vec<u8>>),
}

impl<'arena> Sites<'_, '_, 'arena> {
    fn indirect(&mut self, method: Option<&[u8]>, receiver: Receiver) {
        let access = Indirect {
            method: method.map(<[u8]>::to_ascii_lowercase),
            receiver,
        };
        // A closure in the arguments of an anonymous class belongs to the class outside.
        for class in &self.classes {
            self.out
                .accesses
                .indirect
                .entry(class.clone())
                .or_default()
                .push(access.clone());
        }
    }

    pub(super) fn method_call(&mut self, call: &Call<'arena>) {
        let (object, selector) = match call {
            Call::Function(_) => return,
            Call::Method(call) => (call.object, &call.method),
            Call::NullSafeMethod(call) => (call.object, &call.method),
            Call::StaticMethod(call) => (call.class, &call.method),
        };
        let mut resolved = false;
        if let (Some(analysis), Some(types)) = (self.source.analysis, self.source.types()) {
            let references = analysis.methods.at(call.span().to_offset_tuple());
            resolved =
                !references.is_empty() && !references.iter().any(|reference| reference.uncertain);
            let targets: BTreeSet<_> = references
                .iter()
                .flat_map(|reference| targets(analysis.metadata, reference, object))
                .filter(|method| {
                    analysis
                        .metadata
                        .get_method_by_id(method)
                        .is_some_and(|method| method.flags.is_user_defined())
                })
                .collect();
            if !targets.is_empty() {
                let reader = self.reader();
                let (positional, shape) = CallShape::decompose(
                    call.get_argument_list(),
                    |argument| reader.known(argument),
                    Some((
                        analysis.version,
                        types,
                        |_: &Expression<'_>, ty: &TUnion| known_strings(ty),
                    )),
                );
                let accesses = &mut self.out.accesses;
                for target in targets {
                    accesses
                        .calls
                        .entry(target)
                        .or_default()
                        .push(accesses.arguments.len());
                }
                accesses.arguments.push(Arguments { positional, shape });
            }
        }
        if !resolved {
            self.selected(selector, object);
        }
    }

    pub(super) fn callable_reference(&mut self, application: &PartialApplication<'arena>) {
        match application {
            PartialApplication::Function(_) => {}
            PartialApplication::Method(method) => self.selected(&method.method, method.object),
            PartialApplication::StaticMethod(method) => self.selected(&method.method, method.class),
        }
    }

    fn selected(
        &mut self,
        selector: &ClassLikeMemberSelector<'arena>,
        object: &Expression<'arena>,
    ) {
        let method = match selector {
            ClassLikeMemberSelector::Identifier(name) => Some(name.value),
            _ => None,
        };
        self.indirect(method, self.receiver(object));
    }

    /// `[$object, 'method']`.
    pub(super) fn array_callable(
        &mut self,
        elements: &TokenSeparatedSequence<'arena, ArrayElement<'arena>>,
    ) {
        let mut elements = elements.iter();
        let (Some(ArrayElement::Value(object)), Some(ArrayElement::Value(method)), None) =
            (elements.next(), elements.next(), elements.next())
        else {
            return;
        };
        let receiver = self.receiver(object.value);
        if let Some(methods) = self.source.known(method.value) {
            for method in methods {
                self.indirect(Some(method.as_bytes()), receiver.clone());
            }
        } else if self
            .source
            .types()
            .and_then(|types| types.get(method.value))
            .is_none_or(|ty| !ty.types.iter().all(holds_no_string))
        {
            self.indirect(None, receiver);
        }
    }

    /// `'Class::method'`.
    pub(super) fn string_callable(&mut self, expression: &Expression<'arena>) {
        if let Expression::Literal(Literal::String(string)) = expression
            && let Some(value) = string.value
            && let Some(separator) = value.windows(2).position(|bytes| bytes == b"::")
        {
            self.indirect(Some(&value[separator + 2..]), Receiver::ClassName);
        }
    }

    fn receiver(&self, object: &Expression<'arena>) -> Receiver {
        if let Expression::Identifier(name) = object.unparenthesized() {
            return Receiver::Classes(vec![self.source.names.get(name).to_vec()]);
        }
        let Some(ty) = self
            .source
            .types()
            .and_then(|types: ArgumentTypes<'_, 'arena>| types.get(object))
            .filter(|ty| !ty.possibly_undefined())
        else {
            return Receiver::Unknown;
        };
        if let Some(classes) = ExpressionClasses::from_union(object.span().to_offset_tuple(), ty) {
            return if classes.uncertain {
                Receiver::Unknown
            } else {
                Receiver::Classes(
                    classes
                        .classes
                        .iter()
                        .map(|class| class.as_ref().to_vec())
                        .collect(),
                )
            };
        }
        if ty.types.iter().all(holds_no_string) {
            Receiver::Classes(Vec::new())
        } else if ty
            .types
            .iter()
            .all(|atomic| atomic.is_any_string() || holds_no_string(atomic))
        {
            Receiver::ClassName
        } else {
            Receiver::Unknown
        }
    }
}

/// Whether the value is neither a string nor an object.
fn holds_no_string(atomic: &TAtomic) -> bool {
    atomic.is_int()
        || atomic.is_float()
        || atomic.is_bool()
        || atomic.is_null()
        || matches!(atomic, TAtomic::Array(_))
}

/// The declared method and the overrides that the receiver can have.
fn targets(
    metadata: &CodebaseMetadata,
    reference: &MethodReference,
    object: &Expression<'_>,
) -> Vec<MethodIdentifier> {
    let mut targets = vec![reference.method];
    if !is_private_method(metadata, &reference.method) {
        // `static` can be a descendant, unlike a named class.
        let reference = MethodReference {
            static_access: reference.static_access
                && !matches!(object.unparenthesized(), Expression::Static(_)),
            ..*reference
        };
        targets.extend(
            method_overrides(metadata, &reference, object)
                .into_iter()
                .filter(|method| !is_private_method(metadata, method)),
        );
    }
    targets
}

impl Accesses {
    pub(super) fn wrappers<'a>(
        self,
        root: &'a Path,
        metadata: &'a CodebaseMetadata,
        locations: &'a BTreeMap<FileId, SourceLocation>,
        version: PHPVersion,
    ) -> Wrappers<'a> {
        Wrappers {
            accesses: self,
            root,
            metadata,
            locations,
            version,
            read: BTreeSet::new(),
            reachable: BTreeMap::new(),
        }
    }
}

pub(super) struct Wrappers<'a> {
    accesses: Accesses,
    root: &'a Path,
    metadata: &'a CodebaseMetadata,
    locations: &'a BTreeMap<FileId, SourceLocation>,
    version: PHPVersion,
    /// The vendor files whose accesses were added.
    read: BTreeSet<FileId>,
    /// Whether a method can have calls that were not found.
    reachable: BTreeMap<MethodIdentifier, bool>,
}

impl Wrappers<'_> {
    /// Replaces the parameters with the values of each call. A sequence with an unknown part
    /// stays beside them unless the known calls are all calls.
    pub(super) fn resolve(
        &mut self,
        method: MethodIdentifier,
        sequences: Vec<Sequence>,
    ) -> Vec<Sequence> {
        let mut resolved = Vec::new();
        let used: BTreeSet<_> = sequences
            .iter()
            .flatten()
            .filter_map(|part| match part {
                Part::Parameter(index) => Some(*index),
                _ => None,
            })
            .collect();
        let calls = self.values(method, &used);
        let mut is_open = calls.is_empty() || calls.iter().any(Option::is_none);
        for values in calls.into_iter().flatten() {
            for sequence in &sequences {
                resolved.extend(with_values(sequence, &values));
            }
        }
        is_open = is_open || self.is_reachable(method);
        resolved.extend(sequences.into_iter().filter(|sequence| {
            is_open
                || !sequence
                    .iter()
                    .any(|part| matches!(part, Part::Parameter(_)))
        }));
        resolved.sort_by_key(|sequence| format!("{sequence:?}"));
        resolved.dedup();
        resolved
    }

    /// The values of the `used` parameters for each call, or None when a call does not show
    /// them all.
    fn values(
        &self,
        method: MethodIdentifier,
        used: &BTreeSet<usize>,
    ) -> Vec<Option<BTreeMap<usize, Vec<String>>>> {
        let Some(declared) = self.metadata.get_method_by_id(&method) else {
            return Vec::new();
        };
        let signature = metadata_signature(&declared.parameters, self.version);
        self.accesses
            .calls
            .get(&method)
            .into_iter()
            .flatten()
            .map(|call| {
                let arguments = &self.accesses.arguments[*call];
                let bound = arguments
                    .shape
                    .bind(&arguments.positional, signature.as_ref()?)?;
                used.iter()
                    .map(|&index| {
                        let values = if bound.definitely_omitted(index) {
                            let default = declared.parameters.get(index)?.default_type.as_ref()?;
                            known_strings(&default.type_union)?
                        } else {
                            bound.explicit.get(index).copied().flatten()?.clone()
                        };
                        Some((index, values))
                    })
                    .collect()
            })
            .collect()
    }

    fn is_reachable(&mut self, method: MethodIdentifier) -> bool {
        if let Some(&known) = self.reachable.get(&method) {
            return known;
        }
        let reachable = self.can_have_other_calls(method).unwrap_or(true);
        self.reachable.insert(method, reachable);
        reachable
    }

    /// Whether code can call `method` where no call was found. None is unknown.
    fn can_have_other_calls(&mut self, method: MethodIdentifier) -> Option<bool> {
        let metadata = self.metadata;
        let declaring = metadata.get_class_like(method.get_class_name().as_ref())?;
        // PHP calls magic methods itself, and `new` is not in the index.
        if method.get_method_name().as_ref().starts_with(b"__") {
            return Some(true);
        }
        let owners: Vec<_> = if declaring.kind.is_trait() {
            metadata
                .class_likes
                .values()
                .filter(|class| !class.kind.is_trait())
                .filter(|class| class.used_traits.contains(&declaring.name))
                .map(|class| &**class)
                .collect()
        } else {
            vec![declaring]
        };
        if owners.is_empty() {
            return Some(true);
        }

        let mut selectors = BTreeSet::from([method.get_method_name().as_ref().to_vec()]);
        let mut accessible = BTreeSet::from([declaring.name]);
        for owner in &owners {
            if owner.has_incomplete_hierarchy() {
                return Some(true);
            }
            accessible.insert(owner.name);
            // A trait method can have another name and visibility in the class that uses it.
            for (&selector, _) in owner
                .declaring_method_ids
                .iter()
                .filter(|(_, declared)| **declared == method)
            {
                let visibility = metadata
                    .get_method_visibility_by_id(&MethodIdentifier::new(owner.name, selector))?;
                if visibility.is_public() {
                    return Some(true);
                }
                selectors.insert(selector.as_ref().to_vec());
                let mut ancestors = owner
                    .all_parent_classes
                    .iter()
                    .chain(&owner.all_parent_interfaces)
                    .chain(&owner.used_traits);
                if ancestors.any(|ancestor| {
                    metadata
                        .get_method(ancestor.as_ref(), selector.as_ref())
                        .is_some_and(|method| !method.flags.is_user_defined())
                }) {
                    return Some(true);
                }
                if visibility.is_protected() {
                    accessible.extend(owner.all_parent_classes.iter().copied());
                    // Classes that share an ancestor's declaration can call each other's.
                    let declaring = owner.all_parent_classes.iter().filter(|class| {
                        metadata
                            .get_method(class.as_ref(), selector.as_ref())
                            .is_some()
                    });
                    for class in declaring.chain([&owner.name]) {
                        accessible.extend(metadata.get_all_descendants(class.as_ref()));
                    }
                }
            }
        }
        // The code of a trait runs in the class that uses it.
        let traits: Vec<_> = accessible
            .iter()
            .filter_map(|class| metadata.get_class_like(class.as_ref()))
            .flat_map(|class| class.used_traits.iter().copied())
            .collect();
        accessible.extend(traits);

        let is_static = metadata
            .get_method_by_id(&method)?
            .method_metadata
            .as_ref()?
            .is_static;
        for class in accessible {
            let class = metadata.get_class_like(class.as_ref())?;
            if !class.flags.is_user_defined() {
                self.read_vendor(class)?;
            }
            let found = self
                .accesses
                .indirect
                .get(class.name.as_ref() as &[u8])
                .into_iter()
                .flatten()
                .any(|access| {
                    access.method.as_ref().is_none_or(|name| {
                        selectors
                            .iter()
                            .any(|selector| selector.eq_ignore_ascii_case(name))
                    }) && can_hold(metadata, &access.receiver, &owners, is_static)
                });
            if found {
                return Some(true);
            }
        }
        Some(false)
    }

    /// Adds the accesses in the file of a vendor class. Mago analyzes only application code, so
    /// each call there is unresolved.
    fn read_vendor(&mut self, class: &ClassLikeMetadata) -> Option<()> {
        // The classes of PHP itself call no application method by name.
        let Some(location) = self.locations.get(&class.span.file_id) else {
            return Some(());
        };
        if !self.read.insert(class.span.file_id) {
            return Some(());
        }
        let path = self.root.join(&location.path);
        let file = File::read(self.root, &path, FileType::Vendored).ok()?;
        let arena = LocalArena::new();
        let program = parse_file(&arena, &file);
        let names = NameResolver::new(&arena).resolve(program);
        let mut found = TemplateNames::default();
        found.read(program, &names, location, None, Origin::Vendor);
        for (class, accesses) in found.accesses.indirect {
            self.accesses
                .indirect
                .entry(class)
                .or_default()
                .extend(accesses);
        }
        Some(())
    }
}

/// Every name that the values of the parameters give. A parameter has the same value everywhere
/// in one name.
fn with_values(sequence: &Sequence, values: &BTreeMap<usize, Vec<String>>) -> Vec<Sequence> {
    let mut names = vec![sequence.clone()];
    for (&index, values) in values {
        let parameter = Part::Parameter(index);
        if !sequence.contains(&parameter) {
            continue;
        }
        let values = if names.len() * values.len() > MAX_SEQUENCES {
            vec![Part::Unknown]
        } else {
            values.iter().cloned().map(Part::Literal).collect()
        };
        names = names
            .iter()
            .flat_map(|name| {
                values.iter().map(|value| {
                    name.iter()
                        .map(|part| if *part == parameter { value } else { part })
                        .cloned()
                        .collect()
                })
            })
            .collect();
    }
    names
}

/// Whether the receiver can be an object of one of the classes or their descendants.
fn can_hold(
    metadata: &CodebaseMetadata,
    receiver: &Receiver,
    owners: &[&ClassLikeMetadata],
    is_static: bool,
) -> bool {
    let classes = match receiver {
        Receiver::Unknown => return true,
        Receiver::ClassName => return is_static,
        Receiver::Classes(classes) => classes,
    };
    classes.iter().any(|name| {
        let Some(class) = metadata.get_class_like(name.strip_prefix(b"\\").unwrap_or(name)) else {
            return true;
        };
        owners.iter().any(|owner| {
            metadata
                .get_all_descendants(owner.name.as_ref())
                .iter()
                .filter_map(|name| metadata.get_class_like(name.as_ref()))
                .chain([*owner])
                .any(|object| {
                    object.name == class.name
                        || object.all_parent_classes.contains(&class.name)
                        || object.all_parent_interfaces.contains(&class.name)
                        || object.used_traits.contains(&class.name)
                })
        })
    })
}
