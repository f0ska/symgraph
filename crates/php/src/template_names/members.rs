//! The values of getters and properties that supply a part of a name.
//!
//! Mago resolves the declarations and defaults. Its return types are only the declared ones, and
//! it does not list every write of a property, so the returned and written values come from the
//! syntax here. No code tells whether they are all values, so an unknown one stays beside them.

use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use mago_codex::{identifier::method::MethodIdentifier, metadata::class_like::ClassLikeMetadata};
use mago_syntax::cst::*;

use super::{
    Sites,
    objects::{Classes, Object, contains_code, lower},
    sequences::{
        MAX_SEQUENCES, Member, MemberKind, Part, Sequence, combinations, default_values, either,
        unknown,
    },
    wrappers::{Wrappers, with_classes},
};
use crate::value_origins::promoted_property;

/// The getters and writes in the code read so far.
#[derive(Default)]
pub(super) struct Members {
    /// The returned values of each method without parameters.
    getters: BTreeMap<MethodIdentifier, Vec<Sequence>>,
    /// By the name of the property with `$`.
    writes: BTreeMap<Vec<u8>, Vec<Rc<Write>>>,
}

/// A plain `=` to a property, or a promoted constructor parameter.
struct Write {
    property: Member,
    /// The method whose parameters and `$this` the property and the value can use.
    method: Option<MethodIdentifier>,
    value: Vec<Sequence>,
}

/// A member of a runtime class.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) struct MemberKey {
    runtime: Vec<u8>,
    kind: MemberKind,
    name: Vec<u8>,
    /// The class around the access.
    class: Option<Vec<u8>>,
}

/// The class with a property, which is not a trait, and the class or trait that declares it.
type Slot<'a> = (&'a ClassLikeMetadata, &'a ClassLikeMetadata);

impl Members {
    fn write(&mut self, property: Member, method: Option<MethodIdentifier>, value: Vec<Sequence>) {
        self.writes
            .entry(property.name.clone())
            .or_default()
            .push(Rc::new(Write {
                property,
                method,
                value,
            }));
    }
}

impl<'arena> Sites<'_, '_, 'arena> {
    /// Records a value that a method without parameters returns.
    pub(super) fn returned(&mut self, value: &Expression<'arena>) {
        let Some(method) = self
            .scopes
            .last()
            .filter(|scope| {
                scope
                    .parameters
                    .is_some_and(|list| list.parameters.is_empty())
            })
            .and_then(|scope| scope.method)
        else {
            return;
        };
        let values = self.reader().sequences(value);
        if values != unknown() {
            let getters = &mut self.out.accesses.members.getters;
            getters.entry(method).or_default().extend(values);
        }
    }

    pub(super) fn property_write(&mut self, assignment: &Assignment<'arena>) {
        let Expression::Access(Access::Property(access)) = assignment.lhs.unparenthesized() else {
            return;
        };
        if !assignment.operator.is_assign() {
            return;
        }
        let method = self.scopes.last().and_then(|scope| scope.method);
        let reader = self.reader();
        let Some(property) = reader.property(access) else {
            return;
        };
        let value = reader.sequences(assignment.rhs);
        self.out.accesses.members.write(property, method, value);
    }

    /// Records the parameters that are properties in the constructor just entered.
    pub(super) fn promoted_properties(&mut self, parameters: &FunctionLikeParameterList<'arena>) {
        let method = self.scopes.last().and_then(|scope| scope.method);
        if method.is_none() {
            return;
        }
        for (index, parameter) in parameters.parameters.iter().enumerate() {
            let Some(name) = promoted_property(parameter) else {
                continue;
            };
            let property = Member {
                object: Object::This,
                kind: MemberKind::Property,
                name: [b"$", name].concat(),
                class: self.classes.last().cloned(),
            };
            let value = vec![vec![Part::Parameter(index)]];
            self.out.accesses.members.write(property, method, value);
        }
    }
}

impl<'a> Wrappers<'a> {
    /// Replaces the members in `sequence` with their values. All members of one object take
    /// them for the same runtime class.
    pub(super) fn member_values(&mut self, sequence: &Sequence, this: &Classes) -> Vec<Sequence> {
        let mut objects: Vec<(&Object, Classes, Vec<&Member>)> = Vec::new();
        for part in sequence {
            let Part::Member(member) = part else {
                continue;
            };
            let classes = member.object.classes(this);
            match objects
                .iter_mut()
                .find(|(object, ..)| object.is_same(&member.object))
            {
                Some((_, known, members)) => {
                    *known = known.and(classes);
                    members.push(member);
                }
                None => objects.push((&member.object, classes.clone(), vec![member])),
            }
        }
        let values: Vec<_> = objects
            .iter()
            .map(|(_, classes, members)| self.object_values(classes, members))
            .collect();
        combinations(values, |index| {
            vec![vec![Part::Unknown]; objects[index].2.len()]
        })
        .into_iter()
        .map(|choice| {
            let mut choice: Vec<_> = choice.into_iter().map(Vec::into_iter).collect();
            sequence
                .iter()
                .flat_map(|part| match part {
                    Part::Member(member) => objects
                        .iter()
                        .position(|(object, ..)| object.is_same(&member.object))
                        .and_then(|object| choice[object].next())
                        .unwrap_or_default(),
                    part => vec![part.clone()],
                })
                .collect()
        })
        .collect()
    }

