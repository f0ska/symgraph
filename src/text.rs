//! Text for the answers, reports and diagnostics that `--json` prints as JSON.
//!
//! Each occurrence, finding and gap is one line that starts with its place if it has one, so that a
//! text search for a path or a name returns the whole record.

use serde_json::{Map, Value};

/// Renders a query answer or an `analyze` report. `offset` is the one of the query.
pub(crate) fn result(value: &Value, offset: usize) -> String {
    if value.get("findings").is_some() {
        report(value)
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
        .chain(list(&answer["registrations"]))
        .flat_map(|occurrence| list(&occurrence["targets"]))
        .find(|target| target["identity"] == *subject)
        .and_then(|target| target.get("declaration"))
        .map(|declaration| format!(" ({})", place(declaration)))
        .unwrap_or_default();
    let total = count(&answer["total"]);
    let unresolved = match count(&answer["unresolved_count"]) {
        0 => String::new(),
        unresolved => format!(", {unresolved} unresolved"),
    };
    text.line(&format!(
        "{} {}{declaration}: {total} total{unresolved}",
        word(&answer["query"]),
        identity(subject),
    ));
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
            words(incomplete)
        ));
    }
    text.section("", occurrences, |entry| occurrence(entry, subject));
    text.section("registrations", list(&answer["registrations"]), |entry| {
        occurrence(entry, subject)
    });
    text.0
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

fn report(report: &Value) -> String {
    const LEVELS: [&str; 3] = ["confirmed", "possible", "deprecated"];
    let mut text = Text::default();
    let total = LEVELS.map(|level| format!("{} {level}", count(&report["total"][level])));
    text.line(&format!(
        "{} ({} environment, PHP {})",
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
        for (index, entry) in list(&check["undecided"]).iter().enumerate() {
            line.push_str(if index == 0 { ", undecided: " } else { ", " });
            line.push_str(&format!(
                "{} {}",
                count(&entry["count"]),
                word(&entry["reason"])
            ));
        }
        text.line(&line);
    }
    let mut findings: Vec<_> = list(&report["findings"]).iter().collect();
    findings.sort_by_key(|finding| LEVELS.iter().position(|level| finding["level"] == *level));
    text.section("", findings, finding);
    text.0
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
    if let Some(failure) = diagnostics.get("twig_unavailable") {
        text.line(&format!("twig unavailable: {}", word(&failure["reason"])));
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
        let name = word(&check["check"]);
        if let Some(failure) = check.get("unavailable") {
            text.line(&format!(
                "{name} unavailable: {} {}",
                word(&failure["producer"]),
                word(&failure["reason"])
            ));
        }
        text.gaps(
            &format!("undecided {name}"),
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
            if let Some(subject) = entry.get("subject") {
                line.push_str(&format!(": {}", identity(subject)));
            }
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
                {"check": "routes", "status": "unavailable", "examined": 0, "undecided": [
                    {"reason": "php_parse_error", "count": 1},
                    {"reason": "route_name_unknown", "count": 4},
                ]},
                {"check": "deprecations", "status": "complete", "examined": 7, "undecided": []},
            ],
        });
        assert_eq!(
            result(&report, 0),
            "\
2 confirmed, 2 possible, 1 deprecated (dev environment, PHP 8.6.0)
routes: unavailable, 0 examined, undecided: 1 php_parse_error, 4 route_name_unknown
deprecations: complete, 7 examined

src/B.php:5: confirmed certain_errors/too-few-arguments in App\\B::run: Too few arguments.
a.html.twig:2: confirmed routes/route_not_loaded: route gone; template possibly unused
src/Order.php:9: possible entity_nullability/property_rejects_null: App\\Order::$note; doubt=null_not_seen
a.html.twig:1: possible templates/template_used_only_by_unused: b.html.twig; doubt=use_not_visible
src/a.php:3: deprecated deprecations/deprecated-method: Call to\\ndeprecated method.
"
        );
    }

    #[test]
    fn answer_marks_candidates_and_uncertain_targets() {
        let subject = json!({"kind": "method", "name": "App\\Store::save"});
        let answer = json!({
            "query": "callers",
            "subject": subject,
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
callers App\\Store::save: 3 total
showing 3-3, the last page

src/run.php:4: App\\run calls App\\Store::save, App\\DbStore::save (src/DbStore.php:8) [candidate, di_supported, possible]
"
        );
        let empty = json!({
            "query": "callers", "subject": subject, "occurrences": [],
            "unresolved_count": 0, "total": 3, "truncated": false,
        });
        assert_eq!(
            result(&empty, 9),
            "callers App\\Store::save: 3 total\n--offset 9 is past the last occurrence\n"
        );
    }

    #[test]
    fn diagnostics_name_failures_and_the_entries_they_leave_out() {
        let data = json!({
            "environment": "dev",
            "execution_mode": "standalone",
            "twig_unavailable": {"producer": "twig", "reason": "Console command failed"},
            "checks": [{
                "check": "routes",
                "unavailable": {"producer": "router", "reason": "Console command failed"},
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
                    "reason": "template_name_dynamic",
                    "locator": {"kind": "twig", "path": "a.html.twig", "line": 4},
                    "subject": {"kind": "file", "name": "b.html.twig"},
                }],
                "undecided_count": 1,
                "undecided_truncated": false,
            }],
        });
        assert_eq!(
            diagnostics(&data),
            "\
environment=dev, execution_mode=standalone
twig unavailable: Console command failed
routes unavailable: router Console command failed
a.html.twig:2: undecided routes: route_name_unknown
undecided routes: twig_export_unavailable
undecided routes: 3 more
a.html.twig:4: undecided templates: template_name_dynamic: b.html.twig
"
        );
    }
}
