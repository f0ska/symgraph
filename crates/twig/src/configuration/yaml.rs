//! Scalars of YAML, keys included.
//!
//! Reads only what separates a scalar from comments, indicators and other scalars. Each line of a
//! plain scalar is one text.

use super::{Strings, Text};

pub(super) fn strings(source: &str) -> Strings {
    let mut reader = Reader {
        source,
        at: 0,
        depth: 0,
        texts: Vec::new(),
    };
    let unclosed = reader.read().err();
    Strings {
        texts: reader.texts,
        unclosed,
    }
}

struct Reader<'a> {
    source: &'a str,
    at: usize,
    /// The number of open `[` and `{`.
    depth: usize,
    texts: Vec<Text>,
}

impl<'a> Reader<'a> {
    fn rest(&self) -> &'a str {
        &self.source[self.at..]
    }

    /// Fails with the offset of a quoted scalar that has no end.
    fn read(&mut self) -> Result<(), usize> {
        while let Some(first) = self.rest().chars().next() {
            let mut following = self.rest()[first.len_utf8()..].chars();
            let is_separate = following.next().is_none_or(char::is_whitespace);
            match first {
                '#' => self.skip_until(|c| c == '\n'),
                '[' | '{' => {
                    self.depth += 1;
                    self.at += 1;
                }
                ']' | '}' => {
                    self.depth = self.depth.saturating_sub(1);
                    self.at += 1;
                }
                ',' | ':' => self.at += 1,
                '-' | '?' if is_separate => self.at += 1,
                // A tag, an anchor or an alias.
                '!' | '&' | '*' => {
                    let in_flow = self.depth > 0;
                    self.skip_until(|c| {
                        c.is_whitespace() || in_flow && matches!(c, ',' | ']' | '}')
                    });
                }
                '\'' | '"' => self.quoted(first)?,
                '|' | '>' if self.depth == 0 && self.starts_block() => self.block(),
                c if c.is_whitespace() => self.at += c.len_utf8(),
                _ => self.plain(),
            }
        }
        Ok(())
    }

    fn skip_until(&mut self, stop: impl Fn(char) -> bool) {
        self.at += self.rest().find(stop).unwrap_or(self.rest().len());
    }

    fn quoted(&mut self, quote: char) -> Result<(), usize> {
        let start = self.at;
        let mut text = Some(String::new());
        let mut characters = self.rest().char_indices().skip(1).peekable();
        while let Some((offset, character)) = characters.next() {
            let value = if character == quote {
                if quote == '"' || characters.peek().is_none_or(|(_, next)| *next != quote) {
                    self.at = start + offset + 1;
                    self.texts.extend(text.map(|text| (start, text)));
                    return Ok(());
                }
                characters.next();
                Some(quote)
            } else if quote == '"' && character == '\\' {
                // No template name needs the other escapes.
                characters
                    .next()
                    .map(|(_, escaped)| escaped)
                    .filter(|escaped| matches!(escaped, '"' | '\\' | '/'))
            } else {
                Some(character)
            };
            match value {
                Some(value) => {
                    if let Some(text) = &mut text {
                        text.push(value);
                    }
                }
                None => text = None,
            }
        }
        Err(start)
    }

    fn plain(&mut self) {
        let rest = self.rest();
        let mut previous = ' ';
        let mut end = rest.len();
        for (offset, character) in rest.char_indices() {
            let next = rest[offset + character.len_utf8()..].chars().next();
            let is_end = match character {
                '\n' => true,
                '#' => previous.is_whitespace() && offset > 0,
                ':' => next.is_none_or(|next| {
                    next.is_whitespace()
                        || self.depth > 0 && matches!(next, ',' | '[' | ']' | '{' | '}')
                }),
                ',' | '[' | ']' | '{' | '}' => self.depth > 0,
                _ => false,
            };
            if is_end {
                end = offset;
                break;
            }
            previous = character;
        }
        self.texts
            .push((self.at, rest[..end].trim_end().to_owned()));
        self.at += end;
    }

    /// Whether the rest of the line is only the header of a block scalar.
    fn starts_block(&self) -> bool {
        let line = self.rest().lines().next().unwrap_or_default();
        let header =
            line[1..].trim_start_matches(['-', '+', '1', '2', '3', '4', '5', '6', '7', '8', '9']);
        let comment = header.trim_start();
        comment.is_empty() || comment.len() < header.len() && comment.starts_with('#')
    }

    /// Reads a block scalar. Only one line of text can be a name.
    fn block(&mut self) {
        let parent = self.parent_column();
        self.next_line();
        let mut indent = None;
        let mut lines = Vec::new();
        while self.at < self.source.len() {
            let line = self.rest().lines().next().unwrap_or_default();
            let text = line.trim_start_matches(' ');
            let column = line.len() - text.len();
            if !text.trim().is_empty() {
                if column < *indent.get_or_insert(column.max(parent + 1)) {
                    break;
                }
                lines.push((self.at + column, text.trim_end().to_owned()));
            }
            self.next_line();
        }
        if lines.len() == 1 {
            self.texts.append(&mut lines);
        }
    }

    fn next_line(&mut self) {
        self.skip_until(|c| c == '\n');
        self.at = (self.at + 1).min(self.source.len());
    }

    /// The column of the key or list item whose value starts at the cursor.
    fn parent_column(&self) -> usize {
        let start = self.source[..self.at].rfind('\n').map_or(0, |end| end + 1);
        let line = &self.source[start..self.at];
        let mut column = line.len() - line.trim_start().len();
        while let Some(item) = line[column..].strip_prefix("- ") {
            let item = item.trim_start();
            if item.is_empty() {
                break;
            }
            column = line.len() - item.len();
        }
        column
    }
}
