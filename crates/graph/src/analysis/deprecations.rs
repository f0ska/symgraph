//! Deprecated PHP uses in application and development code.

use crate::Evidence;

use super::{Level, Report, Undecided, unread_input};

const CHECK: &str = "deprecations";

pub(super) fn check(evidence: &[Evidence], mut undecided: Vec<Undecided>, report: &mut Report) {
    let findings = evidence
        .iter()
        .flat_map(|source| &source.deprecations)
        .map(|issue| issue.finding(CHECK, Level::Deprecated))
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
