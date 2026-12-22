//! Just enough HTML for a fake server. The real thing is in the `markup` crate.

/// How Wrike writes these in texts.
const PUNCTUATION: [(&str, &str); 6] = [
    ("\"", "&#34;"),
    ("=", "&#61;"),
    ("'", "&#39;"),
    ("`", "&#96;"),
    ("+", "&#43;"),
    ("@", "&#64;"),
];

/// The text between the tags, with the common entities resolved.
pub(crate) fn without_tags(html: &str) -> String {
    let mut text = String::with_capacity(html.len());
    let mut in_tag = false;
    for letter in html.chars() {
        match letter {
            '<' => in_tag = true,
            '>' if in_tag => in_tag = false,
            _ if in_tag => {}
            _ => text.push(letter),
        }
    }
    for (letter, code) in PUNCTUATION {
        text = text.replace(code, letter);
    }
    // The ampersand last, or "&amp;lt;" would become "<".
    text.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&amp;", "&")
}

pub(crate) fn escaped(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// The first part of a description as plain text.
pub(crate) fn brief(html: &str) -> String {
    without_tags(&html.replace("<br", " <br").replace("</li>", " ")).chars().take(120).collect()
}

/// The same description written differently, as a server that parses and prints it again would send:
/// other tags, and punctuation as numbers.
pub(crate) fn rewritten(html: &str) -> String {
    let html = [
        ("<strong>", "<b>"),
        ("</strong>", "</b>"),
        ("<em>", "<i>"),
        ("</em>", "</i>"),
        ("<br/>", "<br />"),
        ("<br>", "<br />"),
    ]
    .into_iter()
    .fold(html.to_owned(), |html, (from, to)| html.replace(from, to));
    let mut result = String::with_capacity(html.len());
    let mut in_tag = false;
    for letter in html.chars() {
        in_tag = (in_tag || letter == '<') && letter != '>';
        let mut buffer = [0; 4];
        let letter: &str = letter.encode_utf8(&mut buffer);
        let code = PUNCTUATION.iter().find(|(known, _)| !in_tag && *known == letter);
        result.push_str(code.map_or(letter, |(_, code)| code));
    }
    result
}
