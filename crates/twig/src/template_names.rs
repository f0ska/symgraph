//! Strings and composed strings in template code that can name another template.

use std::{iter, ops::Range};

use symgraph_graph::{NamePart, NameText};

use crate::{
    calls,
    lexer::{Located, Token},
};

/// More combinations than this make the operand with several values an unknown part.
const MAX_SEQUENCES: usize = 128;

type Sequence = Vec<NamePart>;

/// An expression whose value can be a template name.
pub(crate) struct Site {
    pub line: u32,
    /// Every value that the expression can have. Empty for `_self` and `null`, which name no
    /// other template.
    pub values: Vec<NameText>,
    /// The expression is the template argument of a stock tag or function.
    pub loading: bool,
    pub ambiguous: bool,
}

/// Reads every string outside comments and text, without a list of tags or functions.
pub(crate) fn sites<'a>(
    tokens: &'a [Located<'a>],
    calls: &'a [Option<calls::Call<'a>>],
) -> (Vec<Site>, Vec<u32>) {
    let mut reader = Reader {
        tokens,
        calls,
        sites: Vec::new(),
        ambiguous_calls: Vec::new(),
    };
    let starts: Vec<_> = (0..tokens.len())
        .filter(|&index| matches!(tokens[index].token, Token::Block | Token::Variable))
        .chain([tokens.len()])
        .collect();
    for tag in starts.windows(2) {
        let content = tag[0] + 1..tag[1];
        if tokens[tag[0]].token == Token::Block {
            reader.tag(content);
        } else {
            reader.scan(content);
        }
    }
    (reader.sites, reader.ambiguous_calls)
}

struct Reader<'a> {
    tokens: &'a [Located<'a>],
    calls: &'a [Option<calls::Call<'a>>],
    sites: Vec<Site>,
    ambiguous_calls: Vec<u32>,
}

/// `a ? b : c`, `a ?: b` or `a ? b`.
struct Ternary {
    /// None when the first branch is the condition too.
    condition: Option<Range<usize>>,
    branches: Vec<Range<usize>>,
}

enum FormatPart {
    Literal(String),
    /// The unchanged text of the argument at this position.
    Argument(usize),
    Unknown,
}

impl<'a> Reader<'a> {
    fn token(&self, index: usize) -> Option<&'a Token<'a>> {
        self.tokens.get(index).map(|located| &located.token)
    }

    /// The tokens between the brackets when `range` is exactly one bracketed group.
    fn group(&self, range: &Range<usize>, bracket: u8) -> Option<Range<usize>> {
        (!range.is_empty()
            && self.token(range.start) == Some(&Token::Open(bracket))
            && calls::close(self.tokens, range.start) + 1 == range.end)
            .then(|| range.start + 1..range.end - 1)
    }

    /// The first position in `range`, outside brackets, that `matches` accepts.
    fn find(&self, range: Range<usize>, matches: impl Fn(usize) -> bool) -> Option<usize> {
        let mut index = range.start;
        while index < range.end {
            if matches(index) {
                return Some(index);
            }
            if let Some(Token::Open(_)) = self.token(index) {
                index = calls::close(self.tokens, index);
            }
            index += 1;
        }
        None
    }

    fn tag(&mut self, content: Range<usize>) {
        let Some(Token::Name(tag)) = self.token(content.start) else {
            return self.scan(content);
        };
        let start = content.start + 1;
        let keywords: &[&[u8]] = match *tag {
            b"include" | b"embed" => &[b"ignore", b"with", b"only"],
            b"import" => &[b"as"],
            b"from" => {
                let source = start..content.end;
                if let Some(end) = calls::from_import_delimiter(self.tokens, source.clone()) {
                    self.load(start..end, false);
                    return self.scan(end..content.end);
                }
                return self.scan(source);
            }
            b"use" => &[b"with"],
            b"extends" => &[],
            b"form_theme" => return self.form_theme(start..content.end),
            _ => return self.scan(start..content.end),
        };
        let end = self.keyword(start..content.end, keywords);
        self.load(start..end, false);
        self.scan(end..content.end);
    }

