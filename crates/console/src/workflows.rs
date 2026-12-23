//! Workflows that the dev container configures.

use serde_json::Value;
use symgraph_graph::Workflow;

use super::{
    CONTAINER, Evidence, entries, exported_name, field,
    wiring::{Service, Services, positional_argument, reference_id, resolve},
};

const CLASSES: [&str; 2] = [
    r"Symfony\Component\Workflow\Workflow",
    r"Symfony\Component\Workflow\StateMachine",
];

/// Reads every workflow, or records one failure when a definition has an unknown shape.
/// Symfony moves a decorated definition to another service ID, so the ID is not used.
pub(super) fn collect(ids: &Services<'_>, evidence: &mut Evidence) {
    let workflows = ids
        .values()
        .filter_map(|service| match service {
            Service::Definition(record) if is_workflow(record) => Some(read_workflow(record, ids)),
            _ => None,
        })
        .collect::<Option<Vec<_>>>();
    match workflows {
        Some(workflows) => evidence.workflows = workflows,
        None => {
            evidence.workflow_failure = Some(CONTAINER.failure("unsupported workflow definition"));
        }
    }
}

fn is_workflow(record: &Value) -> bool {
    field(record, "class").is_some_and(|class| CLASSES.contains(&class.trim_start_matches('\\')))
        && record.get("abstract").and_then(Value::as_bool) != Some(true)
}

fn read_workflow(record: &Value, ids: &Services<'_>) -> Option<Workflow> {
    let (_, definition) = resolve(reference_id(positional_argument(record, 0)?)?, ids)?;
    Some(Workflow {
        name: exported_name(positional_argument(record, 3)?)?,
        places: entries(positional_argument(definition, 0)?)?
            .into_iter()
            .map(|(_, place)| exported_name(place))
            .collect::<Option<_>>()?,
        transitions: entries(positional_argument(definition, 1)?)?
            .into_iter()
            .map(|(_, transition)| {
                let (_, transition) = resolve(reference_id(transition)?, ids)?;
                exported_name(positional_argument(transition, 0)?)
            })
            .collect::<Option<_>>()?,
    })
}
