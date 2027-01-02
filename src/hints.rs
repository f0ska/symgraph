//! The command of a query that a report or an answer suggests.

use serde::{Deserialize, Serialize};
use symgraph_graph::{Kind, Suggestion};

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
    pub(crate) no_config: bool,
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
        let subject = match subject.kind {
            Kind::Template => crate::application::template_subject(subject),
            _ => subject.name.clone(),
        };
        let mut words = vec![self.program.clone(), "usages".into(), subject];
        if let Some(first) = suggestion
            .first_use
            .filter(|&first| first >= crate::DEFAULT_QUERY_LIMIT)
        {
            let offset = first / crate::DEFAULT_QUERY_LIMIT * crate::DEFAULT_QUERY_LIMIT;
            words.extend(["--offset".into(), offset.to_string()]);
        }
        if self.standalone {
            words.push("--standalone".into());
        }
        if self.no_config {
            words.push("--no-config".into());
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
    use symgraph_graph::Identity;

    use super::*;

    #[test]
    fn command_repeats_the_selection_with_shell_quotes() {
        let words = |standalone, subject| {
            let command = Command {
                program: "./my tools/symgraph".into(),
                project: Some("--odd".into()),
                console: Some("ssh host 'php bin/console'".into()),
                standalone,
                no_config: standalone,
            };
            let suggestion = Suggestion {
                check: None,
                reason: "reason",
                count: 1,
                subject,
                first_use: None,
            };
            shlex::split(&command.of(&suggestion)).unwrap()
        };
        let template = Identity::new(Kind::Template, "templates/it's $x.twig");
        assert_eq!(
            words(false, template),
            [
                "./my tools/symgraph",
                "usages",
                "template:./templates/it's $x.twig",
                "--project=--odd",
                "--console",
                "ssh host 'php bin/console'",
            ]
        );
        assert_eq!(
            words(true, Identity::new(Kind::Method, r"App\Mail::send")),
            [
                "./my tools/symgraph",
                "usages",
                r"App\Mail::send",
                "--standalone",
                "--no-config",
                "--project=--odd",
                "--console",
                "ssh host 'php bin/console'",
            ]
        );
    }
}