    /// The position of the first keyword after an expression, or the end of `range`.
    fn keyword(&self, range: Range<usize>, keywords: &[&[u8]]) -> usize {
        self.find(range.start + 1..range.end, |index| {
            matches!(self.token(index), Some(Token::Name(name)) if keywords.contains(name))
                && !matches!(self.token(index - 1), Some(Token::Dot | Token::Pipe))
        })
        .unwrap_or(range.end)
    }

    /// `form_theme form 'a' 'b'` or `form_theme form with ['a', 'b'] only`.
    fn form_theme(&mut self, content: Range<usize>) {
        let with = self.keyword(content.clone(), &[b"with"]);
        if with < content.end {
            self.scan(content.start..with);
            let only = self.keyword(with + 1..content.end, &[b"only"]);
            return self.load(with + 1..only, false);
        }
        let mut start = self.chain(content.clone());
        self.scan(content.start..start);
        while start < content.end {
            let end = self.chain(start..content.end).max(start + 1);
            self.load(start..end, false);
            start = end;
        }
    }

    /// Records the template argument of a stock tag or function.
    fn load(&mut self, mut range: Range<usize>, ambiguous: bool) {
        while let Some(inner) = self.group(&range, b'(') {
            range = inner;
        }
        if let Some(list) = self.group(&range, b'[') {
            for element in calls::elements(self.tokens, list) {
                self.load(element, ambiguous);
            }
        } else if !range.is_empty() {
            self.record(range.clone(), true, ambiguous);
            if ambiguous {
                self.scan(range);
            } else {
                self.scan_text(range);
            }
        }
    }

    fn record(&mut self, range: Range<usize>, loading: bool, ambiguous: bool) {
        self.sites.push(Site {
            line: self.tokens[range.start].line,
            values: self.values(range).into_iter().map(NameText::new).collect(),
            loading,
            ambiguous,
        });
    }

    /// Records every string and composed string of `range`.
    fn scan(&mut self, range: Range<usize>) {
        let mut index = range.start;
        while index < range.end {
            let chain = index..self.chain(index..range.end);
            if self
                .find(chain.clone(), |index| self.is(index, &Token::Concat))
                .is_some()
            {
                self.record(chain.clone(), false, false);
                self.scan_text(chain.clone());
                index = chain.end;
                continue;
            }
            index = match self.token(index) {
                Some(Token::String(_)) => {
                    let text = index..self.format(index).unwrap_or(index + 1);
                    self.record(text.clone(), false, false);
                    self.scan_text(text.clone());
                    text.end
                }
                Some(Token::Open(bracket)) => {
                    let group = index..calls::close(self.tokens, index) + 1;
                    if *bracket == b'"' {
                        self.record(group.clone(), false, false);
                        self.scan_text(group.clone());
                    } else {
                        self.scan(index + 1..group.end - 1);
                    }
                    group.end
                }
                Some(Token::Name(_)) => self.call(index).unwrap_or(index + 1),
                _ => index + 1,
            };
        }
    }

    /// Reads a call of a function that loads a template and returns its end.
    fn call(&mut self, index: usize) -> Option<usize> {
        let call = self.calls[index]?;
        let (position, name): (_, &[u8]) = match call.name {
            b"include" | b"include_only" => (0, b"template"),
            b"source" => (0, b"name"),
            b"block" => (1, b"template"),
            _ => return None,
        };
        let end = calls::close(self.tokens, index + 1);
        let arguments = calls::elements(self.tokens, index + 2..end);
        let template = calls::argument(self.tokens, &arguments, position, name);
        if template.is_some() && call.ambiguous {
            self.ambiguous_calls.push(self.tokens[index].line);
        }
        for argument in arguments {
            match &template {
                Some(template) if template.end == argument.end => {
                    self.load(template.clone(), call.ambiguous)
                }
                _ => self.scan(argument),
            }
        }
        Some(end + 1)
    }

