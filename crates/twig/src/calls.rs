//! Function calls and their arguments in the tokens of a template.

use std::ops::Range;

use crate::lexer::{Located, Token};

/// The name of the function when a call starts at `index`. Its arguments open at `index + 1`.
pub(crate) fn function<'a>(tokens: &[Located<'a>], index: usize) -> Option<&'a [u8]> {
    let token = |index: usize| tokens.get(index).map(|located| &located.token);
    let Some(&Token::Name(name)) = token(index) else {
        return None;
    };
    if token(index + 1) != Some(&Token::Open(b'(')) {
        return None;
    }
    let before = |distance| index.checked_sub(distance).and_then(token);
    let is_call = match before(1) {
        // An attribute, a filter or the name of a tag.
        Some(Token::Dot | Token::Pipe | Token::Block) => false,
        // `{% macro path(...) %}` declares the name.
        Some(Token::Name(b"macro")) => before(2) != Some(&Token::Block),
        _ => true,
    };
    is_call.then_some(name)
}

/// The index of the token that closes the bracket at `open`.
pub(crate) fn close(tokens: &[Located<'_>], open: usize) -> usize {
    let mut depth = 0;
    for (index, located) in tokens.iter().enumerate().skip(open) {
        match located.token {
            Token::Open(_) => depth += 1,
            Token::Close => depth -= 1,
            _ => {}
        }
        if depth == 0 {
            return index;
        }
    }
    tokens.len()
}

/// The parts of `range` between the commas outside its brackets.
pub(crate) fn elements(tokens: &[Located<'_>], range: Range<usize>) -> Vec<Range<usize>> {
    let mut elements = Vec::new();
    let mut start = range.start;
    let mut index = range.start;
    while index < range.end {
        match tokens[index].token {
            Token::Open(_) => index = close(tokens, index),
            Token::Comma => {
                elements.push(start..index);
                start = index + 1;
            }
            _ => {}
        }
        index += 1;
    }
    if start < range.end {
        elements.push(start..range.end);
    }
    elements
}

/// The value of an argument that is positional or has `name`.
pub(crate) fn argument(
    tokens: &[Located<'_>],
    arguments: &[Range<usize>],
    position: usize,
    name: &[u8],
) -> Option<Range<usize>> {
    let named = |argument: &Range<usize>| match &tokens[argument.clone()] {
        [name, separator, ..] if separator.token == Token::Assign => match name.token {
            Token::Name(name) => Some(name),
            _ => None,
        },
        _ => None,
    };
    arguments
        .get(position)
        .filter(|argument| named(argument).is_none())
        .cloned()
        .or_else(|| {
            let argument = arguments
                .iter()
                .find(|argument| named(argument) == Some(name))?;
            Some(argument.start + 2..argument.end)
        })
}
