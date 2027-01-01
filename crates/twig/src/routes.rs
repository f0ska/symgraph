//! Calls to the stock `path` and `url` functions.

use crate::{
    calls,
    lexer::{Located, Token},
};

/// Returns the line of each call with its route name, or the reason the name is unknown.
pub(crate) fn references<'a>(
    tokens: &'a [Located<'a>],
    calls: &'a [Option<calls::Call<'a>>],
) -> impl Iterator<Item = (u32, Result<String, &'static str>)> + 'a {
    calls
        .iter()
        .enumerate()
        .filter_map(|(index, call)| {
            call.filter(|call| matches!(call.name, b"path" | b"url"))
                .map(|call| (index, call))
        })
        .map(|(index, call)| {
            let name = if call.ambiguous {
                Err("twig_guard_unknown")
            } else {
                route_name(tokens, index + 1).ok_or("route_name_unknown")
            };
            (tokens[index].line, name)
        })
}

/// Reads the `name` argument of the call whose arguments open at `open`.
fn route_name(tokens: &[Located<'_>], open: usize) -> Option<String> {
    let arguments = calls::elements(tokens, open + 1..calls::close(tokens, open));
    match &tokens[calls::argument(tokens, &arguments, 0, b"name")?] {
        [literal] => match &literal.token {
            Token::String(value) => value.clone(),
            _ => None,
        },
        _ => None,
    }
}
