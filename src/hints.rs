//! The command of a query that a report or an answer suggests.

use serde::Serialize;
use symgraph_graph::{Query, Suggestion};

/// What a suggested command repeats from the current one, so that it runs unchanged in the same
/// shell and directory.
pub(crate) struct Command {
    /// The program as it was called.
    pub(crate) program: String,
    /// The options that select the application, with the values as they were given.
    pub(crate) selection: Vec<(&'static str, String)>,
    pub(crate) php_version: Option<String>,
}

/// A suggestion as the output shows it.
#[derive(Serialize)]
pub(crate) struct Hint<'a> {
    #[serde(flatten)]
    suggestion: &'a Suggestion,
    command: String,
}

/// A report or an answer with the hints in it.
#[derive(Serialize)]
pub(crate) struct WithHints<'a, T> {
    #[serde(flatten)]
    pub(crate) result: &'a T,
    #[serde(rename = "suggestions", skip_serializing_if = "Vec::is_empty")]
    pub(crate) hints: Vec<Hint<'a>>,
}

impl Command {
    pub(crate) fn hints<'a>(&self, suggestions: &'a [Suggestion]) -> Vec<Hint<'a>> {
        suggestions
            .iter()
            .map(|suggestion| Hint {
                suggestion,
                command: self.of(suggestion),
            })
            .collect()
    }

    fn of(&self, suggestion: &Suggestion) -> String {
        let mut words = vec![self.program.clone()];
        let mut options = self.selection.clone();
        if suggestion.query == Query::Callers {
            words.extend(["callers".into(), suggestion.subject.name.clone()]);
            // The cached graph ignores local edits, and this output does not.
            words.push("--standalone".into());
        } else {
            let subject = crate::application::template_subject(&suggestion.subject);
            words.extend(["references".into(), subject]);
            let version = self.php_version.clone();
            options.extend(version.map(|version| ("--php-version", version)));
        }
        for (option, value) in options {
            // The option would not accept such a value as a separate word.
            if value.starts_with('-') {
                words.push(format!("{option}={value}"));
            } else {
                words.extend([option.to_owned(), value]);
            }
        }
        let words: Vec<_> = words.iter().map(|word| quoted(word)).collect();
        words.join(" ")
    }
}

/// Quotes `word` for a POSIX shell where it needs quotes.
fn quoted(word: &str) -> String {
    let is_plain =
        |character: char| character.is_ascii_alphanumeric() || "_-./:=@%+,".contains(character);
    if !word.is_empty() && word.chars().all(is_plain) {
        word.to_owned()
    } else {
        format!("'{}'", word.replace('\'', r"'\''"))
    }
}

#[cfg(test)]
mod tests {
    use symgraph_graph::{Identity, Kind};

    use super::*;

    #[test]
    fn command_repeats_the_selection_with_shell_quotes() {
        let command = Command {
            program: "./my tools/symgraph".into(),
            selection: vec![
                ("--project", "--odd".into()),
                ("--console", "ssh host 'php bin/console'".into()),
            ],
            php_version: Some("8.4".into()),
        };
        let words = |query, subject| {
            let suggestion = Suggestion {
                check: None,
                reason: "reason",
                count: 1,
                query,
                subject,
            };
            shlex::split(&command.of(&suggestion)).unwrap()
        };
        let template = Identity::new(Kind::Template, "templates/it's $x.twig");
        assert_eq!(
            words(Query::References, template),
            [
                "./my tools/symgraph",
                "references",
                "template:./templates/it's $x.twig",
                "--project=--odd",
                "--console",
                "ssh host 'php bin/console'",
                "--php-version",
                "8.4",
            ]
        );
        assert_eq!(
            words(
                Query::Callers,
                Identity::new(Kind::Method, r"App\Mail::send")
            ),
            [
                "./my tools/symgraph",
                "callers",
                r"App\Mail::send",
                "--standalone",
                "--project=--odd",
                "--console",
                "ssh host 'php bin/console'",
            ]
        );
    }
}
