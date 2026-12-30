//! Tokens of template code under the default Twig delimiters.
//!
//! Follows `Twig\Lexer` 3.x. Text, comments and `verbatim` blocks produce no tokens.

#[derive(Debug, PartialEq)]
pub(crate) enum Token<'a> {
    /// `{%`
    Block,
    /// `{{`
    Variable,
    Name(&'a [u8]),
    /// The digits at the start of a number.
    Number(&'a [u8]),
    /// A complete string literal, or a text part of an interpolated string. `None` when its
    /// value is not decoded.
    String(Option<String>),
    /// An opening bracket, or the `"` or `#` that starts an interpolated string or its expression.
    Open(u8),
    Close,
    Comma,
    /// `.` or `?.`
    Dot,
    Pipe,
    /// `~`
    Concat,
    /// `??`
    Coalesce,
    /// `?`, also as the start of `?:`.
    Question,
    /// `+`, `-`, `*`, `/` or `%`
    Arithmetic,
    /// `=` or `:`, which separate an argument name from its value.
    Assign,
    Other,
}

pub(crate) struct Located<'a> {
    pub token: Token<'a>,
    pub line: u32,
}

/// Fails with the line of the construct that Twig cannot tokenize.
pub(crate) fn tokenize(code: &[u8]) -> Result<Vec<Located<'_>>, u32> {
    let mut lexer = Lexer {
        code,
        cursor: 0,
        line: 1,
        counted: 0,
        tokens: Vec::new(),
    };
    while let Some(start) = lexer.next_tag() {
        lexer.tag(start).ok_or_else(|| lexer.line_at(start))?;
    }
    Ok(lexer.tokens)
}

struct Lexer<'a> {
    code: &'a [u8],
    cursor: usize,
    /// The line at offset `counted`.
    line: u32,
    counted: usize,
    tokens: Vec<Located<'a>>,
}

impl<'a> Lexer<'a> {
    fn rest(&self) -> &'a [u8] {
        // A backslash at the end of the file moves the cursor past it.
        self.code.get(self.cursor..).unwrap_or_default()
    }

    fn line_at(&self, offset: usize) -> u32 {
        1 + newlines(&self.code[..offset])
    }

    fn push(&mut self, offset: usize, token: Token<'a>) {
        self.line += newlines(&self.code[self.counted..offset]);
        self.counted = offset;
        self.tokens.push(Located {
            token,
            line: self.line,
        });
    }

    fn next_tag(&self) -> Option<usize> {
        self.rest()
            .windows(2)
            .position(|pair| matches!(pair, b"{{" | b"{%" | b"{#"))
            .map(|offset| self.cursor + offset)
    }

    fn tag(&mut self, start: usize) -> Option<()> {
        self.cursor = start + 2;
        let kind = self.code[start + 1];
        if kind == b'#' {
            self.cursor += find(self.rest(), b"#}")? + 2;
            return Some(());
        }
        if matches!(self.rest().first(), Some(b'-' | b'~')) {
            self.cursor += 1;
        }
        if kind == b'{' {
            self.push(start, Token::Variable);
            return self.expression(b"}}");
        }
        let Some(raw) = keyword_tag(self.rest(), b"verbatim") else {
            self.push(start, Token::Block);
            return self.expression(b"%}");
        };
        self.cursor += raw;
        loop {
            self.cursor += find(self.rest(), b"{%")? + 2;
            let rest = self.rest();
            let trim = usize::from(matches!(rest.first(), Some(b'-' | b'~')));
            if let Some(end) = keyword_tag(&rest[trim..], b"endverbatim") {
                self.cursor += trim + end;
                return Some(());
            }
        }
    }

    /// Reads up to `close` outside brackets. Interpolation ends with `}` and has no trim marker.
    fn expression(&mut self, close: &[u8]) -> Option<()> {
        let mut brackets = Vec::new();
        loop {
            self.cursor += spaces(self.rest());
            let rest = self.rest();
            if brackets.is_empty() {
                let trim =
                    usize::from(close.len() == 2 && matches!(rest.first(), Some(b'-' | b'~')));
                if rest[trim..].starts_with(close) {
                    self.cursor += trim + close.len();
                    return Some(());
                }
            }
            let start = self.cursor;
            let (token, length) = match *rest.first()? {
                b'\'' => {
                    let body = quoted(&rest[1..], b'\'')?;
                    (Token::String(unescape(&rest[1..][..body])), body + 2)
                }
                b'"' => {
                    self.double_quoted()?;
                    continue;
                }
                b'#' => {
                    self.cursor += rest
                        .iter()
                        .position(|byte| matches!(byte, b'\r' | b'\n'))
                        .unwrap_or(rest.len());
                    continue;
                }
                open @ (b'(' | b'[' | b'{') => {
                    brackets.push(open);
                    (Token::Open(open), 1)
                }
                closing @ (b')' | b']' | b'}') => {
                    let expected = match brackets.pop()? {
                        b'(' => b')',
                        b'[' => b']',
                        _ => b'}',
                    };
                    if closing != expected {
                        return None;
                    }
                    (Token::Close, 1)
                }
                b',' => (Token::Comma, 1),
                b'|' => (Token::Pipe, 1),
                b'~' => (Token::Concat, 1),
                b'+' | b'-' | b'*' | b'/' | b'%' => (Token::Arithmetic, 1),
                b'?' if rest.starts_with(b"??") => (Token::Coalesce, 2),
                b'?' if rest.starts_with(b"?.") => (Token::Dot, 2),
                b'?' => (Token::Question, 1),
                b'.' if rest.starts_with(b"...") => (Token::Other, 3),
                b'.' if rest.starts_with(b"..") => (Token::Other, 2),
                b'.' => (Token::Dot, 1),
                b':' => (Token::Assign, 1),
                b'=' | b'!' | b'<' | b'>' => {
                    let length = rest
                        .iter()
                        .position(|byte| !matches!(byte, b'=' | b'!' | b'<' | b'>'))
                        .unwrap_or(rest.len());
                    let token = if &rest[..length] == b"=" {
                        Token::Assign
                    } else {
                        Token::Other
                    };
                    (token, length)
                }
                byte if name_byte(byte) => {
                    let length = rest
                        .iter()
                        .position(|&byte| !name_byte(byte))
                        .unwrap_or(rest.len());
                    let token = if byte.is_ascii_digit() {
                        Token::Number(&rest[..length])
                    } else {
                        Token::Name(&rest[..length])
                    };
                    (token, length)
                }
                _ => (Token::Other, 1),
            };
            self.push(start, token);
            self.cursor += length;
        }
    }

    fn double_quoted(&mut self) -> Option<()> {
        let start = self.cursor;
        self.cursor += 1;
        let mut text = self.cursor;
        let mut interpolated = false;
        loop {
            match *self.rest().first()? {
                b'\\' => self.cursor += 2,
                b'"' => break,
                b'#' if self.rest().starts_with(b"#{") => {
                    if !interpolated {
                        self.push(start, Token::Open(b'"'));
                        interpolated = true;
                    }
                    self.text(text);
                    self.push(self.cursor, Token::Open(b'#'));
                    self.cursor += 2;
                    self.expression(b"}")?;
                    self.push(self.cursor, Token::Close);
                    text = self.cursor;
                }
                _ => self.cursor += 1,
            }
        }
        if interpolated {
            self.text(text);
            self.push(self.cursor, Token::Close);
        } else {
            self.push(
                start,
                Token::String(unescape(&self.code[text..self.cursor])),
            );
        }
        self.cursor += 1;
        Some(())
    }

    /// Pushes the text part of an interpolated string from `start` to the cursor.
    fn text(&mut self, start: usize) {
        if start < self.cursor {
            self.push(
                start,
                Token::String(unescape(&self.code[start..self.cursor])),
            );
        }
    }
}