    /// The values that `members` of one object have together, for each of its classes. The same
    /// getter or property has one value.
    fn object_values(&mut self, classes: &Classes, members: &[&Member]) -> Vec<Vec<Sequence>> {
        let open = vec![vec![Part::Unknown]; members.len()];
        let mut found = BTreeSet::from([open.clone()]);
        for class in self.objects.of(classes).iter() {
            let mut different = Vec::new();
            let places: Vec<_> = members
                .iter()
                .map(|member| {
                    let declared = (member.kind, &member.name, self.declarations(class, member));
                    different
                        .iter()
                        .position(|other| *other == declared)
                        .unwrap_or_else(|| {
                            different.push(declared);
                            different.len() - 1
                        })
                })
                .collect();
            let values: Vec<_> = (0..different.len())
                .filter_map(|index| places.iter().position(|place| *place == index))
                .map(|first| self.member(class, members[first]).to_vec())
                .collect();
            found.extend(
                combinations(values, |_| vec![Part::Unknown])
                    .into_iter()
                    .map(|choice| places.iter().map(|&place| choice[place].clone()).collect()),
            );
            if found.len() > MAX_SEQUENCES {
                return vec![open];
            }
        }
        found.into_iter().collect()
    }

    /// The class that has `member` and the one that declares it, which differ for a trait. The
    /// code of different classes can reach the same one.
    fn declarations(
        &self,
        runtime: &'a ClassLikeMetadata,
        member: &Member,
    ) -> Vec<(Vec<u8>, Vec<u8>)> {
        match member.kind {
            MemberKind::Getter => self
                .getters(runtime, member)
                .into_iter()
                .map(|method| {
                    (
                        lower(runtime.name.as_ref()),
                        lower(method.get_class_name().as_ref()),
                    )
                })
                .collect(),
            MemberKind::Property => self
                .slots(runtime, member)
                .into_iter()
                .map(|(owner, declaring)| {
                    (lower(owner.name.as_ref()), lower(declaring.name.as_ref()))
                })
                .collect(),
        }
    }

    /// The known values of `member` in an object of exactly the class `runtime`, and an unknown
    /// one.
    fn member(&mut self, runtime: &'a ClassLikeMetadata, member: &Member) -> Rc<Vec<Sequence>> {
        let key = MemberKey {
            runtime: lower(runtime.name.as_ref()),
            kind: member.kind,
            name: member.name.clone(),
            class: member.class.clone(),
        };
        match self.values.get(&key) {
            Some(Some(values)) => return Rc::clone(values),
            // The value depends on itself.
            Some(None) => return Rc::new(unknown()),
            None => {}
        }
        self.values.insert(key.clone(), None);
        let values = match member.kind {
            MemberKind::Getter => self.getter_values(runtime, member),
            MemberKind::Property => self
                .slots(runtime, member)
                .into_iter()
                .flat_map(|slot| self.slot_values(runtime, slot, &member.name))
                .collect(),
        };
        let values = Rc::new(either([values, unknown()]));
        self.values.insert(key, Some(Rc::clone(&values)));
        values
    }

