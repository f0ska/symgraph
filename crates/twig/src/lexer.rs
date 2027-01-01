//! Adapts Mago's lossless Twig tokens to the evidence readers.

use std::borrow::Cow;

use mago_database::file::FileId;
use mago_syntax_core::input::Input;
use mago_twig_syntax::{lexer::TwigLexer, settings::LexerSettings, token::TwigTokenKind as Kind};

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

/// Fails with the starting line of the construct that Twig cannot tokenize.
pub(crate) fn tokenize(code: &[u8]) -> Result<Vec<Located<'_>>, u32> {
    let mut input = Cow::Borrowed(code);
    // Mago 1.74.1 excludes DEL from both identifier byte tables. Substitute a
    // byte Mago accepts in either position, preserving offsets. All token values,
    // including strings, still come from the original source. Remove this
    // substitution when Mago accepts DEL at identifier start and continuation.
    if code.contains(&0x7f) {
        for byte in input.to_mut() {
            if *byte == 0x7f {
                *byte = 0x80;
            }
        }
    }
    let mut restart = None;
    let mut tokens = Vec::new();
    let mut construct = None;
    let mut lines = Lines::new(code);
    loop {
        let mut source = Input::new(FileId::zero(), &input);
        source.skip(restart.unwrap_or(0));
        let mut lexer = TwigLexer::new(source, LexerSettings);
        let correction = loop {
            let offset = lexer.current_position().offset as usize;
            let Some(token) = lexer.advance() else {
                return Ok(tokens);
            };
            let token = token.map_err(|_| construct.unwrap_or_else(|| lines.at(offset)))?;
            let value = &code[offset..offset + token.value.len()];
            let kind = token.kind;
            let line = lines.at(offset);
            if kind.is_open_block() || kind.is_open_variable() {
                construct = Some(line);
            }
            if kind.is_open_block() && restart != Some(offset) {
                let after_open = offset + value.len();
                let correction = literal_correction(code, after_open).map_err(|()| line)?;
                if let Some(correction) = correction {
                    restart = Some(offset);
                    break correction;
                }
            }
            if kind.is_close_block() || kind.is_close_variable() {
                construct = None;
            }
            let mut push = |token| tokens.push(Located { token, line });
            match kind {
                kind if kind.is_open_block() => push(Token::Block),
                kind if kind.is_open_variable() => push(Token::Variable),
                kind if kind.is_close_block() || kind.is_close_variable() || kind.is_trivia() => {}
                Kind::RawText | Kind::VerbatimText => {}
                Kind::Name => push(Token::Name(value)),
                Kind::Number => push(Token::Number(value)),
                Kind::StringSingleQuoted | Kind::StringDoubleQuoted => {
                    push(Token::String(unescape(&value[1..value.len() - 1])));
                }
                Kind::StringPart => push(Token::String(unescape(value))),
                Kind::LeftParen | Kind::LeftBracket | Kind::LeftBrace | Kind::DoubleQuoteStart => {
                    push(Token::Open(value[0]));
                }
                Kind::InterpolationStart => push(Token::Open(b'#')),
                Kind::RightParen
                | Kind::RightBracket
                | Kind::RightBrace
                | Kind::DoubleQuoteEnd
                | Kind::InterpolationEnd => push(Token::Close),
                Kind::Comma => push(Token::Comma),
                Kind::Dot | Kind::QuestionDot => push(Token::Dot),
                Kind::Pipe => push(Token::Pipe),
                Kind::Tilde => push(Token::Concat),
                Kind::QuestionQuestion => push(Token::Coalesce),
                Kind::Question => push(Token::Question),
                Kind::QuestionColon => {
                    push(Token::Question);
                    push(Token::Assign);
                }
                Kind::Plus
                | Kind::Minus
                | Kind::Asterisk
                | Kind::Slash
                | Kind::Percent
                | Kind::AsteriskAsterisk
                | Kind::SlashSlash => push(Token::Arithmetic),
                Kind::Equal | Kind::Colon => push(Token::Assign),
                // The semantic reader treats operator words as names, including when
                // Twig accepts one in a name position.
                _ if value.iter().all(|byte| byte.is_ascii_alphabetic()) => {
                    push(Token::Name(value))
                }
                _ => push(Token::Other),
            }
        };
        match correction {
            LiteralCorrection::Ordinary(keyword) => input.to_mut()[keyword] = b'_',
            LiteralCorrection::Closer(masked) => {
                for offset in masked {
                    input.to_mut()[offset] = b' ';
                }
            }
        }
    }
}

