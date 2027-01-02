//! Checks that workflow listeners name a configured workflow, place or transition.

use std::collections::BTreeSet;

use super::{Finding, Level, Report, Undecided, listeners::application_registrations};
use crate::Evidence;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Workflow {
    pub name: String,
    pub places: BTreeSet<String>,
    pub transitions: BTreeSet<String>,
}

#[derive(Clone, Copy)]
enum Item {
    Place,
    Transition,
}

impl Item {
    fn of(event_type: &str) -> Option<Self> {
        match event_type {
            "leave" | "enter" | "entered" => Some(Self::Place),
            "guard" | "transition" | "completed" | "announce" => Some(Self::Transition),
            _ => None,
        }
    }

    fn configured(self, workflow: &Workflow) -> &BTreeSet<String> {
        match self {
            Self::Place => &workflow.places,
            Self::Transition => &workflow.transitions,
        }
    }
}

pub(super) const CHECK: &str = "workflows";

pub(super) fn check(evidence: &[Evidence], mut undecided: Vec<Undecided>, report: &mut Report) {
    let unavailable = evidence
        .iter()
        .find_map(|source| source.workflow_failure.clone());
    let workflows: Vec<_> = evidence
        .iter()
        .flat_map(|source| &source.workflows)
        .collect();
    let mut examined = 0;
    let mut findings = Vec::new();
    for registration in application_registrations(evidence) {
        let Some(event) = registration.event.name.strip_prefix("workflow.") else {
            continue;
        };
        match missing(event, &workflows) {
            Err(reason) => undecided.push(Undecided {
                reason,
                locator: Some(registration.locator.clone()),
                source: registration.callable.cloned(),
            }),
            Ok(_) if unavailable.is_some() => {}
            Ok(missing) => {
                examined += 1;
                findings.extend(missing.map(|reason| Finding {
                    check: CHECK,
                    reason,
                    level: Level::Confirmed,
                    doubt: None,
                    message: None,
                    subject: Some(registration.event.clone()),
                    source: registration.callable.cloned(),
                    locator: registration.locator.clone(),
                    registration: Some(registration.console.clone()),
                    template_possibly_unused: false,
                }));
            }
        }
    }
    report.finish_check(CHECK, unavailable, examined, findings, undecided);
}

/// Names what an event key without its `workflow.` prefix needs and the configuration lacks.
fn missing(event: &str, workflows: &[&Workflow]) -> Result<Option<&'static str>, &'static str> {
    if Item::of(event).is_some() {
        return Ok(None);
    }
    // Names can contain dots and event types, so one key can have several readings.
    let mut readings = event
        .match_indices('.')
        .filter_map(|(dot, _)| {
            let rest = &event[dot + 1..];
            let (event_type, item) = rest
                .split_once('.')
                .map_or((rest, None), |(event_type, item)| (event_type, Some(item)));
            Some((&event[..dot], Item::of(event_type)?, item))
        })
        .peekable();
    if readings.peek().is_none() {
        return Err("workflow_event_type_unknown");
    }
    let mut reason = "workflow_not_configured";
    for (name, kind, item) in readings {
        for workflow in workflows.iter().filter(|workflow| workflow.name == name) {
            if item.is_none_or(|item| kind.configured(workflow).contains(item)) {
                return Ok(None);
            }
            // The longest configured name decides, because it is read last.
            reason = match kind {
                Item::Place => "workflow_place_not_configured",
                Item::Transition => "workflow_transition_not_configured",
            };
        }
    }
    Ok(Some(reason))
}