    /// Scans an expression whose own text is recorded already. Strings in a condition or in the
    /// arguments of a call are not part of that text.
    fn scan_text(&mut self, range: Range<usize>) {
        if let Some(ternary) = self.ternary(range.clone()) {
            if let Some(condition) = ternary.condition {
                self.scan(condition);
            }
            for branch in ternary.branches {
                self.scan_text(branch);
            }
            return;
        }
        if self.chain(range.clone()) != range.end {
            return self.scan(range);
        }
        for operand in self.split(range, &Token::Concat) {
            let Some(terms) = self.terms(operand.clone()) else {
                self.scan(operand);
                continue;
            };
            for term in terms {
                if let Some(inner) = self.group(&term, b'(') {
                    self.scan_text(inner);
                } else if let Some(parts) = self.group(&term, b'"') {
                    for part in self.interpolated(parts) {
                        self.scan_text(part);
                    }
                } else if let Some((value, default)) = self.default(&term) {
                    self.scan_text(value);
                    self.scan_text(default);
                } else if self.format(term.start) == Some(term.end) {
                    for argument in self.format_arguments(&term) {
                        self.scan_text(argument);
                    }
                } else if !matches!(&self.tokens[term.clone()], [text] if matches!(text.token, Token::String(_)))
                {
                    self.scan(term);
                }
            }
        }
    }

    fn is(&self, index: usize, token: &Token<'_>) -> bool {
        self.token(index) == Some(token)
    }

    /// The end of the operands at the start of `range` that `~` and tighter operators join.
    fn chain(&self, range: Range<usize>) -> usize {
        let mut index = range.start;
        loop {
            while index < range.end && self.is(index, &Token::Arithmetic) {
                index += 1;
            }
            let end = self.operand(index..range.end);
            if end == index
                || end >= range.end
                || !matches!(
                    self.token(end),
                    Some(Token::Concat | Token::Coalesce | Token::Arithmetic)
                )
            {
                return end;
            }
            index = end + 1;
        }
    }

    /// The end of the value at the start of `range` with its attributes, filters and arguments.
    fn operand(&self, range: Range<usize>) -> usize {
        let mut index = match self.token(range.start) {
            _ if range.is_empty() => return range.start,
            Some(Token::String(_) | Token::Number(_) | Token::Name(_)) => range.start + 1,
            Some(Token::Open(_)) => calls::close(self.tokens, range.start) + 1,
            _ => return range.start,
        };
        while index < range.end {
            index = match self.token(index) {
                Some(Token::Dot | Token::Pipe) => match self.token(index + 1) {
                    Some(Token::Name(_) | Token::Number(_)) if index + 1 < range.end => index + 2,
                    _ => index + 1,
                },
                Some(Token::Open(b'(' | b'[')) => calls::close(self.tokens, index) + 1,
                _ => break,
            };
        }
        index
    }

    fn split(&self, range: Range<usize>, separator: &Token<'_>) -> Vec<Range<usize>> {
        let mut parts = Vec::new();
        let mut start = range.start;
        while let Some(end) = self.find(start..range.end, |index| self.is(index, separator)) {
            parts.push(start..end);
            start = end + 1;
        }
        parts.push(start..range.end);
        parts
    }

    /// The values that `??` separates, or None for a calculated number.
    fn terms(&self, operand: Range<usize>) -> Option<Vec<Range<usize>>> {
        self.find(operand.clone(), |index| self.is(index, &Token::Arithmetic))
            .is_none()
            .then(|| self.split(operand, &Token::Coalesce))
    }

