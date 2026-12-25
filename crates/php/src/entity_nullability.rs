//! Doctrine attribute mappings that allow null, compared with native PHP types.

use std::collections::{BTreeMap, BTreeSet};

use mago_codex::{
    identifier::method::MethodIdentifier,
    metadata::{
        CodebaseMetadata,
        attribute::{AttributeArgumentMetadata, AttributeMetadata},
        property::PropertyMetadata,
        ttype::TypeMetadata,
    },
    ttype::expander::{TypeExpansionOptions, expand_union},
};
use mago_database::file::FileId;
use mago_span::{HasSpan, Span};
use mago_syntax::{cst::*, walker::MutWalker};
use symgraph_graph::{Identity, Kind, MappedProperty, NullRejection};

use crate::{SourceLocation, facts, syntax::this_property};

/// The methods of the scanned files whose whole body is `return $this-><property>;`,
/// with the name of that property.
#[derive(Default)]
pub(crate) struct Getters(BTreeMap<(FileId, u32), Vec<u8>>);

impl Getters {
    pub(crate) fn scan<'arena>(&mut self, program: &Program<'arena>) {
        GetterWalker.walk_program(program, self);
    }

    fn property(&self, method: Span) -> Option<Vec<u8>> {
        let name = self.0.get(&(method.file_id, method.start.offset))?;
        Some([b"$", name.as_slice()].concat())
    }
}

struct GetterWalker;

impl<'ast, 'arena> MutWalker<'ast, 'arena, Getters> for GetterWalker {
    fn walk_in_method(&mut self, method: &'ast Method<'arena>, getters: &mut Getters) {
        if !method.modifiers.contains_static()
            && let MethodBody::Concrete(body) = &method.body
            && let [Statement::Return(statement)] = body.statements.as_slice()
            && let Some(property) = statement.value.and_then(this_property)
        {
            let span = method.span();
            getters
                .0
                .insert((span.file_id, span.start.offset), property.to_vec());
        }
    }
}

/// Every mapped single-value property that a file in `application` declares.
pub(crate) fn mapped_properties(
    metadata: &CodebaseMetadata,
    getters: &Getters,
    locations: &BTreeMap<FileId, SourceLocation>,
    application: &BTreeSet<String>,
) -> BTreeSet<MappedProperty> {
    let location = |span: Span| {
        locations
            .get(&span.file_id)
            .filter(|location| application.contains(&location.path))
    };
    let mut rejecting_getters = BTreeMap::<_, Vec<_>>::new();
    for ((owner, _), method) in &metadata.function_likes {
        if !rejects_null(&method.return_type_declaration_metadata) {
            continue;
        }
        if let Some(property) = getters.property(method.span)
            && let Some(declaring) =
                metadata.get_declaring_property_class(owner.as_ref(), &property)
            && let (Some(location), Some(name)) = (location(method.span), method.name_span)
        {
            rejecting_getters
                .entry((declaring.as_ref().to_vec(), property))
                .or_default()
                .push(NullRejection::Getter {
                    method: facts::method_identity(
                        metadata,
                        MethodIdentifier::new(*owner, method.name),
                    ),
                    locator: location.span_locator(name),
                });
        }
    }

    let hooked = hooked_properties(metadata);
    let mut mapped = BTreeSet::new();
    for class in metadata.class_likes.values() {
        for property in class.properties.values() {
            // Mago copies the properties of a trait into the classes that use it.
            let Some(name) = property.name_span.filter(|name| {
                name.file_id == class.span.file_id && class.span.has_offset(name.start.offset)
            }) else {
                continue;
            };
            let Some(location) = location(name) else {
                continue;
            };
            let Some(allows_null) = mapping_allows_null(metadata, property) else {
                continue;
            };
            let key = (
                class.name.as_ref().to_vec(),
                property.name.0.as_ref().to_vec(),
            );
            let rejections = match allows_null {
                Err(UnknownArgument) => Err("mapping_nullable_unknown"),
                Ok(false) => Ok(Vec::new()),
                Ok(true) if has_hook(property, hooked.contains(&key)) => Err("property_hook"),
                Ok(true) if rejects_null(&property.type_declaration_metadata) => {
                    Ok(vec![NullRejection::Property])
                }
                Ok(true) => Ok(rejecting_getters.remove(&key).unwrap_or_default()),
            };
            mapped.insert(MappedProperty {
                locator: location.span_locator(name),
                property: Identity::new(
                    Kind::Property,
                    format!("{}::{}", class.original_name, property.name.0),
                ),
                class: Identity::new(Kind::Class, class.original_name.to_string()),
                rejections,
            });
        }
    }
    mapped
}

/// An absent native type accepts null.
fn rejects_null(declared: &Option<TypeMetadata>) -> bool {
    declared
        .as_ref()
        .is_some_and(|declared| !declared.type_union.accepts_null())
}

/// A property of the same name in a descendant redeclares only a property that is not private.
fn has_hook(property: &PropertyMetadata, in_descendant: bool) -> bool {
    !property.hooks.is_empty() || (in_descendant && !property.read_visibility.is_private())
}

