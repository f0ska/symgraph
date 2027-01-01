//! Function calls and their arguments in the tokens of a template.

use std::{collections::HashMap, ops::Range};

use crate::lexer::{Located, Token};

/// The name of the function when a call starts at `index`. Its arguments open at `index + 1`.
fn bare_function<'a>(tokens: &[Located<'a>], index: usize) -> Option<&'a [u8]> {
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

/// A bare call that can target a stock function.
#[derive(Clone, Copy)]
pub(crate) struct Call<'a> {
    pub name: &'a [u8],
    pub ambiguous: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Binding {
    Macro,
    PossibleMacro,
}

type Imports<'a> = HashMap<&'a [u8], Binding>;

enum Scope<'a> {
    Template(Imports<'a>),
    Local {
        end: &'static [u8],
        imports: Imports<'a>,
    },
}

impl<'a> Scope<'a> {
    fn imports(&mut self) -> &mut Imports<'a> {
        match self {
            Self::Template(imports) | Self::Local { imports, .. } => imports,
        }
    }

    fn binding(&self, name: &[u8]) -> Option<Binding> {
        match self {
            Self::Template(imports) | Self::Local { imports, .. } => imports.get(name).copied(),
        }
    }
}

enum Branch<'a> {
    Other(&'static [u8]),
    Guard {
        incoming: Imports<'a>,
        first: Option<Imports<'a>>,
    },
}

/// Classifies both the route and template calls in source order. Only the current
/// scope and the innermost template scope participate in imported-symbol lookup.
pub(crate) fn classify<'a>(tokens: &[Located<'a>]) -> Vec<Option<Call<'a>>> {
    let mut calls = vec![None; tokens.len()];
    let mut scopes = vec![Scope::Template(Imports::new())];
    let mut branches = Vec::new();
    let starts = (0..tokens.len())
        .filter(|&index| matches!(tokens[index].token, Token::Block | Token::Variable))
        .chain([tokens.len()])
        .collect::<Vec<_>>();
    for tag in starts.windows(2) {
        let start = tag[0] + 1;
        let end = tag[1];
        let name = match (&tokens[tag[0]].token, tokens.get(start)) {
            (
                Token::Block,
                Some(Located {
                    token: Token::Name(name),
                    ..
                }),
            ) => *name,
            _ => b"",
        };
        if name == b"block" {
            scopes.push(Scope::Local {
                end: b"endblock",
                imports: Imports::new(),
            });
        }
        for (index, call) in calls.iter_mut().enumerate().take(end).skip(start) {
            if name == b"apply" && index == start + 1 {
                continue;
            }
            let Some(name) = bare_function(tokens, index) else {
                continue;
            };
            let current = scopes.last().unwrap().binding(name);
            let template = scopes
                .iter()
                .rev()
                .find(|scope| matches!(scope, Scope::Template(_)))
                .and_then(|scope| scope.binding(name));
            if current != Some(Binding::Macro) && template != Some(Binding::Macro) {
                *call = Some(Call {
                    name,
                    ambiguous: current.is_some() || template.is_some(),
                });
            }
        }
        match name {
            b"from" => import(tokens, start + 1..end, scopes.last_mut().unwrap().imports()),
            b"block" if end > start + 2 => {
                scopes.pop();
            }
            b"macro" => scopes.push(Scope::Local {
                end: b"endmacro",
                imports: Imports::new(),
            }),
            b"embed" => scopes.push(Scope::Template(Imports::new())),
            b"endblock" | b"endmacro" if matches!(scopes.last(), Some(Scope::Local { end, .. }) if *end == name) =>
            {
                scopes.pop();
            }
            b"endembed"
                if scopes.len() > 1 && matches!(scopes.last(), Some(Scope::Template(_))) =>
            {
                scopes.pop();
            }
            b"if" => branches.push(Branch::Other(b"endif")),
            b"for" => branches.push(Branch::Other(b"endfor")),
            b"endif" | b"endfor" if matches!(branches.last(), Some(Branch::Other(end)) if *end == name) =>
            {
                branches.pop();
            }
            b"guard" => branches.push(Branch::Guard {
                incoming: scopes.last_mut().unwrap().imports().clone(),
                first: None,
            }),
            b"else" => {
                if let Some(Branch::Guard { incoming, first }) = branches.last_mut()
                    && first.is_none()
                {
                    let imports = scopes.last_mut().unwrap().imports();
                    *first = Some(std::mem::replace(imports, merge(incoming, imports)));
                }
            }
            b"endguard" if matches!(branches.last(), Some(Branch::Guard { .. })) => {
                if let Some(Branch::Guard { incoming, first }) = branches.pop() {
                    let imports = scopes.last_mut().unwrap().imports();
                    *imports = merge(first.as_ref().unwrap_or(&incoming), imports);
                }
            }
            _ => {}
        }
    }
    calls
}

/// In the combined outcome, a macro is definite only if both inputs establish it.
fn merge<'a>(left: &Imports<'a>, right: &Imports<'a>) -> Imports<'a> {
    let mut merged = Imports::new();
    for &name in left.keys().chain(right.keys()) {
        let binding = match (left.get(name), right.get(name)) {
            (Some(Binding::Macro), Some(Binding::Macro)) => Binding::Macro,
            _ => Binding::PossibleMacro,
        };
        merged.insert(name, binding);
    }
    merged
}

/// The top-level `import` after the source expression of a `from` tag.
pub(crate) fn from_import_delimiter(
    tokens: &[Located<'_>],
    content: Range<usize>,
) -> Option<usize> {
    let mut index = content.start;
    while index < content.end {
        match tokens[index].token {
            Token::Open(_) => index = close(tokens, index),
            Token::Name(b"import")
                if index > content.start
                    && !matches!(tokens[index - 1].token, Token::Dot | Token::Pipe)
                    && import_entries(&tokens[index + 1..content.end])
                        .all(|entry| import_binding(entry).is_some()) =>
            {
                return Some(index);
            }
            _ => {}
        }
        index += 1;
    }
    None
}

fn import_entries<'a, 'source>(
    tokens: &'a [Located<'source>],
) -> impl Iterator<Item = &'a [Located<'source>]> {
    tokens.split(|located| located.token == Token::Comma)
}

fn import_binding<'a>(entry: &[Located<'a>]) -> Option<(&'a [u8], &'a [u8])> {
    let [first, rest @ ..] = entry else {
        return None;
    };
    let Token::Name(name) = first.token else {
        return None;
    };
    match rest {
        [] => Some((name, name)),
        [keyword, alias] if keyword.token == Token::Name(b"as") => match alias.token {
            Token::Name(alias) => Some((name, alias)),
            _ => None,
        },
        _ => None,
    }
}

fn import<'a>(tokens: &[Located<'a>], content: Range<usize>, imports: &mut Imports<'a>) {
    let Some(index) = from_import_delimiter(tokens, content.clone()) else {
        return;
    };
    let names: HashMap<_, _> = import_entries(&tokens[index + 1..content.end])
        .filter_map(import_binding)
        .collect();
    imports.extend(names.into_values().map(|name| (name, Binding::Macro)));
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