    fn ternary(&self, range: Range<usize>) -> Option<Ternary> {
        let question = self.find(range.clone(), |index| self.is(index, &Token::Question))?;
        let condition = range.start..question;
        if self.is(question + 1, &Token::Assign) {
            return Some(Ternary {
                condition: None,
                branches: vec![condition, question + 2..range.end],
            });
        }
        let mut separator = None;
        let mut open = 0;
        let mut index = question + 1;
        while let Some(next) = self.find(index..range.end, |index| {
            matches!(self.token(index), Some(Token::Question | Token::Assign))
        }) {
            if self.is(next, &Token::Question) {
                open += 1;
            } else if open == 0 {
                separator = Some(next);
                break;
            } else {
                open -= 1;
            }
            index = next + 1;
        }
        Some(Ternary {
            condition: Some(condition),
            branches: match separator {
                Some(separator) => vec![question + 1..separator, separator + 1..range.end],
                // The other branch is empty text.
                None => iter::once(question + 1..range.end).collect(),
            },
        })
    }

    /// Every value of the expression in `range`. Values that name no other template are absent.
    fn values(&self, range: Range<usize>) -> Vec<Sequence> {
        if let Some(ternary) = self.ternary(range.clone()) {
            return limited(
                ternary
                    .branches
                    .into_iter()
                    .map(|branch| self.values(branch)),
            );
        }
        if range.is_empty() || self.chain(range.clone()) != range.end {
            return unknown();
        }
        let operands = self.split(range, &Token::Concat);
        if let [operand] = operands.as_slice() {
            return self.operand_values(operand.clone());
        }
        join(
            operands
                .into_iter()
                .map(|operand| self.operand_values(operand)),
        )
    }

    fn operand_values(&self, operand: Range<usize>) -> Vec<Sequence> {
        self.terms(operand).map_or_else(unknown, |terms| {
            limited(terms.into_iter().map(|term| self.term_values(term)))
        })
    }

    fn term_values(&self, term: Range<usize>) -> Vec<Sequence> {
        if let [single] = &self.tokens[term.clone()] {
            return match &single.token {
                Token::String(Some(text)) => vec![vec![NamePart::Literal(text.clone())]],
                Token::Number(digits) => str::from_utf8(digits)
                    .ok()
                    .and_then(|digits| digits.parse::<u64>().ok())
                    .map_or_else(unknown, |number| {
                        vec![vec![NamePart::Literal(number.to_string())]]
                    }),
                Token::Name(name) if is_no_name(name) => Vec::new(),
                _ => unknown(),
            };
        }
        if let Some(inner) = self.group(&term, b'(') {
            return self.values(inner);
        }
        if let Some(parts) = self.group(&term, b'"') {
            return join(
                self.interpolated(parts)
                    .into_iter()
                    .map(|part| self.values(part)),
            );
        }
        if let Some((value, default)) = self.default(&term) {
            return limited([self.values(value), self.values(default)]);
        }
        if self.format(term.start) == Some(term.end) {
            return self.formatted(&term);
        }
        unknown()
    }

    /// The text parts and the expressions of an interpolated string.
    fn interpolated(&self, parts: Range<usize>) -> Vec<Range<usize>> {
        let mut found = Vec::new();
        let mut index = parts.start;
        while index < parts.end {
            if let Some(Token::Open(_)) = self.token(index) {
                let end = calls::close(self.tokens, index);
                found.push(index + 1..end);
                index = end;
            } else {
                found.push(index..index + 1);
            }
            index += 1;
        }
        found
    }

    /// The value and the fallback of `value|default(fallback)`.
    fn default(&self, term: &Range<usize>) -> Option<(Range<usize>, Range<usize>)> {
        let pipe = self
            .split(term.clone(), &Token::Pipe)
            .last()
            .map(|filter| filter.start - 1)
            .filter(|&pipe| pipe > term.start)?;
        let arguments = self.group(&(pipe + 2..term.end), b'(')?;
        (self.is(pipe + 1, &Token::Name(b"default")) && !arguments.is_empty())
            .then_some((term.start..pipe, arguments))
    }

    /// The end of `'text'|format(...)` at `index`.
    fn format(&self, index: usize) -> Option<usize> {
        (matches!(self.token(index), Some(Token::String(_)))
            && self.is(index + 1, &Token::Pipe)
            && self.is(index + 2, &Token::Name(b"format"))
            && self.is(index + 3, &Token::Open(b'(')))
        .then(|| calls::close(self.tokens, index + 3) + 1)
    }

