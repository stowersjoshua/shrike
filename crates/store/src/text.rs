//! Plain text out of Wrike's HTML dialect, for search and short descriptions.

/// Removes tags and resolves entities. Tags that separate blocks become a space, so that the
/// last word of one paragraph does not join the first of the next.
pub(crate) fn plain(markup: &str) -> String {
    let mut out = String::with_capacity(markup.len());
    let mut rest = markup;
    while let Some(at) = rest.find(['<', '&']) {
        push(&mut out, &rest[..at]);
        rest = &rest[at..];
        if let Some(tag) = rest.strip_prefix('<') {
            let starts_tag =
                tag.starts_with(|c: char| c.is_ascii_alphabetic() || c == '/' || c == '!');
            match tag.find('>').filter(|_| starts_tag) {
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
    let named = text[1..].split_once(';').filter(|(name, _)| name.len() <= 8);
    let decoded = named.and_then(|(name, _)| {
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
}
