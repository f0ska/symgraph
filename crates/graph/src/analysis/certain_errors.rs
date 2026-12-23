//! Application PHP that throws a PHP `Error` whenever it runs.

use crate::Evidence;

use super::{Level, Report, Undecided};

pub(super) fn check(evidence: &[Evidence], mut undecided: Vec<Undecided>, report: &mut Report) {
    const CHECK: &str = "certain_errors";
    let findings = evidence
        .iter()
        .flat_map(|source| &source.certain_errors)
        .map(|issue| issue.finding(CHECK, Level::Confirmed))
        .collect();
    let examined = evidence
        .iter()
        .map(|source| source.application_files.len())
        .sum();
    undecided.extend(
        evidence
            .iter()
            .flat_map(|source| &source.undecided_errors)
            .cloned(),
    );
    report.finish_check(CHECK, None, examined, findings, undecided);
}
