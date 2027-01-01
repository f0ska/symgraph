//! Text in code that can name a Twig template.

use std::collections::BTreeSet;
use std::fmt;

use crate::{Identity, Locator};

/// Known text of a name, or a part whose value is not known.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum NamePart {
    Literal(String),
    Unknown,
}

/// A template name as far as the code shows it, normalized as the Twig filesystem loader does.
/// Neighboring parts are never both literal or both unknown.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct NameText(Vec<NamePart>);

impl NameText {
    pub fn new(parts: impl IntoIterator<Item = NamePart>) -> Self {
        Self(normalize(parts))
    }

    /// Reads a string of the Symfony configuration, where `%name%` is a parameter and `%%` is a
    /// percent sign.
    pub fn of_configuration(parts: impl IntoIterator<Item = NamePart>) -> Self {
        Self::new(without_parameters(parts, |_| true))
    }

    /// Reads a string of PHP that Symfony can load as configuration from any place. In a name
    /// that ends in `.twig`, `%name%` is a parameter unless it looks like `sprintf` conversions.
    pub fn of_application(parts: impl IntoIterator<Item = NamePart>) -> Self {
        let parts: Vec<_> = parts.into_iter().collect();
        let text = Self::new(parts.iter().cloned());
        if !text.ends_in_twig() {
            return text;
        }
        Self::new(without_parameters(parts, |name| {
            let is_edge = |character: Option<&Option<char>>| {
                character
                    .copied()
                    .flatten()
                    .is_none_or(|character| character.is_alphanumeric() || character == ')')
            };
            name.len() > 1
                && is_edge(name.first())
                && is_edge(name.last())
                && !name.contains(&Some('/'))
        }))
    }

    pub fn parts(&self) -> &[NamePart] {
        &self.0
    }

    /// The whole name when it has no unknown part.
    pub fn complete(&self) -> Option<&str> {
        match self.0.as_slice() {
            [] => Some(""),
            [NamePart::Literal(text)] => Some(text),
            _ => None,
        }
    }

    pub fn ends_in_twig(&self) -> bool {
        matches!(self.0.last(), Some(NamePart::Literal(text)) if text.ends_with(".twig"))
    }

    fn starts_with_literal(&self) -> bool {
        matches!(self.0.first(), Some(NamePart::Literal(_)))
    }

    /// Whether the text can name a template at all. The argument of a stock call or attribute
    /// that loads a template needs less text than a string anywhere else, and a complete one
    /// is a name whatever its ending.
    pub fn can_name_template(&self, loading_site: bool) -> bool {
        self.ends_in_twig()
            || self.starts_with_literal() && self.names_directory()
            || loading_site
                && (self.complete().is_some() || self.characters().any(char::is_alphanumeric))
    }

    /// The same for vendor code, which contributes only complete names and texts with a known
    /// start and the extension.
    pub fn can_name_template_in_vendor(&self, loading_site: bool) -> bool {
        self.starts_with_literal() && self.ends_in_twig()
            || loading_site && self.complete().is_some()
    }

    /// The literal text before the first unknown part.
    pub(crate) fn literal_start(&self) -> &str {
        match self.0.first() {
            Some(NamePart::Literal(text)) => text,
            _ => "",
        }
    }

    /// The amount of known text. A name with more of it can open fewer templates.
    pub(crate) fn literal_length(&self) -> usize {
        self.characters().count()
    }

    /// Whether some text in the unknown parts gives exactly `name`.
    pub(crate) fn can_equal(&self, name: &str) -> bool {
        matches(&self.0, name, 0, &|end| end == name.len())
    }

    /// Whether some text in the unknown parts gives the start of `name`, where known text at the
    /// end stops at a slash or before a dot.
    pub(crate) fn can_start(&self, name: &str) -> bool {
        matches(&self.0, name, 0, &|end| {
            end == name.len() || name[..end].ends_with('/') || name[end..].starts_with(['/', '.'])
        })
    }

    /// Whether a letter or digit stands before a slash.
    fn names_directory(&self) -> bool {
        self.characters()
            .skip_while(|character| !character.is_alphanumeric())
            .any(|character| character == '/')
    }

    fn characters(&self) -> impl Iterator<Item = char> {
        self.0.iter().flat_map(|part| match part {
            NamePart::Literal(text) => text.chars(),
            NamePart::Unknown => "".chars(),
        })
    }
}

/// Shows `*` for an unknown part.
impl fmt::Display for NameText {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.iter().try_for_each(|part| match part {
            NamePart::Literal(text) => formatter.write_str(text),
            NamePart::Unknown => formatter.write_str("*"),
        })
    }
}

/// A template of the project, or a vendor template under a loader root.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct Template {
    /// Relative to the project, as in the Twig locators of the names in this template.
    pub path: String,
    /// The normalized names for which the loader opens this file.
    pub names: BTreeSet<String>,
    /// A vendor template with one of the names, which the loader would open without this file.
    pub replaces: Option<Locator>,
    /// The container record of the component finder that can open this file by its directory.
    pub component_finder: Option<Locator>,
}

