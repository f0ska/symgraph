//! Calls to the stock `path` and `url` functions.

use crate::lexer::{Located, Token};

/// Returns the line of each call with its route name, or the reason the name is unknown.
pub(crate) fn references(
    tokens: &[Located<'_>],
) -> impl Iterator<Item = (u32, Result<String, &'static str>)> {
    (0..tokens.len())
        .filter(|&index| is_call(tokens, index))
        .map(|index| {
            let name = route_name(&tokens[index + 2..]).ok_or("route_name_unknown");
            (tokens[index].line, name)
        })
}

fn is_call(tokens: &[Located<'_>], index: usize) -> bool {
    let token = |index: usize| tokens.get(index).map(|located| &located.token);
    if !matches!(token(index), Some(Token::Name(b"path" | b"url")))
        || token(index + 1) != Some(&Token::Open(b'('))
    {
        return false;
    }
    let before = |distance| index.checked_sub(distance).and_then(token);
    match before(1) {
        // An attribute, a filter or the name of a tag.
        Some(Token::Dot | Token::Pipe | Token::Block) => false,
        // `{% macro path(...) %}` declares the name.
        Some(Token::Name(b"macro")) => before(2) != Some(&Token::Block),
        _ => true,
    }
}

/// Reads the `name` argument from the tokens after the opening parenthesis.
fn route_name(tokens: &[Located<'_>]) -> Option<String> {
    let mut depth = 0;
    let mut start = 0;
    let mut arguments = Vec::new();
    for (index, located) in tokens.iter().enumerate() {
        match located.token {
            Token::Close if depth == 0 => {
                arguments.push(&tokens[start..index]);
                break;
            }
            Token::Comma if depth == 0 => {
                arguments.push(&tokens[start..index]);
                start = index + 1;
            }
            Token::Open(_) => depth += 1,
            Token::Close => depth -= 1,
            _ => {}
        }
    }
    let named = |argument: &[Located<'_>]| match argument {
        [name, separator, ..] if separator.token == Token::Assign => match name.token {
            Token::Name(name) => Some(name == b"name"),
            _ => None,
        },
        _ => None,
    };
    let first = *arguments.first()?;
    let value = match named(first) {
        None => first,
        Some(true) => &first[2..],
        Some(false) => &arguments
            .iter()
            .find(|argument| named(argument) == Some(true))?[2..],
    };
    match value {
        [literal] => match &literal.token {
            Token::String(value) => value.clone(),
            _ => None,
        },
        _ => None,
    }
}
