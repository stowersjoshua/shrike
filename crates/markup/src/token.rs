//! Splits markup into tokens that remember where they came from.
//!
//! A general HTML parser would repair the input and forget the original bytes. We need them: to keep
//! unknown parts verbatim and to change one checkbox without touching anything else.

use std::ops::Range;

use crate::entity::{Reference, reference};

#[derive(Debug)]
pub(crate) enum Token<'a> {
    /// Text that may contain character references.
    Text(&'a str),
    /// The rest of the input after markup that never ends. Shown exactly as written.
    Literal(&'a str),
    /// The inside of an element such as `<script>`, where tags mean nothing.
    Raw(&'a str),
    Start(Tag),
    End(String),
    /// Comments, doctypes and processing instructions.
    Comment,
}

#[derive(Debug)]
pub(crate) struct Tag {
    pub name: String,
    pub attrs: Vec<RawAttr>,
    pub self_closing: bool,
}

#[derive(Debug)]
pub(crate) struct RawAttr {
    pub name: String,
    pub value: String,
    pub span: Range<usize>,
}

impl Tag {
    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs.iter().find(|a| a.name == name).map(|a| a.value.as_str())
    }

    pub fn is_checkbox(&self) -> bool {
        self.name == "input"
            && self.attr("type").is_some_and(|t| t.trim().eq_ignore_ascii_case("checkbox"))
    }
}

/// Elements whose content is not markup.
const RAW: [&str; 8] =
    ["script", "style", "textarea", "title", "xmp", "iframe", "noembed", "noframes"];

pub(crate) fn is_raw(name: &str) -> bool {
    RAW.contains(&name)
}

pub(crate) fn tokenise(source: &str) -> Vec<(Token<'_>, Range<usize>)> {
    let bytes = source.as_bytes();
    let mut tokens = Vec::new();
    let mut text_from = 0;
    let mut at = 0;
    while let Some(offset) = source[at..].find('<') {
        let open = at + offset;
        let markup = match bytes.get(open + 1) {
            Some(b) if b.is_ascii_alphabetic() => tag(source, open + 1)
                .map(|(tag, end)| (Token::Start(tag), end))
                .and_then(|(token, end)| Some((token, end, raw_end(source, open + 1, end)?))),
            Some(b'/') if bytes.get(open + 2).is_some_and(u8::is_ascii_alphabetic) => {
                tag(source, open + 2).map(|(tag, end)| (Token::End(tag.name), end, end))
            }
            Some(b'!' | b'?' | b'/') => comment(source, open).map(|e| (Token::Comment, e, e)),
            None => None,
            Some(_) => {
                at = open + 1;
                continue;
            }
        };
        if text_from < open {
            tokens.push((Token::Text(&source[text_from..open]), text_from..open));
        }
        // Nothing after an unfinished tag can be trusted to be markup. Looking again from the next
        // character would take quadratic time, so the whole rest becomes text.
        let Some((token, end, raw_to)) = markup else {
            tokens.push((Token::Literal(&source[open..]), open..source.len()));
            return tokens;
        };
        tokens.push((token, open..end));
        if raw_to > end {
            tokens.push((Token::Raw(&source[end..raw_to]), end..raw_to));
        }
        at = raw_to;
        text_from = raw_to;
    }
    if text_from < source.len() {
        tokens.push((Token::Text(&source[text_from..]), text_from..source.len()));
    }
    tokens
}

/// Where markup starts again after the start tag that ends at `end`: right there, or for a raw
/// element at its end tag. `None` if a raw element never ends.
fn raw_end(source: &str, name_at: usize, end: usize) -> Option<usize> {
    let bytes = source.as_bytes();
    let name = &source[name_at..name_end(bytes, name_at)];
    if !RAW.iter().any(|raw| raw.eq_ignore_ascii_case(name)) {
        return Some(end);
    }
    let mut at = end;
    while let Some(offset) = source[at..].find("</") {
        let close = at + offset;
        let close_name = close + 2..name_end(bytes, close + 2);
        if bytes[close_name].eq_ignore_ascii_case(name.as_bytes()) {
            return tag(source, close + 2).map(|_| close);
        }
        at = close + 2;
    }
    None
}

fn comment(source: &str, open: usize) -> Option<usize> {
    let rest = &source[open..];
    if let Some(body) = rest.strip_prefix("<!--") {
        for short in [">", "->"] {
            if body.starts_with(short) {
                return Some(open + 4 + short.len());
            }
        }
        return body.find("-->").map(|end| open + 4 + end + 3);
    }
    rest.find('>').map(|end| open + end + 1)
}

fn is_space(b: u8) -> bool {
    b.is_ascii_whitespace()
}

fn name_end(bytes: &[u8], from: usize) -> usize {
    from + bytes[from..].iter().take_while(|b| !is_space(**b) && !matches!(b, b'/' | b'>')).count()
}

/// Reads a tag whose name starts at `from`. Returns it with the position after its `>`.
fn tag(source: &str, from: usize) -> Option<(Tag, usize)> {
    let bytes = source.as_bytes();
    let mut at = name_end(bytes, from);
    let name = clean_name(&source[from..at]);
    let mut attrs = Vec::new();
    loop {
        let mut self_closing = false;
        while let Some(b) = bytes.get(at).filter(|b| is_space(**b) || **b == b'/') {
            self_closing = *b == b'/';
            at += 1;
        }
        if *bytes.get(at)? == b'>' {
            return Some((Tag { name, attrs, self_closing }, at + 1));
        }
        let start = at;
        // A name may start with `=`, but not contain it.
        at += 1;
        while !is_space(*bytes.get(at)?) && !matches!(bytes[at], b'/' | b'>' | b'=') {
            at += 1;
        }
        let name = clean_name(&source[start..at]);
        let mut end = at;
        let mut value = String::new();
        let skip = |from: usize| from + bytes[from..].iter().take_while(|b| is_space(**b)).count();
        let equals = skip(at);
        if bytes.get(equals) == Some(&b'=') {
            at = skip(equals + 1);
            let raw = match *bytes.get(at)? {
                quote @ (b'"' | b'\'') => {
                    let from = at + 1;
                    let to = from + source[from..].find(char::from(quote))?;
                    at = to + 1;
                    from..to
                }
                _ => {
                    let from = at;
                    while !is_space(*bytes.get(at)?) && bytes[at] != b'>' {
                        at += 1;
                    }
                    from..at
                }
            };
            value = decode_value(&source[raw]);
            end = at;
        }
        attrs.push(RawAttr { name, value, span: start..end });
    }
}

fn clean_name(name: &str) -> String {
    name.to_ascii_lowercase().replace('\0', "\u{fffd}")
}

fn decode_value(raw: &str) -> String {
    let mut value = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(at) = rest.find('&') {
        value.push_str(&rest[..at]);
        rest = &rest[at + 1..];
        match reference(rest, true) {
            Reference::Char(c, length) => {
                value.push(c);
                rest = &rest[length..];
            }
            Reference::Unknown(_) | Reference::None => value.push('&'),
        }
    }
    value.push_str(rest);
    value.replace('\0', "\u{fffd}")
}
