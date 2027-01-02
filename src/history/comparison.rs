//! Compare the saved report and its coverage without loading application evidence.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::Path;

use serde_json::{Value, json};

use super::Run;

pub(super) fn between(project: &str, from: &Run, to: &Run) -> Value {
    let (disappeared, new, unchanged) = unmatched(findings(from), findings(to), finding_key);

    let (recovered, lost, _) = unmatched(&from.lost_inputs, &to.lost_inputs, loss_key);
    let check_names = checks(from)
        .iter()
        .chain(checks(to))
        .chain(recovered.iter().chain(&lost).copied())
        .filter_map(|entry| entry["check"].as_str())
        .collect::<BTreeSet<_>>();
    let coverage_changes: Vec<_> = check_names
        .into_iter()
        .filter_map(|name| {
            let before = check(from, name);
            let after = check(to, name);
            let recovered: Vec<_> = recovered.iter().filter(|loss| loss["check"] == name).collect();
            let lost: Vec<_> = lost.iter().filter(|loss| loss["check"] == name).collect();
            (!same_coverage(before, after) || !recovered.is_empty() || !lost.is_empty()).then(|| {
                json!({"check": name, "from": before, "to": after, "recovered": recovered, "lost": lost})
            })
        })
        .collect();

    let mut inconclusive = Vec::new();
    let mut categorize = |direction, candidates: Vec<&Value>, missing, present| {
        let mut confirmed = Vec::new();
        for finding in candidates {
            if let Some(coverage) = limitation(finding, missing, present) {
                inconclusive.push(json!({
                    "direction": direction,
                    "finding": finding,
                    "coverage": coverage,
                }));
            } else {
                confirmed.push(finding.clone());
            }
        }
        confirmed
    };
    let new = categorize(
        "new",
        new,
        (from, recovered.as_slice()),
        (to, lost.as_slice()),
    );
    let disappeared = categorize(
        "disappeared",
        disappeared,
        (to, lost.as_slice()),
        (from, recovered.as_slice()),
    );
    let run = |run: &Run| {
        let mut metadata = run.metadata();
        metadata["run_id"] = json!(run.id);
        metadata
    };
    json!({
        "project": project,
        "from": run(from),
        "to": run(to),
        "total": {
            "new": new.len(),
            "disappeared": disappeared.len(),
            "unchanged": unchanged,
            "inconclusive": inconclusive.len(),
        },
        "new": new,
        "disappeared": disappeared,
        "inconclusive": inconclusive,
        "coverage_changes": coverage_changes,
    })
}

fn findings(run: &Run) -> &[Value] {
    run.report["findings"].as_array().expect("validated report")
}

fn checks(run: &Run) -> &[Value] {
    run.report["checks"].as_array().expect("validated report")
}

fn check<'a>(run: &'a Run, name: &str) -> Option<&'a Value> {
    checks(run).iter().find(|check| check["check"] == name)
}

fn same_coverage(before: Option<&Value>, after: Option<&Value>) -> bool {
    fn undecided(check: &Value) -> BTreeMap<&str, u64> {
        check["undecided"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|entry| Some((entry["reason"].as_str()?, entry["count"].as_u64()?)))
            .collect()
    }

    match (before, after) {
        (Some(before), Some(after)) => {
            ["status", "unavailable", "examined"]
                .iter()
                .all(|&field| before[field] == after[field])
                && undecided(before) == undecided(after)
        }
        _ => before == after,
    }
}

/// Pair equal keys in report order. Each original entry occurs in one pair or one unmatched list.
fn unmatched<'a>(
    from: &'a [Value],
    to: &'a [Value],
    key: impl Fn(&Value) -> String,
) -> (Vec<&'a Value>, Vec<&'a Value>, usize) {
    let mut available = BTreeMap::<_, VecDeque<_>>::new();
    for (index, entry) in from.iter().enumerate() {
        available.entry(key(entry)).or_default().push_back(index);
    }
    let mut paired = vec![false; from.len()];
    let mut added = Vec::new();
    for entry in to {
        if let Some(index) = available.get_mut(&key(entry)).and_then(VecDeque::pop_front) {
            paired[index] = true;
        } else {
            added.push(entry);
        }
    }
    let removed: Vec<_> = from
        .iter()
        .zip(paired)
        .filter_map(|(entry, paired)| (!paired).then_some(entry))
        .collect();
    let unchanged = from.len() - removed.len();
    (removed, added, unchanged)
}

fn finding_key(entry: &Value) -> String {
    let mut key = entry.clone();
    if let Some(fields) = key.as_object_mut() {
        fields.remove("template_possibly_unused");
    }
    let listener = matches!(entry["check"].as_str(), Some("workflows" | "event_classes"));
    for field in ["locator", "registration"] {
        if let Some(locator) = key.get_mut(field) {
            normalize_locator(locator, listener);
        }
    }
    for field in ["source", "subject"] {
        let Some(identity) = key.get_mut(field) else {
            continue;
        };
        if matches!(
            identity["kind"].as_str(),
            Some("class" | "method" | "property")
        ) && let Some(name) = identity["name"].as_str()
            && name.starts_with("{anonymous-class:")
        {
            identity["name"] = json!(without_coordinates(name, false));
        }
    }
    if matches!(
        entry["check"].as_str(),
        Some("deprecations" | "certain_errors")
    ) && let Some(message) = key["message"].as_str()
    {
        key["message"] = json!(without_coordinates(message, true));
    }
    key.to_string()
}