/// Where Symfony UX looks for the template of an anonymous Twig component.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ComponentTemplates {
    /// The start of the template names.
    pub directory: String,
    pub locator: Locator,
}

/// One place that can name a template. A name in a template counts only when that template is
/// used. The path of its locator tells which template of the project it is.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct TemplateName {
    pub text: NameText,
    pub locator: Locator,
    /// Complete names are template arguments of stock Symfony or Twig calls or attributes.
    /// Incomplete names may also come from potential loading sites and match the whole name.
    pub loading_site: bool,
    /// A complete text names only the template with exactly this name, never one that merely
    /// ends with it. Set for vendor code, YAML, XML and Console exports.
    pub exact: bool,
    pub origin: NameOrigin,
}

/// The code or the route that holds a name, as far as the input shows it.
#[derive(Clone, Debug, Default, Eq, Ord, PartialEq, PartialOrd)]
pub enum NameOrigin {
    /// The locator says everything that is known.
    #[default]
    Place,
    /// Analyzed PHP.
    Symbol {
        /// The innermost class, method or function around the name.
        source: Identity,
        callers: NameCallers,
    },
    /// The defaults of the route with this name.
    Route(String),
}

/// The methods and functions that lead to a name in PHP.
#[derive(Clone, Debug, Default, Eq, Ord, PartialEq, PartialOrd)]
pub struct NameCallers {
    /// Whoever runs or calls one of these reaches the name. This is the method in which the name
    /// is written, or the method around the call that gave the name.
    pub called: BTreeSet<Identity>,
    /// Whoever runs one of these can reach the name, but nothing shows which calls of it do. This
    /// is the method around a name with an unknown origin.
    pub run: BTreeSet<Identity>,
}

/// Compares `parts` with `name` from the byte `start`. `accepts` decides on the end of the last
/// literal part. An unknown part at the end stands for all the rest.
fn matches(parts: &[NamePart], name: &str, start: usize, accepts: &dyn Fn(usize) -> bool) -> bool {
    let is_literal = |text: &str, rest: &[NamePart], start: usize| {
        name[start..].starts_with(text) && matches(rest, name, start + text.len(), accepts)
    };
    match parts {
        [] => accepts(start),
        [NamePart::Literal(text), rest @ ..] => is_literal(text, rest, start),
        [NamePart::Unknown] => true,
        [NamePart::Unknown, NamePart::Literal(text), rest @ ..] => {
            // The loader drops an empty directory together with its slash.
            let is_directory = start == 0 || name[..start].ends_with('/');
            text.strip_prefix('/')
                .filter(|_| is_directory)
                .is_some_and(|text| is_literal(text, rest, start))
                || name[start..]
                    .char_indices()
                    .any(|(offset, _)| is_literal(text, rest, start + offset))
        }
        [NamePart::Unknown, rest @ ..] => matches(rest, name, start, accepts),
    }
}

/// Follows `Twig\Loader\FilesystemLoader::normalizeName`. It keeps a slash at the end, because
/// such a text is the start of a name.
fn normalize(parts: impl IntoIterator<Item = NamePart>) -> Vec<NamePart> {
    const MAIN: &str = "@__main__";
    let mut segments = vec![Vec::new()];
    for part in parts {
        match part {
            NamePart::Unknown => push(segments.last_mut().unwrap(), NamePart::Unknown),
            NamePart::Literal(text) => {
                for (index, text) in text.split(['/', '\\']).enumerate() {
                    if index > 0 {
                        segments.push(Vec::new());
                    }
                    push(
                        segments.last_mut().unwrap(),
                        NamePart::Literal(text.to_owned()),
                    );
                }
            }
        }
    }
    let separated = segments.len() > 1;
    let directory = separated && segments.last().is_some_and(Vec::is_empty);
    let mut namespace = (separated && starts_with_at(&segments[0])).then(|| segments.remove(0));

    let mut kept: Vec<Vec<NamePart>> = Vec::new();
    // A `..` after an unknown part removes that part, or a directory before it when the part is
    // empty. Only the namespace before them stays known.
    let mut open_end = false;
    for segment in segments {
        match (segment.as_slice(), kept.last_mut()) {
            ([], _) => {}
            ([NamePart::Literal(text)], _) if text == "." => {}
            ([NamePart::Literal(text)], Some(last))
                if text == ".."
                    && !matches!(&last[..], [NamePart::Literal(last)] if last == "..") =>
            {
                if last.contains(&NamePart::Unknown) {
                    kept = vec![vec![NamePart::Unknown]];
                    open_end = true;
                } else {
                    kept.pop();
                }
            }
            (_, Some(last)) if open_end => {
                for part in segment {
                    push(last, part);
                }
                open_end = false;
            }
            _ => kept.push(segment),
        }
    }
    if namespace
        .as_deref()
        .is_none_or(|namespace| matches!(namespace, [NamePart::Literal(name)] if name == MAIN))
    {
        // Without the main namespace the loader would read the name as a namespaced one.
        namespace = kept
            .first()
            .is_some_and(|first| starts_with_at(first))
            .then(|| vec![NamePart::Literal(MAIN.to_owned())])
            .filter(|_| separated);
    }
    let mut normalized = Vec::new();
    let mut separate = false;
    for segment in namespace.into_iter().chain(kept) {
        if separate {
            push(&mut normalized, NamePart::Literal("/".into()));
        }
        separate = true;
        for part in segment {
            push(&mut normalized, part);
        }
    }
    if directory && !open_end && separate {
        push(&mut normalized, NamePart::Literal("/".into()));
    }
    normalized
}

