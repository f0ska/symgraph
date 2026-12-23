//! What the metadata of the read PHP cannot tell about class declarations.

use std::collections::{BTreeMap, BTreeSet};

use mago_database::file::File;
use mago_names::ResolvedNames;
use mago_syntax::cst::*;

#[derive(Default)]
pub(crate) struct DeclarationLimits {
    /// Some PHP could not be read, so it can declare any class.
    unread: bool,
    /// The identifiers in files with a parse error, in lower case.
    broken: BTreeSet<Vec<u8>>,
    classes: BTreeMap<Vec<u8>, Class>,
}

struct Class {
    parents: BTreeSet<Vec<u8>>,
    is_final: bool,
    /// Mago keeps only one of several declarations with the same name.
    repeated: bool,
}

impl DeclarationLimits {
    pub(crate) fn unread(&mut self) {
        self.unread = true;
    }

    pub(crate) fn parse_error(&mut self, file: &File) {
        self.broken.extend(
            file.contents
                .split(|&byte| !(byte.is_ascii_alphanumeric() || byte == b'_' || byte >= 0x80))
                .filter(|identifier| !identifier.is_empty())
                .map(<[u8]>::to_ascii_lowercase),
        );
    }

    /// Records the class declarations of a parsed file, including those under a condition.
    pub(crate) fn declarations<'arena>(
        &mut self,
        statements: &[Statement<'arena>],
        names: &ResolvedNames<'arena>,
    ) {
        for statement in statements {
            match statement {
                Statement::Namespace(namespace) => {
                    self.declarations(namespace.statements().as_slice(), names)
                }
                Statement::Block(block) => self.declarations(block.statements.as_slice(), names),
                Statement::If(branches) => {
                    self.declarations(branches.body.statements(), names);
                    for statements in branches.body.else_if_statements() {
                        self.declarations(statements, names);
                    }
                    if let Some(statements) = branches.body.else_statements() {
                        self.declarations(statements, names);
                    }
                }
                Statement::Class(class) => self.declaration(
                    (names.resolve(&class.name), class.modifiers.contains_final()),
                    (class.extends.as_ref(), class.implements.as_ref()),
                    class.members.as_slice(),
                    names,
                ),
                Statement::Interface(interface) => self.declaration(
                    (names.resolve(&interface.name), false),
                    (interface.extends.as_ref(), None),
                    interface.members.as_slice(),
                    names,
                ),
                Statement::Trait(declared) => self.declaration(
                    (names.resolve(&declared.name), false),
                    (None, None),
                    declared.members.as_slice(),
                    names,
                ),
                Statement::Enum(declared) => self.declaration(
                    (names.resolve(&declared.name), true),
                    (None, declared.implements.as_ref()),
                    declared.members.as_slice(),
                    names,
                ),
                _ => {}
            }
        }
    }

    fn declaration<'arena>(
        &mut self,
        (name, is_final): (Option<&[u8]>, bool),
        (extends, implements): (Option<&Extends<'arena>>, Option<&Implements<'arena>>),
        members: &[ClassLikeMember<'arena>],
        names: &ResolvedNames<'arena>,
    ) {
        let Some(name) = name else {
            return;
        };
        let traits = members.iter().filter_map(|member| match member {
            ClassLikeMember::TraitUse(traits) => Some(traits.trait_names.iter()),
            _ => None,
        });
        let parents = extends
            .into_iter()
            .flat_map(|extends| extends.types.iter())
            .chain(
                implements
                    .into_iter()
                    .flat_map(|implements| implements.types.iter()),
            )
            .chain(traits.flatten())
            .map(|parent| names.get(parent).to_ascii_lowercase());
        self.classes
            .entry(name.to_ascii_lowercase())
            .and_modify(|class| {
                class.repeated = true;
                class.is_final &= is_final;
            })
            .or_insert_with(|| Class {
                parents: BTreeSet::new(),
                is_final,
                repeated: false,
            })
            .parents
            .extend(parents);
    }

    /// Whether PHP that was not analyzed can declare one of `classes` or a class that names it.
    pub(crate) fn can_hide<'a>(&self, mut classes: impl Iterator<Item = &'a [u8]>) -> bool {
        self.unread
            || classes.any(|class| {
                let short = class.rsplit(|&byte| byte == b'\\').next().unwrap_or(class);
                self.broken.contains(short.to_ascii_lowercase().as_slice())
            })
    }

    /// Whether another declaration than the one in the metadata can apply to `classes`, or make
    /// a class their descendant. The names are in lower case.
    pub(crate) fn is_repeated(&self, classes: &BTreeSet<Vec<u8>>) -> bool {
        self.classes.iter().any(|(name, class)| {
            class.repeated && (classes.contains(name) || !class.parents.is_disjoint(classes))
        })
    }

    /// Whether PHP itself forbids a descendant. Mago also takes `@final` for this.
    pub(crate) fn is_final(&self, class: &[u8]) -> bool {
        self.classes
            .get(class.to_ascii_lowercase().as_slice())
            .is_some_and(|class| class.is_final)
    }
}