    fn format_arguments(&self, term: &Range<usize>) -> Vec<Range<usize>> {
        calls::elements(self.tokens, term.start + 4..term.end - 1)
    }

    fn formatted(&self, term: &Range<usize>) -> Vec<Sequence> {
        let Some(Token::String(Some(format))) = self.token(term.start) else {
            return unknown();
        };
        let arguments = self.format_arguments(term);
        // `...values` hides the positions.
        let is_plain = arguments
            .iter()
            .all(|argument| !self.is(argument.start, &Token::Other));
        join(parse_format(format).into_iter().map(|part| {
            match part {
                FormatPart::Literal(text) => vec![vec![NamePart::Literal(text)]],
                FormatPart::Argument(index) if is_plain => arguments
                    .get(index)
                    .map_or_else(unknown, |argument| self.values(argument.clone())),
                FormatPart::Argument(_) | FormatPart::Unknown => unknown(),
            }
        }))
    }
}

fn is_no_name(name: &[u8]) -> bool {
    name == b"_self"
        || [&b"null"[..], b"none", b"true", b"false"]
            .iter()
            .any(|constant| name.eq_ignore_ascii_case(constant))
}

fn unknown() -> Vec<Sequence> {
    vec![vec![NamePart::Unknown]]
}

/// Every combination of the operands in their order.
fn join(operands: impl IntoIterator<Item = Vec<Sequence>>) -> Vec<Sequence> {
    let mut joined = vec![Vec::new()];
    for mut operand in operands {
        if operand.is_empty() || joined.len() * operand.len() > MAX_SEQUENCES {
            operand = unknown();
        }
        joined = joined
            .iter()
            .flat_map(|start: &Sequence| {
                operand
                    .iter()
                    .map(move |end| start.iter().chain(end).cloned().collect())
            })
            .collect();
    }
    joined
}

/// The values of every alternative.
fn limited(alternatives: impl IntoIterator<Item = Vec<Sequence>>) -> Vec<Sequence> {
    let mut values: Vec<Sequence> = Vec::new();
    for value in alternatives.into_iter().flatten() {
        if !values.contains(&value) {
            values.push(value);
        }
    }
    if values.len() > MAX_SEQUENCES {
        return unknown();
    }
    values
}

/// Twig passes the text to `sprintf` of PHP.
fn parse_format(format: &str) -> Vec<FormatPart> {
    let mut parts = Vec::new();
    let mut rest = format;
    let mut next = 0;
    while let Some(start) = rest.find('%') {
        parts.push(FormatPart::Literal(rest[..start].to_owned()));
        rest = &rest[start + 1..];
        if let Some(after) = rest.strip_prefix('%') {
            parts.push(FormatPart::Literal("%".into()));
            rest = after;
            continue;
        }
        let digits = rest.trim_start_matches(|c: char| c.is_ascii_digit());
        let position = digits
            .strip_prefix('$')
            .and_then(|_| rest[..rest.len() - digits.len()].parse::<usize>().ok());
        if position.is_some() {
            rest = &digits[1..];
        }
        let argument = position.map_or(next, |position| position.saturating_sub(1));
        next += usize::from(position.is_none());
        if let Some(after) = rest.strip_prefix('s') {
            parts.push(FormatPart::Argument(argument));
            rest = after;
            continue;
        }
        // Flags, a width or a precision change the text.
        parts.push(FormatPart::Unknown);
        let mut characters = rest.chars();
        while let Some(character) = characters.next() {
            match character {
                '\'' => {
                    characters.next();
                }
                '-' | '+' | ' ' | '.' | '0'..='9' => {}
                _ => break,
            }
        }
        rest = characters.as_str();
    }
    parts.push(FormatPart::Literal(rest.to_owned()));
    parts
}
