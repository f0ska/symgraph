//! Text for the answers, reports and diagnostics that `--json` prints as JSON.
//!
//! Each occurrence, finding and gap is one line that starts with its place if it has one, so that a
//! text search for a path or a name returns the whole record.

use serde_json::{Map, Value};

use crate::application::changed_files_notice;

/// Renders a query answer or an `analyze` report. `offset` is the one of the query.
pub(crate) fn result(value: &Value, offset: usize) -> String {
    if value.get("findings").is_some() {
        report(value)
    } else if value.get("places").is_some() {
        template_uses(value, offset)
    } else {
        answer(value, offset)
    }
}

fn answer(answer: &Value, offset: usize) -> String {
    let mut text = Text::default();
    let subject = &answer["subject"];
    let occurrences = list(&answer["occurrences"]);
    let declaration = occurrences
        .iter()
        .flat_map(|occurrence| list(&occurrence["targets"]))
        .find(|target| target["identity"] == *subject)
        .and_then(|target| target.get("declaration"))
        .map(|declaration| format!(" ({})", place(declaration)))
        .unwrap_or_default();
    let total = count(&answer["total"]);
    let relations = list(&answer["relations"]);
    let groups: Vec<_> = relations
        .iter()
        .map(|group| format!("{} {}", count(&group["count"]), word(&group["relation"])))
        .collect();
    let groups = match total {
        0 => String::new(),
        _ => format!(" ({})", groups.join(", ")),
    };
    let filter = if answer["filtered"] == true {
        " --arg"
    } else {
        ""
    };
    let unresolved = match count(&answer["unresolved_count"]) {
        0 => String::new(),
        unresolved => format!(", {unresolved} unresolved"),
    };
    text.line(&format!(
        "{}{filter} {}{declaration}: {total} total{groups}{unresolved}",
        word(&answer["query"]),
        identity(subject),
    ));
    text.changed_files(answer);
    let end = offset.saturating_add(occurrences.len());
    if occurrences.is_empty() && total > 0 {
        text.line(&format!("--offset {offset} is past the last occurrence"));
    } else if answer["truncated"] == true {
        text.line(&format!(
            "showing {}-{end}, next page: --offset {end}",
            offset + 1
        ));
    } else if offset > 0 && total > 0 {
        text.line(&format!("showing {}-{end}, the last page", offset + 1));
    }
    let incomplete = list(&answer["incomplete_sources"]);
    if !incomplete.is_empty() {
        text.line(&format!(
            "incomplete sources, matches can be missing: {}",
            incomplete
                .iter()
                .map(incomplete_source)
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    for group in occurrences.chunk_by(|left, right| left["relation"] == right["relation"]) {
        let title = match relations.len() {
            1 => "",
            _ => word(&group[0]["relation"]),
        };
        text.section(title, group, |entry| occurrence(entry, subject));
    }
    text.0
}

fn incomplete_source(incomplete: &Value) -> String {
    let relations = if incomplete["any_relation"] == true {
        "any relation".to_owned()
    } else {
        words(list(&incomplete["relations"]))
    };
    format!("{} ({relations})", word(&incomplete["source"]))
}

fn occurrence(occurrence: &Value, subject: &Value) -> String {
    let targets = list(&occurrence["targets"]);
    let mut line = format!(
        "{}: {} {}",
        place(&occurrence["locator"]),
        identity(&occurrence["source"]),
        word(&occurrence["relation"]),
    );
    for (index, target) in targets.iter().enumerate() {
        line.push_str(if index == 0 { " " } else { ", " });
        line.push_str(&identity(&target["identity"]));
        // The first line of the answer names the declaration of the subject.
        if target["identity"] != *subject
            && let Some(declaration) = target.get("declaration")
        {
            line.push_str(&format!(" ({})", place(declaration)));
        }
        let mut marks = Vec::new();
        if target["role"] == "candidate" {
            marks.push("candidate");
        }
        if target["di_supported"] == true {
            marks.push("di_supported");
        }
        if target["resolution"] != "resolved" {
            marks.push(word(&target["resolution"]));
        }
        push_marks(&mut line, &marks);
    }
    let resolution = word(&occurrence["resolution"]);
    if resolution != "resolved"
        && !targets
            .iter()
            .any(|target| target["resolution"] == resolution)
    {
        // A query for one target leaves out the others, so the uncertainty is theirs.
        push_marks(
            &mut line,
            &[if targets.is_empty() {
                resolution
            } else {
                "other targets possible"
            }],
        );
    }
    if let Some(details) = occurrence["details"].as_object() {
        push_details(&mut line, details);
        for path in list(&occurrence["details"]["dispatch_path"]) {
            line.push_str(&format!(
                "; via {} at {}",
                identity(&path["wrapper"]),
                place(&path["dispatch"])
            ));
            let mut own = path.as_object().cloned().unwrap_or_default();
            own.retain(|name, _| name != "wrapper" && name != "dispatch");
            let mut details = String::new();
            push_details(&mut details, &own);
            if let Some(details) = details.strip_prefix("; ") {
                line.push_str(&format!(" ({details})"));
            }
        }
    }
    line
}

fn push_marks(line: &mut String, marks: &[&str]) {
    if !marks.is_empty() {
        line.push_str(&format!(" [{}]", marks.join(", ")));
    }
}

/// Appends `; name=value, name=value`. The caller renders the dispatch path.
fn push_details(line: &mut String, details: &Map<String, Value>) {
    let details: Vec<_> = details
        .iter()
        .filter(|(name, _)| *name != "dispatch_path")
        .map(|(name, value)| match value.as_str() {
            Some(value) => format!("{name}={value}"),
            None => format!("{name}={value}"),
        })
        .collect();
    if !details.is_empty() {
        line.push_str("; ");
        line.push_str(&details.join(", "));
    }
}

/// Renders the uses of a template. A hint line names the command that continues the answer.
fn template_uses(answer: &Value, offset: usize) -> String {
    let mut text = Text::default();
    let (places, templates) = (list(&answer["places"]), list(&answer["templates"]));
    let (total, template_total) = (count(&answer["total"]), count(&answer["template_total"]));
    let groups: Vec<_> = ["loading_site", "named", "possible"]
        .into_iter()
        .map(|group| format!("{} {group}", count(&answer["groups"][group])))
        .collect();
    let groups = match total {
        0 => String::new(),
        _ => format!(" ({})", groups.join(", ")),
    };
    text.line(&format!(
        "{} {}: {}{groups}, {} in project templates",
        word(&answer["query"]),
        identity(&answer["subject"]),
        counted(total, "place", "places"),
        counted(template_total, "place", "places"),
    ));
    text.changed_files(answer);
    let shown = places.len().max(templates.len());
    let end = offset.saturating_add(shown);
    let range = |list: &[Value]| match list.len() {
        0 => "none".to_owned(),
        count => format!("{}-{}", offset + 1, offset.saturating_add(count)),
    };
    let ranges = if places.len() == templates.len() {
        format!("{} of each list", range(places))
    } else {
        format!(
            "{} of the places and {} in project templates",
            range(places),
            range(templates)
        )
    };
    if shown == 0 && total.max(template_total) > 0 {
        text.line(&format!("--offset {offset} is past the end of both lists"));
    } else if answer["truncated"] == true {
        text.line(&format!("showing {ranges}, next page: --offset {end}"));
    } else if offset > 0 && shown > 0 {
        text.line(&format!("showing {ranges}, the last page"));
    }
    let undecided = reasons(&answer["undecided"]);
    if !undecided.is_empty() {
        text.line(&format!("undecided, matches can be missing: {undecided}"));
    }
    text.hints(answer);
    text.section("", places, template_place);
    text.section("in project templates", templates, |user| {
        let mut line = format!("{}: {}", place(&user["locator"]), word(&user["group"]));
        push_name(&mut line, user);
        if user["template_possibly_unused"] == true {
            line.push_str("; template possibly unused");
        }
        line
    });
    text.0
}

fn counted(count: u64, one: &str, many: &str) -> String {
    format!("{count} {}", if count == 1 { one } else { many })
}

fn template_place(found: &Value) -> String {
    let mut line = format!("{}: {}", place(&found["locator"]), word(&found["group"]));
    if let Some(source) = found.get("source") {
        line.push_str(&format!(" in {}", identity(source)));
    }
    push_name(&mut line, found);
    if let Some(reason) = found["reason"].as_str() {
        line.push_str(&format!("; {reason}"));
    }
    let routes: Vec<_> = list(&found["routes"])
        .iter()
        .map(|route| {
            let name = word(&route["name"]);
            match route.get("controller") {
                // The line already names this method.
                Some(controller) if Some(controller) != found.get("source") => {
                    format!("{name} ({})", identity(controller))
                }
                _ => name.to_owned(),
            }
        })
        .collect();
    if !routes.is_empty() {
        line.push_str(&format!("; routes {}", routes.join(", ")));
    }
    for (index, step) in list(&found["via"]).iter().enumerate() {
        line.push_str(if index == 0 { "; via " } else { ", " });
        line.push_str(&place(&step["locator"]));
        if let Some(name) = step["name"].as_str() {
            line.push_str(&format!(" ({name})"));
        }
    }
    line
}

/// Appends the written name of a use that only can open its template.
fn push_name(line: &mut String, record: &Value) {
    if let Some(name) = record["name"].as_str() {
        line.push_str(&format!("; name={name}"));
    }
}

/// Renders undecided counts as `2 reason, 1 reason`.
fn reasons(counts: &Value) -> String {
    let counts: Vec<_> = list(counts)
        .iter()
        .map(|entry| format!("{} {}", count(&entry["count"]), word(&entry["reason"])))
        .collect();
    counts.join(", ")
}

fn report(report: &Value) -> String {
    const LEVELS: [&str; 3] = ["confirmed", "possible", "deprecated"];
    let mut text = Text::default();
    let total = LEVELS.map(|level| format!("{} {level}", count(&report["total"][level])));
    let run = report["run_id"]
        .as_u64()
        .map_or_else(String::new, |id| format!(" [run {id}]"));
    text.line(&format!(
        "{} ({} environment, PHP {}){run}",
        total.join(", "),
        word(&report["environment"]),
        word(&report["php_version"]),
    ));
    for check in list(&report["checks"]) {
        let mut line = format!(
            "{}: {}, {} examined",
            word(&check["check"]),
            word(&check["status"]),
            count(&check["examined"]),
        );
        let undecided = reasons(&check["undecided"]);
        if !undecided.is_empty() {
            line.push_str(&format!(", undecided: {undecided}"));
        }
        text.line(&line);
        if let Some(failure) = check.get("unavailable") {
            text.line(&format!(
                "{} unavailable: {} {}",
                word(&check["check"]),
                word(&failure["producer"]),
                word(&failure["reason"])
            ));
        }
    }
    text.hints(report);
    let mut findings: Vec<_> = list(&report["findings"]).iter().collect();
    findings.sort_by_key(|finding| LEVELS.iter().position(|level| finding["level"] == *level));
    text.section("", findings, finding);
    text.section("", list(&report["undecided_templates"]), |template| {
        format!(
            "{}: undecided templates/{}: {}",
            place(&template["locator"]),
            word(&template["reason"]),
            identity(&template["subject"]),
        )
    });
    text.0
}

pub(crate) fn history_list(project: &str, runs: &[Value]) -> String {
    let mut text = Text::default();
    text.line(&format!("Analysis history for {project}"));
    for run in runs {
        let branch = run["branch"].as_str().unwrap_or("unknown branch");
        text.line(&format!(
            "run {}  {}  {}  {} confirmed, {} possible, {} deprecated",
            count(&run["run_id"]),
            word(&run["time"]),
            branch,
            count(&run["total"]["confirmed"]),
            count(&run["total"]["possible"]),
            count(&run["total"]["deprecated"]),
        ));
    }
    text.0
}

pub(crate) fn history_report(project: &str, saved: &Value, metadata: &Value) -> String {
    let mut text = Text::default();
    text.line(&format!("Analysis history for {project}"));
    let unknown = |key| metadata[key].as_str().unwrap_or("unknown");
    let changes = match metadata["dirty"].as_bool() {
        Some(true) => "dirty",
        Some(false) => "clean",
        None => "unknown",
    };
    text.line(&format!(
        "{}  branch {}  commit {}  worktree {}  SymGraph {}",
        unknown("time"),
        unknown("branch"),
        unknown("commit"),
        changes,
        unknown("symgraph_version"),
    ));
    text.0.push_str(&report(saved));
    text.0
}

pub(crate) fn history_comparison(comparison: &Value) -> String {
    let mut text = Text::default();
    text.line(&format!(
        "Analysis history for {}",
        word(&comparison["project"])
    ));
    let context = |run: &Value| {
        format!(
            "run {} (PHP {}, SymGraph {})",
            count(&run["run_id"]),
            word(&run["php_version"]),
            word(&run["symgraph_version"]),
        )
    };
    text.line(&format!(
        "From {} to {}",
        context(&comparison["from"]),
        context(&comparison["to"]),
    ));
    let totals = ["new", "disappeared", "unchanged", "inconclusive"]
        .map(|kind| format!("{} {kind}", count(&comparison["total"][kind])));
    text.line(&totals.join(", "));
    text.section("New findings", list(&comparison["new"]), finding);
    text.section(
        "Disappeared findings",
        list(&comparison["disappeared"]),
        finding,
    );
    text.section(
        "Inconclusive findings",
        list(&comparison["inconclusive"]),
        |entry| {
            let coverage = &entry["coverage"];
            let reason = if coverage["unavailable"].is_object() {
                format!(
                    "{} {}",
                    word(&coverage["unavailable"]["producer"]),
                    word(&coverage["unavailable"]["reason"])
                )
            } else if coverage["input"].is_object() {
                coverage_input(&coverage["input"])
            } else {
                word(&coverage["reason"]).to_owned()
            };
            format!(
                "{} ({} inconclusive in run {}: {reason})",
                finding(&entry["finding"]),
                word(&entry["direction"]),
                count(&coverage["run_id"]),
            )
        },
    );
    let changes = list(&comparison["coverage_changes"]);
    if !changes.is_empty() {
        text.0.push('\n');
        text.line("Coverage changes:");
    }
    for change in changes {
        text.line(&format!(
            "{}: {} → {}",
            word(&change["check"]),
            check_coverage(&change["from"]),
            check_coverage(&change["to"]),
        ));
        for (field, label) in [("lost", "lost"), ("recovered", "recovered")] {
            for input in list(&change[field]) {
                text.line(&format!("  {label} {}", coverage_input(input)));
            }
        }
    }
    text.0
}

fn check_coverage(check: &Value) -> String {
    if check.is_null() {
        return "absent".to_owned();
    }
    let mut summary = format!(
        "{}, {} examined",
        word(&check["status"]),
        count(&check["examined"]),
    );
    if let Some(failure) = check.get("unavailable") {
        summary.push_str(&format!(
            " ({} {})",
            word(&failure["producer"]),
            word(&failure["reason"])
        ));
    }
    let undecided = reasons(&check["undecided"]);
    if !undecided.is_empty() {
        summary.push_str(&format!(", undecided: {undecided}"));
    }
    summary
}

fn coverage_input(input: &Value) -> String {
    let mut description = word(&input["reason"]).to_owned();
    if let Some(locator) = input.get("locator") {
        description.push_str(&format!(" at {}", place(locator)));
    }
    if let Some(event) = input.get("event") {
        description.push_str(&format!(" ({})", identity(event)));
    }
    description
}

fn finding(finding: &Value) -> String {
    let locator = &finding["locator"];
    let mut line = format!(
        "{}: {} {}/{}",
        place(locator),
        word(&finding["level"]),
        word(&finding["check"]),
        word(&finding["reason"]),
    );
    // The name of a property already names its class.
    let names_source = word(&finding["subject"]["name"])
        .strip_prefix(word(&finding["source"]["name"]))
        .is_some_and(|member| member.starts_with("::"));
    if !names_source {
        push_source(&mut line, finding);
    }
    if let Some(subject) = finding.get("subject") {
        line.push_str(&format!(": {}", identity(subject)));
    }
    if let Some(message) = finding["message"].as_str() {
        line.push_str(&format!(": {message}"));
    }
    if let Some(doubt) = finding["doubt"].as_str() {
        line.push_str(&format!("; doubt={doubt}"));
    }
    if let Some(registration) = finding.get("registration")
        && registration != locator
    {
        line.push_str(&format!("; registration={}", place(registration)));
    }
    if finding["template_possibly_unused"] == true {
        line.push_str("; template possibly unused");
    }
    line
}

/// Appends the enclosing symbol. A file that the place already names adds nothing.
fn push_source(line: &mut String, record: &Value) {
    if let Some(source) = record.get("source")
        && source["name"] != record["locator"]["path"]
    {
        line.push_str(&format!(" in {}", identity(source)));
    }
}

/// Renders the diagnostics of a query, an `analyze` report or a control command.
pub(crate) fn diagnostics(diagnostics: &Value) -> String {
    let mut text = Text::default();
    let run: Vec<_> = [
        "environment",
        "execution_mode",
        "cache_outcome",
        "daemon_status",
        "reason",
    ]
    .into_iter()
    .filter_map(|name| Some(format!("{name}={}", diagnostics.get(name)?.as_str()?)))
    .collect();
    if !run.is_empty() {
        text.line(&run.join(", "));
    }
    let roots = list(&diagnostics["covered_roots"]);
    if !roots.is_empty() {
        text.line(&format!("covered roots: {}", words(roots)));
    }
    for source in list(&diagnostics["coverage"]) {
        let name = format!(
            "{} ({})",
            word(&source["producer"]),
            words(list(&source["roots"]))
        );
        let mut line = format!("{name}: {} gaps", count(&source["gap_count"]));
        if let Some(counts) = source["counts"].as_object() {
            push_details(&mut line, counts);
        }
        text.line(&line);
        text.gaps(
            &format!("gap {}", word(&source["producer"])),
            source,
            "gaps",
            "gap_count",
        );
    }
    for check in list(&diagnostics["checks"]) {
        text.gaps(
            &format!("undecided {}", word(&check["check"])),
            check,
            "undecided",
            "undecided_count",
        );
    }
    text.0
}

#[derive(Default)]
struct Text(String);

impl Text {
    /// Appends one line. A name or a message cannot break it.
    fn line(&mut self, line: &str) {
        for character in line.chars() {
            if character.is_control() {
                self.0.extend(character.escape_default());
            } else {
                self.0.push(character);
            }
        }
        self.0.push('\n');
    }

    fn section<'a>(
        &mut self,
        title: &str,
        entries: impl IntoIterator<Item = &'a Value>,
        render: impl Fn(&Value) -> String,
    ) {
        for (index, entry) in entries.into_iter().enumerate() {
            if index == 0 {
                self.0.push('\n');
                if !title.is_empty() {
                    self.line(&format!("{title}:"));
                }
            }
            self.line(&render(entry));
        }
    }

    /// Appends one line when files changed after the build that the answer comes from.
    fn changed_files(&mut self, answer: &Value) {
        let changed = count(&answer["changed_files"]);
        if changed > 0 {
            self.line(&changed_files_notice(changed));
        }
    }

    /// Appends one line for each suggested command, which ends the line unchanged.
    fn hints(&mut self, record: &Value) {
        for suggestion in list(&record["suggestions"]) {
            let reason = word(&suggestion["reason"]);
            let check = suggestion["check"].as_str();
            let (one, many) = match (check, reason) {
                (Some("certain_errors" | "deprecations"), _)
                | (Some("entity_nullability"), "getter_rejects_null") => ("method", "methods"),
                (Some("event_classes"), "event_class_not_constructed") => {
                    ("event class", "event classes")
                }
                (_, "vendor_template") => ("vendor template", "vendor templates"),
                (_, "method_without_route") => ("method or function", "methods and functions"),
                _ => ("template", "templates"),
            };
            let count = count(&suggestion["count"]);
            let subjects = counted(count, one, many);
            let check = check.map(|check| format!("{check}/")).unwrap_or_default();
            let first = if count == 1 { "" } else { " for the first" };
            self.line(&format!(
                "hint: {check}{reason}, more about {subjects}, run{first}: {}",
                word(&suggestion["command"])
            ));
        }
    }

    /// Appends the listed entries of `record` and says how many the list leaves out.
    fn gaps(&mut self, title: &str, record: &Value, entries: &str, total: &str) {
        let entries = list(&record[entries]);
        for entry in entries {
            let mut line = String::new();
            if let Some(locator) = entry.get("locator") {
                line.push_str(&format!("{}: ", place(locator)));
            }
            line.push_str(&format!("{title}: {}", word(&entry["reason"])));
            push_source(&mut line, entry);
            self.line(&line);
        }
        let hidden = count(&record[total]).saturating_sub(entries.len() as u64);
        if hidden > 0 {
            self.line(&format!("{title}: {hidden} more"));
        }
    }
}

/// Names an identity in the form that queries accept as a subject, where they accept its kind.
fn identity(identity: &Value) -> String {
    let name = word(&identity["name"]);
    let mut text = match word(&identity["kind"]) {
        kind @ ("service" | "event" | "message") => format!("{kind}:{name}"),
        "route" => format!("route {name}"),
        "template" => format!("template:./{name}"),
        _ => name.to_owned(),
    };
    if let Some(dispatcher) = identity["dispatcher"].as_str() {
        text.push_str(&format!(" on dispatcher {dispatcher}"));
    }
    text
}

fn place(locator: &Value) -> String {
    let path = word(&locator["path"]);
    match locator["line"].as_u64() {
        Some(line) => format!("{path}:{line}"),
        // An empty JSON pointer is the whole export.
        None if path.is_empty() => word(&locator["command"]).to_owned(),
        None => format!("{} {path}", word(&locator["command"])),
    }
}

fn list(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

fn word(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}

fn words(values: &[Value]) -> String {
    values.iter().map(word).collect::<Vec<_>>().join(", ")
}

fn count(value: &Value) -> u64 {
    value.as_u64().unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn report_puts_confirmed_findings_first_and_keeps_each_on_one_line() {
        let report = json!({
            "environment": "dev",
            "php_version": "8.6.0",
            "findings": [
                {
                    "check": "deprecations", "reason": "deprecated-method", "level": "deprecated",
                    "message": "Call to\ndeprecated method.",
                    "source": {"kind": "file", "name": "src/a.php"},
                    "locator": {"kind": "php", "path": "src/a.php", "start": 1, "end": 2, "line": 3},
                },
                {
                    "check": "entity_nullability", "reason": "property_rejects_null",
                    "level": "possible", "doubt": "null_not_seen",
                    "subject": {"kind": "property", "name": "App\\Order::$note"},
                    "source": {"kind": "class", "name": "App\\Order"},
                    "locator": {"kind": "php", "path": "src/Order.php", "start": 1, "end": 2, "line": 9},
                },
                {
                    "check": "certain_errors", "reason": "too-few-arguments", "level": "confirmed",
                    "message": "Too few arguments.",
                    "source": {"kind": "method", "name": "App\\B::run"},
                    "locator": {"kind": "php", "path": "src/B.php", "start": 1, "end": 2, "line": 5},
                },
                {
                    "check": "routes", "reason": "route_not_loaded", "level": "confirmed",
                    "subject": {"kind": "route", "name": "gone"},
                    "source": {"kind": "file", "name": "a.html.twig"},
                    "locator": {"kind": "twig", "path": "a.html.twig", "line": 2},
                    "template_possibly_unused": true,
                },
                {
                    "check": "templates", "reason": "template_used_only_by_unused",
                    "level": "possible", "doubt": "use_not_visible",
                    "subject": {"kind": "file", "name": "b.html.twig"},
                    "source": {"kind": "file", "name": "a.html.twig"},
                    "locator": {"kind": "twig", "path": "a.html.twig", "line": 1},
                },
            ],
            "total": {"confirmed": 2, "possible": 2, "deprecated": 1},
            "checks": [
                {
                    "check": "routes", "status": "unavailable", "examined": 0,
                    "unavailable": {"producer": "router", "reason": "Console command failed"},
                    "undecided": [
                        {"reason": "php_parse_error", "count": 1},
                        {"reason": "route_name_unknown", "count": 4},
                    ],
                },
                {"check": "deprecations", "status": "complete", "examined": 7, "undecided": []},
            ],
            "undecided_templates": [{
                "reason": "template_name_dynamic",
                "locator": {"kind": "php", "path": "src/a.php", "start": 1, "end": 2, "line": 7},
                "subject": {"kind": "file", "name": "c.html.twig"},
            }],
            "suggestions": [{
                "check": "templates", "reason": "template_used_only_by_unused", "count": 1,
                "command": "symgraph usages 'template:./a b.twig' --console 'php c'",
            }, {
                "check": "certain_errors", "reason": "too-few-arguments", "count": 2,
                "command": "symgraph usages 'App\\B::run' --offset 50",
            }, {
                "check": "event_classes", "reason": "event_class_not_constructed", "count": 1,
                "command": "symgraph usages 'App\\Event'",
            }],
        });
        assert_eq!(
            result(&report, 0),
            "\
2 confirmed, 2 possible, 1 deprecated (dev environment, PHP 8.6.0)
routes: unavailable, 0 examined, undecided: 1 php_parse_error, 4 route_name_unknown
routes unavailable: router Console command failed
deprecations: complete, 7 examined
hint: templates/template_used_only_by_unused, more about 1 template, run: symgraph usages 'template:./a b.twig' --console 'php c'
hint: certain_errors/too-few-arguments, more about 2 methods, run for the first: symgraph usages 'App\\B::run' --offset 50
hint: event_classes/event_class_not_constructed, more about 1 event class, run: symgraph usages 'App\\Event'

src/B.php:5: confirmed certain_errors/too-few-arguments in App\\B::run: Too few arguments.
a.html.twig:2: confirmed routes/route_not_loaded: route gone; template possibly unused
src/Order.php:9: possible entity_nullability/property_rejects_null: App\\Order::$note; doubt=null_not_seen
a.html.twig:1: possible templates/template_used_only_by_unused: b.html.twig; doubt=use_not_visible
src/a.php:3: deprecated deprecations/deprecated-method: Call to\\ndeprecated method.

src/a.php:7: undecided templates/template_name_dynamic: c.html.twig
"
        );
    }

    #[test]
    fn answer_marks_candidates_and_uncertain_targets() {
        let subject = json!({"kind": "method", "name": "App\\Store::save"});
        let answer = json!({
            "query": "usages",
            "filtered": true,
            "subject": subject,
            "relations": [{"relation": "calls", "count": 3}],
            "occurrences": [{
                "relation": "calls",
                "source": {"kind": "function", "name": "App\\run"},
                "targets": [
                    {"identity": subject, "resolution": "resolved", "role": "declared"},
                    {
                        "identity": {"kind": "method", "name": "App\\DbStore::save"},
                        "resolution": "possible", "role": "candidate", "di_supported": true,
                        "declaration": {"kind": "php", "path": "src/DbStore.php", "start": 1, "end": 2, "line": 8},
                    },
                ],
                "locator": {"kind": "php", "path": "src/run.php", "start": 1, "end": 2, "line": 4},
                "producer": "php",
                "resolution": "possible",
            }],
            "unresolved_count": 0,
            "total": 3,
            "truncated": false,
        });
        assert_eq!(
            result(&answer, 2),
            "\
usages --arg App\\Store::save: 3 total (3 calls)
showing 3-3, the last page

src/run.php:4: App\\run calls App\\Store::save, App\\DbStore::save (src/DbStore.php:8) [candidate, di_supported, possible]
"
        );
        let empty = json!({
            "query": "usages", "subject": subject, "occurrences": [],
            "relations": [{"relation": "calls", "count": 1}, {"relation": "references", "count": 2}],
            "unresolved_count": 0, "total": 3, "truncated": false, "changed_files": 2,
        });
        assert_eq!(
            result(&empty, 9),
            "usages App\\Store::save: 3 total (1 calls, 2 references)\n2 files changed after the snapshot, run symgraph rebuild or symgraph analyze to include them\n--offset 9 is past the last occurrence\n"
        );
    }

    #[test]
    fn answer_names_its_groups_and_the_relations_of_incomplete_sources() {
        let event = json!({"kind": "event", "name": "order.paid"});
        let occurrence = |relation, source, target, path| {
            json!({
                "relation": relation, "source": source, "resolution": "resolved",
                "targets": [{"identity": target, "resolution": "resolved"}],
                "locator": {"kind": "console", "command": "debug", "path": path},
            })
        };
        let method = |name| json!({"kind": "method", "name": name});
        let mut answer = json!({
            "query": "usages",
            "subject": event,
            "incomplete_sources": [
                {"source": "php", "relations": ["dispatches", "dispatches_message"]},
                {"source": "event_dispatcher", "any_relation": true},
            ],
            "relations": [
                {"relation": "listened_by", "count": 1},
                {"relation": "dispatches", "count": 2},
            ],
            "occurrences": [
                occurrence("listened_by", &event, method("App\\L::on"), "/a"),
                occurrence("dispatches", &method("App\\S::pay"), event.clone(), "/b"),
            ],
            "unresolved_count": 1,
            "total": 3,
            "truncated": true,
        });
        assert_eq!(
            result(&answer, 0),
            "\
usages event:order.paid: 3 total (1 listened_by, 2 dispatches), 1 unresolved
showing 1-2, next page: --offset 2
incomplete sources, matches can be missing: php (dispatches, dispatches_message), event_dispatcher (any relation)

listened_by:
debug /a: event:order.paid listened_by App\\L::on

dispatches:
debug /b: App\\S::pay dispatches event:order.paid
"
        );
        // A page with one of the groups names it too.
        let occurrences = answer["occurrences"].as_array_mut().unwrap();
        occurrences.remove(0);
        assert!(result(&answer, 1).contains("\n\ndispatches:\ndebug /b"));
        answer["relations"] = json!([]);
        answer["occurrences"] = json!([]);
        answer["total"] = json!(0);
        answer["truncated"] = json!(false);
        assert!(
            result(&answer, 0)
                .starts_with("usages event:order.paid: 0 total, 1 unresolved\nincomplete")
        );
    }

    #[test]
    fn uses_of_a_template_show_the_way_from_each_place() {
        let method = |name: &str| json!({"kind": "method", "name": name});
        let php = |line: u32| json!({"kind": "php", "path": "src/a.php", "start": 1, "end": 2, "line": line});
        let twig = |path: &str, line: u32| json!({"kind": "twig", "path": path, "line": line});
        let subject = json!({"kind": "template", "name": "templates/a.twig"});
        let answer = json!({
            "query": "usages",
            "subject": subject,
            "places": [
                {
                    "group": "loading_site", "locator": php(3), "source": method("App\\Page::show"),
                    "routes": [
                        {"name": "page", "controller": method("App\\Page::show")},
                        {"name": "shop", "controller": method("App\\Shop::list")},
                    ],
                    "via": [],
                },
                {
                    "group": "named", "via": [],
                    "locator": {"kind": "console", "command": "debug:router --show-aliases", "path": "/x/defaults/template"},
                    "routes": [{"name": "x"}],
                },
                {
                    "group": "possible", "locator": php(9), "source": method("App\\Mail::send"),
                    "name": "mail/*.twig",
                    "via": [
                        {"locator": twig("templates/mail/b.twig", 4)},
                        {"locator": twig("templates/c.twig", 1), "name": "a*.twig"},
                    ],
                },
                {
                    "group": "possible", "locator": twig("vendor/v.twig", 1),
                    "reason": "vendor_template_overridden", "via": [],
                },
            ],
            "total": 5,
            "groups": {"loading_site": 1, "named": 2, "possible": 2},
            "templates": [
                {"group": "loading_site", "locator": twig("templates/c.twig", 2)},
                {
                    "group": "possible", "locator": twig("templates/c.twig", 1), "name": "a*.twig",
                    "template_possibly_unused": true,
                },
            ],
            "template_total": 2,
            "undecided": [
                {"reason": "router_export_unavailable", "count": 1},
                {"reason": "template_name_unknown", "count": 3},
            ],
            "truncated": true,
            "suggestions": [
                {"reason": "vendor_template", "count": 1, "command": "symgraph usages template:./vendor/v.twig"},
                {"reason": "method_without_route", "count": 2, "command": "symgraph usages 'App\\Mail::send' --standalone"},
            ],
        });
        assert_eq!(
            result(&answer, 0),
            "\
usages template:./templates/a.twig: 5 places (1 loading_site, 2 named, 2 possible), 2 places in project templates
showing 1-4 of the places and 1-2 in project templates, next page: --offset 4
undecided, matches can be missing: 1 router_export_unavailable, 3 template_name_unknown
hint: vendor_template, more about 1 vendor template, run: symgraph usages template:./vendor/v.twig
hint: method_without_route, more about 2 methods and functions, run for the first: symgraph usages 'App\\Mail::send' --standalone

src/a.php:3: loading_site in App\\Page::show; routes page, shop (App\\Shop::list)
debug:router --show-aliases /x/defaults/template: named; routes x
src/a.php:9: possible in App\\Mail::send; name=mail/*.twig; via templates/mail/b.twig:4, templates/c.twig:1 (a*.twig)
vendor/v.twig:1: possible; vendor_template_overridden

in project templates:
templates/c.twig:2: loading_site
templates/c.twig:1: possible; name=a*.twig; template possibly unused
"
        );
        let empty = json!({
            "query": "usages", "subject": subject, "places": [], "total": 0,
            "groups": {"loading_site": 0, "named": 0, "possible": 0},
            "templates": [], "template_total": 0, "undecided": [], "truncated": false,
            "changed_files": 1,
        });
        assert_eq!(
            result(&empty, 7),
            "usages template:./templates/a.twig: 0 places, 0 places in project templates\n1 file changed after the snapshot, run symgraph rebuild or symgraph analyze to include them\n"
        );
    }

    #[test]
    fn diagnostics_name_the_entries_they_leave_out() {
        let data = json!({
            "environment": "dev",
            "execution_mode": "standalone",
            "checks": [{
                "check": "routes",
                "undecided": [{
                    "reason": "route_name_unknown",
                    "locator": {"kind": "twig", "path": "a.html.twig", "line": 2},
                    "source": {"kind": "file", "name": "a.html.twig"},
                }, {"reason": "twig_export_unavailable"}],
                "undecided_count": 5,
                "undecided_truncated": true,
            }, {
                "check": "templates",
                "undecided": [{
                    "reason": "template_name_unknown",
                    "locator": {"kind": "twig", "path": "a.html.twig", "line": 4},
                }],
                "undecided_count": 1,
                "undecided_truncated": false,
            }],
        });
        assert_eq!(
            diagnostics(&data),
            "\
environment=dev, execution_mode=standalone
a.html.twig:2: undecided routes: route_name_unknown
undecided routes: twig_export_unavailable
undecided routes: 3 more
a.html.twig:4: undecided templates: template_name_unknown
"
        );
    }
}