    /// The classes whose private members the code of `class` uses in an object of `runtime`.
    /// The code of a trait runs in the classes that use it.
    fn scopes(
        &self,
        runtime: &'a ClassLikeMetadata,
        class: Option<&[u8]>,
    ) -> Vec<&'a ClassLikeMetadata> {
        let metadata = self.metadata;
        let Some(class) = class.and_then(|class| metadata.get_class_like(class)) else {
            return Vec::new();
        };
        // The object can be unrelated to the class around the code.
        runtime
            .all_parent_classes
            .iter()
            .filter_map(|name| metadata.get_class_like(name.as_ref()))
            .chain([runtime])
            .filter(|user| contains_code(metadata, user, class))
            .collect()
    }

    /// The methods that `member` can call in an object of exactly the class `runtime`.
    fn getters(
        &self,
        runtime: &'a ClassLikeMetadata,
        member: &Member,
    ) -> BTreeSet<MethodIdentifier> {
        let metadata = self.metadata;
        // The method that the code of `class` runs, when it is private or not as asked for.
        let method = |class: &ClassLikeMetadata, is_private: bool| {
            let visibility = metadata.get_method_visibility(class.name.as_ref(), &member.name)?;
            class
                .declaring_method_ids
                .iter()
                .find(|(name, _)| (name.as_ref() as &[u8]) == member.name)
                .map(|(_, method)| *method)
                .filter(|_| visibility.is_private() == is_private)
        };
        let mut methods: BTreeSet<_> = self
            .scopes(runtime, member.class.as_deref())
            .into_iter()
            .filter_map(|scope| {
                // A private method of an ancestor is not in reach.
                method(scope, true).filter(|method| {
                    metadata
                        .get_class_like(method.get_class_name().as_ref())
                        .is_some_and(|class| contains_code(metadata, scope, class))
                })
            })
            .collect();
        if methods.is_empty() {
            methods.extend(method(runtime, false));
        }
        methods
    }

    fn getter_values(&mut self, runtime: &'a ClassLikeMetadata, member: &Member) -> Vec<Sequence> {
        let mut values = Vec::new();
        for method in self.getters(runtime, member) {
            let returned = self.accesses.members.getters.get(&method).cloned();
            let this = Classes::exactly(&[runtime]).and(&Classes::of_this(Some(method)));
            for value in returned.iter().flatten() {
                values.extend(self.member_values(value, &this));
            }
        }
        values
    }

    /// The properties that `member` can be in an object of exactly the class `runtime`.
    fn slots(&self, runtime: &'a ClassLikeMetadata, member: &Member) -> Vec<Slot<'a>> {
        let metadata = self.metadata;
        let slot = |class: &'a ClassLikeMetadata, is_private: bool| -> Option<Slot<'a>> {
            let declaring =
                metadata.get_declaring_property_class(class.name.as_ref(), &member.name)?;
            let property = metadata.get_property(declaring.as_ref(), &member.name)?;
            (property.read_visibility.is_private() == is_private)
                .then_some((class, metadata.get_class_like(declaring.as_ref())?))
        };
        let mut slots: Vec<_> = self
            .scopes(runtime, member.class.as_deref())
            .into_iter()
            .filter_map(|scope| slot(scope, true))
            .filter(|(scope, declaring)| contains_code(metadata, scope, declaring))
            .collect();
        if slots.is_empty() {
            slots.extend(slot(runtime, false));
        }
        slots
    }

    /// The default and the written values of a property in an object of exactly the class
    /// `runtime`. Reading a static property or one with a hook gives another value.
    fn slot_values(
        &mut self,
        runtime: &'a ClassLikeMetadata,
        (owner, declaring): Slot<'a>,
        name: &[u8],
    ) -> Vec<Sequence> {
        let metadata = self.metadata;
        let property = |class: &[u8]| metadata.get_property(class, name);
        let Some(declared) = property(declaring.name.as_ref()) else {
            return Vec::new();
        };
        // A property keeps the hooks that an ancestor declares for it.
        let inherits_hook = !declared.read_visibility.is_private()
            && runtime
                .all_parent_classes
                .iter()
                .filter_map(|class| property(class.as_ref()))
                .any(|property| {
                    !property.read_visibility.is_private() && !property.hooks.is_empty()
                });
        if declared.flags.is_static() || !declared.hooks.is_empty() || inherits_hook {
            return Vec::new();
        }
        let mut values = match &declared.default_type_metadata {
            // The parameter supplies the default of a promoted property.
            _ if declared.flags.is_promoted_property() => Vec::new(),
            Some(default) => default_values(&default.type_union),
            // Reading a typed property before the first write throws.
            None if declared.flags.has_default()
                || declared.type_declaration_metadata.is_some() =>
            {
                Vec::new()
            }
            None => vec![vec![Part::Literal(String::new())]],
        };
        let writes = self.accesses.members.writes.get(name).cloned();
        for write in writes.iter().flatten() {
            let around = Classes::of_this(write.method);
            let object = &write.property.object;
            let written = Classes::exactly(&[runtime]).and(object.classes(&around));
            let is_written = !self.objects.is_impossible(&written)
                && self
                    .slots(runtime, &write.property)
                    .iter()
                    .any(|slot| slot.0.name == owner.name && slot.1.name == declaring.name);
            if is_written {
                let (object, this) = match object {
                    Object::This => (Object::This, written),
                    Object::Other(known) => (Object::other(known.id.clone(), written), around),
                };
                let value: Vec<_> = write
                    .value
                    .iter()
                    .map(|sequence| with_classes(sequence, &object))
                    .collect();
                values.extend(self.resolve(write.method, &this, &value));
            }
        }
        values
    }
}
