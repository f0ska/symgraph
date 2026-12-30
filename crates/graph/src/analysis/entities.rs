//! Checks that PHP accepts null where the entity mapping lets the database hold it.

use crate::{Evidence, Identity, Locator};

use super::{Finding, Level, Report, Undecided};

/// An entity property that a Doctrine attribute maps to columns of its own table.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct MappedProperty {
    pub locator: Locator,
    /// `Class::$property` with the declaring class.
    pub property: Identity,
    pub class: Identity,
    /// The native types that reject a null which the mapping allows, or the reason the
    /// property cannot be checked.
    pub rejections: Result<Vec<NullRejection>, &'static str>,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum NullRejection {
    /// The type of the property itself.
    Property,
    /// The return type of a method that only returns the property.
    Getter { method: Identity, locator: Locator },
}

pub(super) fn check(evidence: &[Evidence], mut undecided: Vec<Undecided>, report: &mut Report) {
    const CHECK: &str = "entity_nullability";
    let mut examined = 0;
    let mut findings = Vec::new();
    for mapped in evidence.iter().flat_map(|source| &source.mapped_properties) {
        let rejections = match &mapped.rejections {
            Ok(rejections) => rejections,
            Err(reason) => {
                undecided.push(Undecided {
                    reason,
                    locator: Some(mapped.locator.clone()),
                    source: Some(mapped.class.clone()),
                });
                continue;
            }
        };
        examined += 1;
        findings.extend(rejections.iter().map(|rejection| {
            let (reason, source, locator) = match rejection {
                NullRejection::Property => {
                    ("property_rejects_null", &mapped.class, &mapped.locator)
                }
                NullRejection::Getter { method, locator } => {
                    ("getter_rejects_null", method, locator)
                }
            };
            Finding {
                check: CHECK,
                reason,
                level: Level::Possible,
                doubt: Some("null_rows_not_checked"),
                message: None,
                subject: Some(mapped.property.clone()),
                source: Some(source.clone()),
                locator: locator.clone(),
                registration: None,
                template_possibly_unused: false,
            }
        }));
    }
    report.finish_check(CHECK, None, examined, findings, undecided);
}
