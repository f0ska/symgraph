//! The command of a query that a report or an answer suggests.

use serde::{Deserialize, Serialize};
use symgraph_graph::{Query, Suggestion};

/// What a suggested command repeats from the current one, so that it runs unchanged in the same
/// shell and directory.
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Command {
    /// The program as it was called.
    pub(crate) program: String,
    /// The values of the options that select the application, as they were given.
    pub(crate) project: Option<String>,
    pub(crate) console: Option<String>,
    pub(crate) standalone: bool,
}

/// A suggestion as the output shows it.
#[derive(Serialize)]
pub(crate) struct Hint<'a> {
    #[serde(flatten)]
    suggestion: &'a Suggestion,
    command: String,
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
        let subject = &suggestion.subject;
        let (query, subject) = if suggestion.query == Query::Callers {
            ("callers", subject.name.clone())
        } else {
            ("references", crate::application::template_subject(subject))
        };
        let mut words = vec![self.program.clone(), query.to_owned(), subject];
        if self.standalone {
            words.push("--standalone".into());
        }
        for (option, value) in [("--project", &self.project), ("--console", &self.console)] {
            let Some(value) = value else { continue };
            // The option would not accept such a value as a separate word.
            if value.starts_with('-') {
                words.push(format!("{option}={value}"));
            } else {
                words.extend([option.to_owned(), value.clone()]);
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
        let words = |standalone, query, subject| {
            let command = Command {
                program: "./my tools/symgraph".into(),
                project: Some("--odd".into()),
                console: Some("ssh host 'php bin/console'".into()),
                standalone,
            };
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
            words(false, Query::References, template),
            [
                "./my tools/symgraph",
                "references",
                "template:./templates/it's $x.twig",
                "--project=--odd",
                "--console",
                "ssh host 'php bin/console'",
            ]
        );
        assert_eq!(
            words(
                true,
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