fn loss_key(entry: &Value) -> String {
    let mut key = entry.clone();
    if let Some(locator) = key.get_mut("locator") {
        normalize_locator(
            locator,
            entry["reason"] == "listener has no identifiable PHP callable",
        );
    }
    key.to_string()
}

fn normalize_locator(locator: &mut Value, listener: bool) {
    let kind = locator["kind"].as_str();
    let fields: &[_] = match kind {
        Some("php") => &["line", "start", "end"],
        Some("twig" | "config") => &["line"],
        _ => &[],
    };
    if kind == Some("console")
        && listener
        && let Some(path) = locator["path"].as_str()
    {
        locator["path"] = json!(registration_event(path));
    }
    if let Some(locator) = locator.as_object_mut() {
        for field in fields {
            locator.remove(*field);
        }
    }
}

/// The event is a single escaped JSON pointer component, even when its name contains '/'.
fn registration_event(pointer: &str) -> &str {
    pointer
        .rsplit_once('/')
        .filter(|(event, index)| event.starts_with('/') && decimal(index))
        .map_or(pointer, |(event, _)| event)
}

fn decimal(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit())
}

/// Mago formats synthetic names with two trailing decimal coordinates, even when the path
/// itself contains colons. Keep the path, delimiters, and any surrounding symbol text.
fn without_coordinates(text: &str, message: bool) -> String {
    let prefixes = if message {
        &["{anonymous-class:", "{closure:"][..]
    } else {
        &["{anonymous-class:"][..]
    };
    let mut normalized = String::new();
    let mut rest = text;
    while let Some((start, prefix)) = prefixes
        .iter()
        .filter_map(|prefix| rest.find(prefix).map(|start| (start, *prefix)))
        .min_by_key(|&(start, _)| start)
    {
        let body_start = start + prefix.len();
        normalized.push_str(&rest[..body_start]);
        rest = &rest[body_start..];
        if let Some((end, path)) = rest.match_indices('}').find_map(|(end, _)| {
            let (file_and_line, column) = rest[..end].rsplit_once(':')?;
            let (path, line) = file_and_line.rsplit_once(':')?;
            (!path.is_empty() && decimal(line) && decimal(column)).then_some((end, path))
        }) {
            normalized.push_str(path);
            normalized.push_str("::");
            rest = &rest[end..];
        }
        if !message {
            break;
        }
    }
    normalized.push_str(rest);
    normalized
}

fn limitation(
    finding: &Value,
    missing: (&Run, &[&Value]),
    present: (&Run, &[&Value]),
) -> Option<Value> {
    let name = finding["check"].as_str()?;
    for side in [missing.0, present.0] {
        match check(side, name) {
            None => return Some(json!({"run_id": side.id, "reason": "check_absent"})),
            Some(check) if check["status"] == "unavailable" => {
                return Some(json!({
                    "run_id": side.id,
                    "reason": "check_unavailable",
                    "unavailable": check["unavailable"],
                }));
            }
            _ => {}
        }
    }
    [(missing, false), (present, true)]
        .into_iter()
        .find_map(|((run, losses), finding_present)| {
            losses
                .iter()
                .find(|loss| loss["check"] == name && loss_applies(loss, finding, finding_present))
                .map(|loss| json!({"run_id": run.id, "reason": loss["reason"], "input": loss}))
        })
}

fn loss_applies(loss: &Value, finding: &Value, finding_present: bool) -> bool {
    let input = &loss["locator"];
    let place = &finding["locator"];
    let reason = loss["reason"].as_str();
    let source_less_workflow = finding["check"] == "workflows" && finding["source"].is_null();
    if loss.get("event").is_some() {
        let unnamed = reason == Some("listener has no identifiable PHP callable");
        if finding_present && !(unnamed && source_less_workflow) {
            return false;
        }
        let registration = &finding["registration"];
        return input["command"] == registration["command"]
            && input["path"]
                .as_str()
                .zip(registration["path"].as_str())
                .is_some_and(|(input, registration)| {
                    let input = if unnamed {
                        registration_event(input)
                    } else {
                        input
                    };
                    input == registration_event(registration)
                });
    }
    let kind = place["kind"].as_str();
    let path = place["path"].as_str().map(Path::new);
    let input_path = input["path"].as_str().map(Path::new);
    match (finding["check"].as_str(), reason) {
        (
            Some("routes"),
            Some("twig_export_unavailable" | "twig_root_unavailable" | "twig_root_outside_project"),
        ) => !finding_present && kind == Some("twig"),
        (Some("routes"), Some("twig_file_unreadable" | "twig_syntax_error")) => {
            !finding_present && kind == Some("twig") && path == input_path
        }
        (_, Some("class_declaration_unread"))
        | (Some("deprecations"), Some("php_analysis_failed")) => {
            !finding_present && kind == Some("php") && path == input_path
        }
        // The report cannot bound cross-file dependencies within this check.
        _ => !source_less_workflow,
    }
}
