//! Plain text out of Wrike's HTML dialect, for search and short descriptions.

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
    use super::plain;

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