/// Every hooked property under its own class and under each class and trait it can redeclare.
/// `CodebaseMetadata::get_all_descendants` does not lead from a trait to the classes that use it.
fn hooked_properties(metadata: &CodebaseMetadata) -> BTreeSet<(Vec<u8>, Vec<u8>)> {
    let mut hooked = BTreeSet::new();
    for class in metadata.class_likes.values() {
        let names: Vec<_> = class
            .properties
            .values()
            .filter(|property| !property.hooks.is_empty())
            .map(|property| property.name.0.as_ref().to_vec())
            .collect();
        if names.is_empty() {
            continue;
        }
        let mut visited = BTreeSet::new();
        let mut pending = vec![class.name];
        while let Some(name) = pending.pop() {
            if !visited.insert(name) {
                continue;
            }
            hooked.extend(
                names
                    .iter()
                    .map(|property| (name.as_ref().to_vec(), property.clone())),
            );
            if let Some(class) = metadata.class_likes.get(&name) {
                pending.extend(class.direct_parent_class.iter().chain(&class.used_traits));
            }
        }
    }
    hooked
}

/// An attribute argument that Mago does not infer or that has no known parameter.
struct UnknownArgument;

enum Argument {
    Null,
    Boolean(bool),
    Text,
}

/// Returns `None` for a property without a column of its own or with an identifier,
/// whose columns Doctrine never makes nullable.
fn mapping_allows_null(
    metadata: &CodebaseMetadata,
    property: &PropertyMetadata,
) -> Option<Result<bool, UnknownArgument>> {
    let attributes = |name: &'static str| {
        property.attributes.iter().filter(move |attribute| {
            let mapping = attribute.name.as_ref();
            strip_mapping_namespace(mapping)
                .is_some_and(|short| short.eq_ignore_ascii_case(name.as_bytes()))
        })
    };
    if attributes("Id").next().is_some() {
        return None;
    }
    if let Some(column) = attributes("Column").next() {
        return Some(
            nullable(metadata, column)
                .map(|nullable| nullable == Some(true) && !has_simple_array_type(metadata, column)),
        );
    }
    if attributes("ManyToOne").next().is_none() {
        match argument_value(metadata, attributes("OneToOne").next()?, b"mappedBy") {
            Ok(None | Some(Argument::Null)) => {}
            Ok(Some(Argument::Text)) => return None,
            Ok(Some(Argument::Boolean(_))) | Err(UnknownArgument) => {
                return Some(Err(UnknownArgument));
            }
        }
    }
    let columns: Result<Vec<_>, _> = attributes("JoinColumn")
        .map(|column| nullable(metadata, column))
        .collect();
    // Doctrine adds a nullable column when there is none.
    Some(columns.map(|columns| {
        columns.is_empty() || columns.iter().any(|nullable| *nullable != Some(false))
    }))
}

fn strip_mapping_namespace(name: &[u8]) -> Option<&[u8]> {
    const NAMESPACE: &[u8] = b"Doctrine\\ORM\\Mapping\\";
    let (namespace, short) = name.split_at_checked(NAMESPACE.len())?;
    namespace.eq_ignore_ascii_case(NAMESPACE).then_some(short)
}

/// Doctrine converts a database null in a `simple_array` column to an empty array.
/// A column whose type is not inferred does not count.
fn has_simple_array_type(metadata: &CodebaseMetadata, column: &AttributeMetadata) -> bool {
    let Ok(Some(argument)) = argument(metadata, column, b"type") else {
        return false;
    };
    let Some(mut ty) = argument.value_type.clone() else {
        return false;
    };
    // Mago leaves a constant such as `Types::SIMPLE_ARRAY` as a reference.
    expand_union(metadata, &mut ty, &TypeExpansionOptions::default());
    ty.get_single_literal_string_value() == Some(b"simple_array".as_slice())
}

/// The `nullable` argument. `None` means that Doctrine applies the default of the mapping.
fn nullable(
    metadata: &CodebaseMetadata,
    attribute: &AttributeMetadata,
) -> Result<Option<bool>, UnknownArgument> {
    match argument_value(metadata, attribute, b"nullable")? {
        None | Some(Argument::Null) => Ok(None),
        Some(Argument::Boolean(value)) => Ok(Some(value)),
        Some(Argument::Text) => Err(UnknownArgument),
    }
}

fn argument<'a>(
    metadata: &CodebaseMetadata,
    attribute: &'a AttributeMetadata,
    name: &[u8],
) -> Result<Option<&'a AttributeArgumentMetadata>, UnknownArgument> {
    // The installed Doctrine version decides the position of a parameter.
    let constructor = metadata.get_declaring_method(attribute.name.as_ref(), b"__construct");
    let mut found = None;
    for (position, argument) in attribute.arguments.iter().enumerate() {
        let parameter = match &argument.name {
            Some(name) => name.as_ref(),
            None => constructor
                .and_then(|constructor| constructor.parameters.get(position))
                .and_then(|parameter| parameter.name.0.as_ref().strip_prefix(b"$"))
                .ok_or(UnknownArgument)?,
        };
        if parameter == name {
            found = Some(argument);
        }
    }
    Ok(found)
}

fn argument_value(
    metadata: &CodebaseMetadata,
    attribute: &AttributeMetadata,
    name: &[u8],
) -> Result<Option<Argument>, UnknownArgument> {
    let Some(argument) = argument(metadata, attribute, name)? else {
        return Ok(None);
    };
    let ty = argument.value_type.as_ref().ok_or(UnknownArgument)?;
    if ty.is_null() {
        Ok(Some(Argument::Null))
    } else if ty.is_true() || ty.is_false() {
        Ok(Some(Argument::Boolean(ty.is_true())))
    } else if ty.is_string() {
        Ok(Some(Argument::Text))
    } else {
        Err(UnknownArgument)
    }
}
