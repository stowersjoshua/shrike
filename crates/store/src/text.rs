//! Plain text out of Wrike's HTML dialect, for search and short descriptions.

use std::ops::Range;

/// Removes tags and resolves entities. Tags that separate blocks become a space, so that the
/// last word of one paragraph does not join the first of the next.
pub(crate) fn plain(markup: &str) -> String {
    let mut out = String::with_capacity(markup.len());
    let mut rest = markup;
    let mut ends = true;
    while let Some(at) = rest.find(['<', '&']) {
        push(&mut out, &rest[..at]);
        rest = &rest[at..];
        if let Some(tag) = rest.strip_prefix('<') {
            let starts_tag =
                tag.starts_with(|c: char| c.is_ascii_alphabetic() || c == '/' || c == '!');
            // Text without any end of a tag is only searched for one once.
            let end = if starts_tag && ends { tag.find('>') } else { None };
            ends &= !starts_tag || end.is_some();
            match end {
                Some(end) => {
                    let name = tag[..end].trim_start_matches('/');
                    let name = name.split(|c: char| !c.is_ascii_alphanumeric()).next();
                    let inline = ["a", "b", "i", "u", "s", "em", "strong", "span", "code", "font"];
                    if !name.is_some_and(|n| inline.iter().any(|i| n.eq_ignore_ascii_case(i))) {
                        push(&mut out, " ");
                    }
                    rest = &tag[end + 1..];
                }
                None => {
                    out.push('<');
                    rest = tag;
                }
            }
        } else {
            let (decoded, used) = entity(rest);
            push(&mut out, decoded.encode_utf8(&mut [0; 4]));
            rest = &rest[used..];
        }
    }
    push(&mut out, rest);
    out.truncate(out.trim_end().len());
    out
}

/// The markup without what it quotes, because a quote repeats what was said before.
pub(crate) fn without_quotes(markup: &str) -> String {
    let mut out = String::with_capacity(markup.len());
    let (mut depth, mut from) = (0_usize, 0);
    for (range, tag) in tags(markup).filter(|(_, tag)| tag.name == "blockquote") {
        if depth == 0 {
            out.push_str(&markup[from..range.start]);
            out.push(' ');
        }
        depth = if tag.closes { depth.saturating_sub(1) } else { depth + 1 };
        from = range.end;
    }
    if depth == 0 {
        out.push_str(&markup[from..]);
    }
    out
}

/// Whom the markup mentions: ids of contacts, `@assignees` or `@followers`.
pub(crate) fn mentions(markup: &str) -> Vec<String> {
    let links = tags(markup).filter(|(_, tag)| tag.name == "a" && !tag.closes);
    let mentions = links.filter(|(_, tag)| {
        let class = attribute(tag.rest, "class").unwrap_or_default();
        class.split_whitespace().any(|class| class == "stream-user-id")
    });
    mentions.filter_map(|(_, tag)| attribute(tag.rest, "rel")).collect()
}

struct Tag<'a> {
    name: String,
    closes: bool,
    /// Its attributes.
    rest: &'a str,
}

/// Every tag with its place. A `<` that does not start one is skipped.
fn tags(markup: &str) -> impl Iterator<Item = (Range<usize>, Tag<'_>)> {
    let mut at = 0;
    std::iter::from_fn(move || {
        loop {
            let end = at + markup[at..].find('>')?;
            let start = markup[at..end].rfind('<').map(|start| at + start);
            at = end + 1;
            let Some(start) = start else { continue };
            let inner = &markup[start + 1..end];
            let name = inner.strip_prefix('/').unwrap_or(inner);
            let length = name.find(|c: char| !c.is_ascii_alphanumeric()).unwrap_or(name.len());
            let tag = Tag {
                name: name[..length].to_ascii_lowercase(),
                closes: inner.starts_with('/'),
                rest: &name[length..],
            };
            return Some((start..end + 1, tag));
        }
    })
}

/// The value of an attribute, with its entities resolved.
fn attribute(mut rest: &str, wanted: &str) -> Option<String> {
    loop {
        rest = rest.trim_start_matches(|c: char| c.is_whitespace() || c == '/');
        if rest.is_empty() {
            return None;
        }
        let end = rest.find(|c: char| c.is_whitespace() || c == '=').unwrap_or(rest.len());
        let name = &rest[..end];
        rest = rest[end..].trim_start();
        let mut value = "";
        if let Some(after) = rest.strip_prefix('=') {
            let after = after.trim_start();
            let quote = after.chars().next().filter(|c| matches!(c, '"' | '\''));
            let (body, end) = match quote {
                Some(quote) => (&after[1..], after[1..].find(quote)),
                None => (after, after.find(char::is_whitespace)),
            };
            let end = end.unwrap_or(body.len());
            value = &body[..end];
            rest = body[end..].strip_prefix(['"', '\'']).unwrap_or(&body[end..]);
        }
        if name.eq_ignore_ascii_case(wanted) {
            return Some(plain(value));
        }
    }
}

