//! The classes that the object behind a call or a property can have when the code runs.

use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use mago_codex::{
    identifier::method::MethodIdentifier,
    metadata::{CodebaseMetadata, class_like::ClassLikeMetadata},
    ttype::{
        TType,
        atomic::{TAtomic, object::TObject},
        union::TUnion,
    },
};
use mago_database::file::FileId;

/// The object of a getter, a property or a call.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) enum Object {
    /// `$this` of the enclosing method.
    This,
    Other(Rc<Known>),
}

#[derive(Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) struct Known {
    pub(super) id: ObjectId,
    pub(super) classes: Classes,
}

/// Equal ids are the same object, also when the code tells different things about its class.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) struct ObjectId {
    /// The number of calls between the code with this object and the one that is read. The same
    /// variable is another object there.
    pub(super) depth: usize,
    pub(super) file: FileId,
    pub(super) span: (u32, u32),
    /// Empty for an object that is not in a variable.
    pub(super) variable: Vec<u8>,
}

impl ObjectId {
    /// The id of an object that no name reads directly.
    pub(super) fn unnamed() -> Self {
        Self {
            depth: 0,
            file: FileId::zero(),
            span: (0, 0),
            variable: Vec::new(),
        }
    }
}

impl Object {
    pub(super) fn other(id: ObjectId, classes: Classes) -> Self {
        Self::Other(Rc::new(Known { id, classes }))
    }

    pub(super) fn is_same(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::This, Self::This) => true,
            (Self::Other(known), Self::Other(other)) => known.id == other.id,
            _ => false,
        }
    }

    /// What the code tells about the class of the object, where `this` is `$this`.
    pub(super) fn classes<'a>(&'a self, this: &'a Classes) -> &'a Classes {
        match self {
            Self::This => this,
            Self::Other(known) => &known.classes,
        }
    }

    /// The object as the caller of its method sees it. `this` stands for `$this`.
    pub(super) fn in_caller(&self, this: &Self) -> Self {
        match self {
            Self::This => this.clone(),
            Self::Other(known) => Self::other(
                ObjectId {
                    depth: known.id.depth + 1,
                    ..known.id.clone()
                },
                known.classes.clone(),
            ),
        }
    }
}

/// What the code tells about the class of an object. The names are in lower case.
#[derive(Clone, Debug, Default, Eq, Ord, PartialEq, PartialOrd)]
pub(super) struct Classes {
    /// The object is an instance of one class in every entry.
    conditions: Vec<Vec<Vec<u8>>>,
    /// The object has exactly one of these classes.
    exact: Option<BTreeSet<Vec<u8>>>,
}

impl Classes {
    pub(super) fn one_of(classes: Vec<Vec<u8>>) -> Self {
        Self {
            conditions: vec![classes],
            exact: None,
        }
    }

    /// The classes of `$this` in `method`.
    pub(super) fn of_this(method: Option<MethodIdentifier>) -> Self {
        method.map_or_else(Self::default, |method| {
            Self::one_of(vec![lower(method.get_class_name().as_ref())])
        })
    }

    pub(super) fn exactly(classes: &[&ClassLikeMetadata]) -> Self {
        let names = classes.iter().map(|class| lower(class.name.as_ref()));
        Self {
            conditions: Vec::new(),
            exact: Some(names.collect()),
        }
    }

    /// The classes of an object of this type, or None when Mago does not know them all.
    pub(super) fn of_type(ty: &TUnion) -> Option<Self> {
        let conditions = conditions(ty)?;
        (!conditions.is_empty()).then_some(Self {
            conditions,
            exact: None,
        })
    }

    /// The same object, which is also an instance of what `other` requires.
    pub(super) fn and(&self, other: &Self) -> Self {
        let mut both = self.clone();
        for condition in &other.conditions {
            if !both.conditions.contains(condition) {
                both.conditions.push(condition.clone());
            }
        }
        both.exact = match (both.exact, &other.exact) {
            (Some(own), Some(other)) => Some(&own & other),
            (own, other) => own.or_else(|| other.clone()),
        };
        both
    }
}

/// A type that requires more combinations of classes than this tells none.
const MAX_CONDITIONS: usize = 128;

/// The classes that a type requires, as in [`Classes::conditions`]. They are empty for null.
/// Mago lists the classes of `A&B` and `A|B` in the same way, so the type is read here.
fn conditions(ty: &TUnion) -> Option<Vec<Vec<Vec<u8>>>> {
    let mut any: Vec<Vec<Vec<u8>>> = Vec::new();
    for atomic in ty.types.iter().filter(|atomic| !atomic.is_null()) {
        let mut all = match atomic {
            TAtomic::Object(TObject::Named(object)) => vec![vec![lower(object.name.as_ref())]],
            TAtomic::Object(TObject::Enum(object)) => vec![vec![lower(object.name.as_ref())]],
            TAtomic::GenericParameter(parameter) => conditions(&parameter.constraint)?,
            _ => return None,
        };
        for part in atomic.get_intersection_types().unwrap_or_default() {
            all.extend(conditions(&TUnion::from_atomic(part.clone()))?);
        }
        if any.len() * all.len() > MAX_CONDITIONS {
            return None;
        }
        any = if any.is_empty() {
            all
        } else {
            any.iter()
                .flat_map(|first| all.iter().map(move |second| [&first[..], second].concat()))
                .collect()
        };
    }
    Some(any)
}

