//! Deprecated PHP uses in application and development code.

use crate::{Evidence, Identity, Locator};

use super::{Finding, Level, Report, Undecided, unread_input};

const CHECK: &str = "deprecations";

/// One deprecated use. Equal uses are one finding, so the order of the fields is the report order.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct Deprecation {
    pub locator: Locator,
    pub code: &'static str,
    pub message: String,
    pub source: Identity,
}

pub(super) fn check(evidence: &[Evidence], mut undecided: Vec<Undecided>, report: &mut Report) {
    let findings = evidence
        .iter()
        .flat_map(|source| &source.deprecations)
        .map(|deprecation| Finding {
            check: CHECK,
            reason: deprecation.code,
            level: Level::Deprecated,
            doubt: None,
            message: Some(deprecation.message.clone()),
            subject: None,
            source: Some(deprecation.source.clone()),
            locator: deprecation.locator.clone(),
            registration: None,
        })
        .collect();
    let examined = evidence
        .iter()
        .map(|source| source.application_files.len() + source.development_files)
        .sum();
    undecided.extend(
        evidence
            .iter()
            .flat_map(|source| &source.development_gaps)
            .map(unread_input),
    );
    report.finish_check(CHECK, None, examined, findings, undecided);
}