fn newlines(code: &[u8]) -> u32 {
    code.iter().filter(|&&byte| byte == b'\n').count() as u32
}

fn find(code: &[u8], needle: &[u8]) -> Option<usize> {
    code.windows(needle.len()).position(|part| part == needle)
}

fn spaces(code: &[u8]) -> usize {
    code.iter()
        .position(|byte| !matches!(byte, b' ' | b'\t'..=b'\r'))
        .unwrap_or(code.len())
}

fn name_byte(byte: u8) -> bool {
    byte == b'_' || byte.is_ascii_alphanumeric() || byte >= 0x7f
}

/// Returns the length of the rest of a tag that contains only `keyword`.
fn keyword_tag(code: &[u8], keyword: &[u8]) -> Option<usize> {
    let mut cursor = spaces(code);
    cursor += code[cursor..]
        .starts_with(keyword)
        .then_some(keyword.len())?;
    cursor += spaces(&code[cursor..]);
    cursor += usize::from(matches!(code.get(cursor), Some(b'-' | b'~')));
    code[cursor..].starts_with(b"%}").then_some(cursor + 2)
}

/// Returns the length of a string body before its closing quote.
fn quoted(code: &[u8], quote: u8) -> Option<usize> {
    let mut cursor = 0;
    loop {
        match *code.get(cursor)? {
            b'\\' => cursor += 2,
            byte if byte == quote => return Some(cursor),
            _ => cursor += 1,
        }
    }
}

/// Returns the string value. Control and numeric escapes are left undecoded and give `None`.
fn unescape(body: &[u8]) -> Option<String> {
    let mut value = Vec::with_capacity(body.len());
    let mut bytes = body.iter().copied();
    while let Some(byte) = bytes.next() {
        value.push(match byte {
            b'\\' => bytes.next().filter(|escaped| {
                !matches!(
                    escaped,
                    b'f' | b'n' | b'r' | b't' | b'v' | b'x' | b'0'..=b'7'
                )
            })?,
            byte => byte,
        });
    }
    String::from_utf8(value).ok()
}
