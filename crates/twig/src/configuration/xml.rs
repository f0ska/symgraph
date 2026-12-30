//! Attribute values and element text of XML.

use super::Strings;

pub(super) fn strings(source: &str) -> Strings {
    let mut strings = Strings::default();
    strings.unclosed = read(source, &mut strings).err();
    strings
}

/// Fails with the offset of a construct that has no end.
fn read(source: &str, strings: &mut Strings) -> Result<(), usize> {
    let mut at = 0;
    while at < source.len() {
        let rest = &source[at..];
        // The end of the construct at `at` after its `opening`.
        let end = |opening: &str, closing: &str| {
            let body = at + opening.len();
            source[body..]
                .find(closing)
                .map(|length| body + length + closing.len())
                .ok_or(at)
        };
        if rest.starts_with("<!--") {
            at = end("<!--", "-->")?;
        } else if rest.starts_with("<![CDATA[") {
            let after = end("<![CDATA[", "]]>")?;
            push(source, at + 9..after - 3, false, strings);
            at = after;
        } else if rest.starts_with("<?") {
            at = end("<?", "?>")?;
        } else if rest.starts_with('<') {
            at = tag(source, at, strings).ok_or(at)?;
        } else {
            let text = at..at + rest.find('<').unwrap_or(rest.len());
            at = text.end;
            push(source, text, true, strings);
        }
    }
    Ok(())
}

/// Reads the quoted values of a tag and returns its end.
fn tag(source: &str, start: usize, strings: &mut Strings) -> Option<usize> {
    let mut at = start;
    loop {
        at += source[at..].find(['>', '"', '\''])?;
        let delimiter = source[at..].chars().next()?;
        at += 1;
        if delimiter == '>' {
            return Some(at);
        }
        let value = at..at + source[at..].find(delimiter)?;
        at = value.end + 1;
        push(source, value, true, strings);
    }
}

fn push(source: &str, range: std::ops::Range<usize>, escaped: bool, strings: &mut Strings) {
    let text = &source[range.clone()];
    let trimmed = text.trim_start();
    let start = range.start + text.len() - trimmed.len();
    let trimmed = trimmed.trim_end();
    if trimmed.is_empty() {
        return;
    }
    let text = if escaped {
        // The ampersand comes last, because its text can look like another entity.
        [
            ("&lt;", "<"),
            ("&gt;", ">"),
            ("&quot;", "\""),
            ("&apos;", "'"),
            ("&amp;", "&"),
        ]
        .iter()
        .fold(trimmed.to_owned(), |text, (entity, character)| {
            text.replace(entity, character)
        })
    } else {
        trimmed.to_owned()
    };
    strings.texts.push((start, text));
}
