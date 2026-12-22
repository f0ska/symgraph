//! Declaration slots and source tracking for plain constructor property writes.

use std::collections::{BTreeMap, btree_map::Entry};

use mago_syntax::cst::FunctionLikeParameter;

pub(crate) fn parameter_slot(slot: usize, parameter: &FunctionLikeParameter<'_>) -> Option<usize> {
    (!parameter.is_reference() && !parameter.is_variadic()).then_some(slot)
}

pub(crate) fn promoted_property<'arena>(
    parameter: &FunctionLikeParameter<'arena>,
) -> Option<&'arena [u8]> {
    if !parameter.is_promoted_property() {
        return None;
    }
    parameter.variable.name.strip_prefix(b"$")
}

/// A missing entry is unwritten. An entry without a slot cannot recover a source.
/// Returns whether the write is the first write or preserves the known slot.
pub(crate) fn write_property<'arena>(
    properties: &mut BTreeMap<&'arena [u8], Option<usize>>,
    name: &'arena [u8],
    slot: Option<usize>,
) -> bool {
    match properties.entry(name) {
        Entry::Vacant(entry) => {
            entry.insert(slot);
            true
        }
        Entry::Occupied(mut entry) => {
            if slot.is_some() && *entry.get() == slot {
                return true;
            }
            entry.insert(None);
            false
        }
    }
}