/// Finds the concrete classes of objects.
pub(super) struct RuntimeClasses<'a> {
    metadata: &'a CodebaseMetadata,
    known: BTreeMap<Classes, Rc<Vec<&'a ClassLikeMetadata>>>,
}

impl<'a> RuntimeClasses<'a> {
    pub(super) fn new(metadata: &'a CodebaseMetadata) -> Self {
        Self {
            metadata,
            known: BTreeMap::new(),
        }
    }

    /// Every class that was read and that an object of `classes` can have.
    pub(super) fn of(&mut self, classes: &Classes) -> Rc<Vec<&'a ClassLikeMetadata>> {
        if let Some(known) = self.known.get(classes) {
            return Rc::clone(known);
        }
        let candidates = match &classes.exact {
            Some(exact) => self.exact(exact).collect(),
            None => classes
                .conditions
                .first()
                .into_iter()
                .flatten()
                .flat_map(|class| instances(self.metadata, class))
                .filter(|class| is_concrete(class))
                .collect::<Vec<_>>(),
        };
        let found: BTreeMap<_, _> = candidates
            .into_iter()
            .filter(|class| self.satisfies(class, classes))
            .map(|class| (class.name, class))
            .collect();
        let found = Rc::new(found.into_values().collect());
        self.known.insert(classes.clone(), Rc::clone(&found));
        found
    }

    /// Whether the code excludes every class of the object. Without an exact class, a class that
    /// was not read stays possible.
    pub(super) fn is_impossible(&self, classes: &Classes) -> bool {
        classes.exact.as_ref().is_some_and(|exact| {
            !self
                .exact(exact)
                .any(|class| self.satisfies(class, classes))
        })
    }

    fn exact(&self, names: &BTreeSet<Vec<u8>>) -> impl Iterator<Item = &'a ClassLikeMetadata> {
        let metadata = self.metadata;
        names
            .iter()
            .filter_map(|name| metadata.get_class_like(name))
    }

    fn satisfies(&self, object: &ClassLikeMetadata, classes: &Classes) -> bool {
        classes.conditions.iter().all(|condition| {
            condition
                .iter()
                .filter_map(|class| self.metadata.get_class_like(class))
                .any(|class| is_a(object, class))
        })
    }
}

/// `class` and its descendants. The descendants of a trait are the classes that use it.
pub(super) fn instances<'a>(
    metadata: &'a CodebaseMetadata,
    class: &[u8],
) -> Vec<&'a ClassLikeMetadata> {
    let Some(class) = metadata.get_class_like(class) else {
        return Vec::new();
    };
    if class.kind.is_trait() {
        return trait_users(metadata, class).collect();
    }
    metadata
        .get_all_descendants(class.name.as_ref())
        .iter()
        .filter_map(|name| metadata.get_class_like(name.as_ref()))
        .chain([class])
        .collect()
}

/// Every class that has the code of `declared`, also through an ancestor or another trait.
pub(super) fn trait_users<'a>(
    metadata: &'a CodebaseMetadata,
    declared: &ClassLikeMetadata,
) -> impl Iterator<Item = &'a ClassLikeMetadata> {
    let name = declared.name;
    metadata
        .class_likes
        .values()
        .map(|class| &**class)
        .filter(move |class| !class.kind.is_trait() && class.used_traits.contains(&name))
}

/// Whether the code of `declaring` is part of `class`, also through a trait. The code of an
/// ancestor and its traits is not, although Mago lists these traits in `used_traits` too.
pub(super) fn contains_code(
    metadata: &CodebaseMetadata,
    class: &ClassLikeMetadata,
    declaring: &ClassLikeMetadata,
) -> bool {
    let mut pending = vec![class];
    // Invalid code can contain traits that use each other.
    let mut read = BTreeSet::new();
    while let Some(class) = pending.pop() {
        if class.name == declaring.name {
            return true;
        }
        if read.insert(class.name) {
            let used = class.direct_trait_names();
            pending.extend(used.filter_map(|name| metadata.get_class_like(name.as_ref())));
        }
    }
    false
}

pub(super) fn is_concrete(class: &ClassLikeMetadata) -> bool {
    !class.kind.is_trait() && !class.kind.is_interface() && !class.flags.is_abstract()
}

/// Whether an object of the class `object` is an instance of `class` or has its code.
fn is_a(object: &ClassLikeMetadata, class: &ClassLikeMetadata) -> bool {
    object.name == class.name
        || object.all_parent_classes.contains(&class.name)
        || object.all_parent_interfaces.contains(&class.name)
        || object.used_traits.contains(&class.name)
}

pub(super) fn lower(name: &[u8]) -> Vec<u8> {
    name.to_ascii_lowercase()
}