/// Appends text with every run of white space reduced to one space.
fn push(out: &mut String, text: &str) {
    for c in text.chars() {
        if !c.is_whitespace() {
            out.push(c);
        } else if !out.is_empty() && !out.ends_with(' ') {
            out.push(' ');
        }
    }
}

/// The character at the start of `text`, which begins with `&`, and how many bytes it took.
fn entity(text: &str) -> (char, usize) {
    let end = text.bytes().take(10).position(|b| b == b';');
    let decoded = end.map(|end| &text[1..end]).and_then(|name| {
        let c = match name {
            "amp" => '&',
            "lt" => '<',
            "gt" => '>',
            "quot" => '"',
            "apos" => '\'',
            "nbsp" => ' ',
            _ => {
                let number = name.strip_prefix('#')?;
                let code = match number.strip_prefix(['x', 'X']) {
                    Some(hex) => u32::from_str_radix(hex, 16).ok()?,
                    None => number.parse().ok()?,
                };
                char::from_u32(code)?
            }
        };
        Some((c, name.len() + 2))
    });
    decoded.unwrap_or(('&', 1))
}

#[cfg(test)]
mod tests {
    use super::{mentions, plain, without_quotes};

    #[test]
    fn finds_whom_a_comment_mentions() {
        let mention = r#"<a class="stream-user-id avatar" rel="KUX1">&#64;Alex</a>"#;
        assert_eq!(mentions(&format!("2 < 3, {mention} and {mention}!")), ["KUX1", "KUX1"]);
        let group =
            "<A rel='&#64;followers' data-x = y CLASS='avatar stream-user-id quasi-contact'>";
        assert_eq!(mentions(group), ["@followers"]);
        for other in [
            "@Alex KUX1",
            r#"<a href="https://example.com" rel="KUX1">stream-user-id</a>"#,
            r#"<a class="stream-user-ids" rel="KUX1">x</a>"#,
            r#"&lt;a class="stream-user-id" rel="KUX1"&gt;"#,
            r#"<a class="stream-user-id">nobody</a>"#,
            r#"<a class="stream-user-id" rel="KUX1""#,
            "<",
            ">",
            "<>",
            "</>",
            "<a =>",
            "<a class=>",
            "<a class='",
        ] {
            assert_eq!(mentions(other), Vec::<String>::new(), "{other}");
        }
    }

    #[test]
    fn leaves_out_quotes_and_what_they_quote() {
        let quoted = r#"Yes.<blockquote data-user="KU">Old <blockquote>older</blockquote> old"#;
        assert_eq!(plain(&without_quotes(&format!("{quoted}</blockquote>Now?"))), "Yes. Now?");
        assert_eq!(plain(&without_quotes(quoted)), "Yes.");
        assert_eq!(without_quotes("a <b>c</b> </p>"), "a <b>c</b> </p>");
    }

    #[test]
    fn keeps_the_words_and_drops_the_markup() {
        assert_eq!(plain("<p>Order <b>tim</b>ber</p><p>Today</p>"), "Order timber Today");
        assert_eq!(plain("a &amp; b&nbsp;&lt;c&gt; &#8364;&#x41;"), "a & b <c> €A");
        assert_eq!(plain("one<br/>two  \n three"), "one two three");
        assert_eq!(plain("<a href=\"https://example.com\">link</a>"), "link");
    }

    #[test]
    fn survives_text_that_only_looks_like_markup() {
        assert_eq!(plain("2 < 3 & 4 &unknown; <"), "2 < 3 & 4 &unknown; <");
        assert_eq!(plain("&"), "&");
        assert_eq!(plain("é&é;"), "é&é;");
    }

    #[test]
    fn long_text_without_any_end_of_a_tag_is_read_in_one_pass() {
        let start = std::time::Instant::now();
        for piece in ["<a", "&", "<1", "<a &"] {
            let text = piece.repeat(2_000_000 / piece.len());
            assert_eq!(plain(&text), text);
        }
        // Looking for the end again at every start takes minutes.
        assert!(start.elapsed() < std::time::Duration::from_secs(20));
    }
}