/// Replaces each `%name%` with an unknown part and each `%%` with a percent sign, as
/// `Symfony\Component\DependencyInjection\ParameterBag\ParameterBag` does. A name that
/// `is_parameter` refuses stays plain text.
fn without_parameters(
    parts: impl IntoIterator<Item = NamePart>,
    is_parameter: impl Fn(&[Option<char>]) -> bool,
) -> Vec<NamePart> {
    // None is an unknown part. It can be in the name of a parameter too.
    let characters: Vec<Option<char>> = parts
        .into_iter()
        .flat_map(|part| match part {
            NamePart::Literal(text) => text.chars().map(Some).collect(),
            NamePart::Unknown => vec![None],
        })
        .collect();
    let mut resolved = Vec::new();
    let mut rest = characters.as_slice();
    while let [first, following @ ..] = rest {
        rest = following;
        let part = match first {
            None => NamePart::Unknown,
            Some('%') => {
                let end = following
                    .iter()
                    .position(|&character| character == Some('%'))
                    .filter(|&end| !following[..end].iter().flatten().any(|c| c.is_whitespace()))
                    .filter(|&end| end == 0 || is_parameter(&following[..end]));
                if let Some(end) = end {
                    rest = &following[end + 1..];
                }
                match end {
                    Some(1..) => NamePart::Unknown,
                    _ => NamePart::Literal("%".into()),
                }
            }
            Some(character) => NamePart::Literal(character.to_string()),
        };
        push(&mut resolved, part);
    }
    resolved
}

fn starts_with_at(segment: &[NamePart]) -> bool {
    matches!(segment.first(), Some(NamePart::Literal(text)) if text.starts_with('@'))
}

fn push(parts: &mut Vec<NamePart>, part: NamePart) {
    match (parts.last_mut(), part) {
        (_, NamePart::Literal(text)) if text.is_empty() => {}
        (Some(NamePart::Literal(last)), NamePart::Literal(text)) => last.push_str(&text),
        (Some(NamePart::Unknown), NamePart::Unknown) => {}
        (_, part) => parts.push(part),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `?` stands for an unknown part.
    fn text(pattern: &str) -> NameText {
        let mut parts = Vec::new();
        for (index, text) in pattern.split('?').enumerate() {
            if index > 0 {
                parts.push(NamePart::Unknown);
            }
            parts.push(NamePart::Literal(text.to_owned()));
        }
        NameText::new(parts)
    }

    #[test]
    fn names_follow_the_normalization_of_the_loader() {
        for (written, normalized) in [
            ("admin\\\\list.html.twig", "admin/list.html.twig"),
            ("/admin/./x/../list.html.twig", "admin/list.html.twig"),
            ("../list.html.twig", "../list.html.twig"),
            ("@__main__/list.html.twig", "list.html.twig"),
            ("@__main__/@list.html.twig", "@__main__/@list.html.twig"),
            ("./@list.html.twig", "@__main__/@list.html.twig"),
            ("@Shop/../list.html.twig", "@Shop/../list.html.twig"),
            ("@Shop//a/../list.html.twig", "@Shop/list.html.twig"),
            ("admin/", "admin/"),
            ("@Shop/", "@Shop/"),
            ("a/?/b", "a/?/b"),
            ("a/?/../b.twig", "?b.twig"),
            ("c/a/x?/../../b.twig", "?b.twig"),
            ("@Shop/a/?/../b.twig", "@Shop/?b.twig"),
        ] {
            assert_eq!(text(written), text(normalized), "{written}");
        }
        assert_eq!(
            text("a/?/../b.twig").parts(),
            [NamePart::Unknown, NamePart::Literal("b.twig".into())]
        );
        assert_eq!(text("a/../b.twig").complete(), Some("b.twig"));
    }

    #[test]
    fn a_name_needs_a_suffix_or_a_directory_outside_a_loading_site() {
        for (written, anywhere, loading) in [
            ("list.html.twig", true, true),
            ("?.html.twig", true, true),
            ("admin/", true, true),
            ("@Shop/?", true, true),
            ("receipt-?", false, true),
            ("?/list", false, true),
            ("./?", false, false),
            ("?", false, false),
            ("list", false, true),
        ] {
            let name = text(written);
            assert_eq!(name.can_name_template(false), anywhere, "{written}");
            assert_eq!(name.can_name_template(true), loading, "{written}");
        }
    }
}