enum LiteralCorrection {
    Ordinary(usize),
    Closer(Vec<usize>),
}

/// Keep all byte offsets unchanged and read emitted values from the original source.
fn literal_correction(code: &[u8], after_open: usize) -> Result<Option<LiteralCorrection>, ()> {
    let tail = trim_start(&code[after_open..]);
    let keyword = code.len() - tail.len();
    let body = complete_tag(tail, b"verbatim");
    // Mago 1.74.1 enters literal mode for raw and for a bare verbatim keyword.
    // Remove this arm when Mago only enters literal mode for a complete verbatim tag.
    if starts_keyword(tail, b"raw") || (starts_keyword(tail, b"verbatim") && body.is_none()) {
        return Ok(Some(LiteralCorrection::Ordinary(keyword)));
    }
    let Some(body) = body else {
        return Ok(None);
    };

    // Mago 1.74.1 stops at a bare endverbatim keyword. Hide any such incomplete
    // closer from Mago. Remove this correction when it requires the full tag.
    let mut masked = Vec::new();
    for (offset, _) in body
        .windows(2)
        .enumerate()
        .filter(|(_, pair)| *pair == b"{%")
    {
        let rest = &body[offset + 2..];
        let rest = trim_start(trim_marker(rest));
        if complete_tag(rest, b"endverbatim").is_some() {
            return Ok((!masked.is_empty()).then_some(LiteralCorrection::Closer(masked)));
        }
        if starts_keyword(rest, b"endverbatim") {
            masked.push(code.len() - body.len() + offset);
        }
    }
    Err(())
}

fn starts_keyword(code: &[u8], keyword: &[u8]) -> bool {
    code.strip_prefix(keyword).is_some_and(|rest| {
        !rest
            .first()
            .is_some_and(|byte| byte.is_ascii_alphanumeric() || *byte == b'_' || *byte >= 0x7f)
    })
}

fn trim_start(code: &[u8]) -> &[u8] {
    let spaces = code
        .iter()
        .take_while(|byte| matches!(byte, b' ' | b'\t'..=b'\r'))
        .count();
    &code[spaces..]
}

fn trim_marker(code: &[u8]) -> &[u8] {
    match code {
        [b'-' | b'~', rest @ ..] => rest,
        _ => code,
    }
}

fn complete_tag<'a>(code: &'a [u8], keyword: &[u8]) -> Option<&'a [u8]> {
    trim_marker(trim_start(code.strip_prefix(keyword)?)).strip_prefix(b"%}")
}

struct Lines<'a> {
    code: &'a [u8],
    offset: usize,
    line: u32,
}

impl<'a> Lines<'a> {
    fn new(code: &'a [u8]) -> Self {
        Self {
            code,
            offset: 0,
            line: 1,
        }
    }

    fn at(&mut self, offset: usize) -> u32 {
        self.line += self.code[self.offset..offset]
            .iter()
            .enumerate()
            .filter(|&(index, byte)| match byte {
                b'\r' => true,
                b'\n' => self.offset + index == 0 || self.code[self.offset + index - 1] != b'\r',
                _ => false,
            })
            .count() as u32;
        self.offset = offset;
        self.line
    }
}

/// Returns the string value. Control and numeric escapes are left undecoded and give `None`.
fn unescape(body: &[u8]) -> Option<String> {
    let mut normalized = body.iter().copied().peekable();
    let mut bytes = std::iter::from_fn(|| match normalized.next()? {
        b'\r' => {
            normalized.next_if_eq(&b'\n');
            Some(b'\n')
        }
        byte => Some(byte),
    });
    let mut value = Vec::with_capacity(body.len());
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
