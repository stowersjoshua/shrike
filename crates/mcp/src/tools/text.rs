//! Descriptions and comments that an agent writes.

use markup::{Block, Content, Document, Image, Inline, List, Mention, Paragraph};
use model::{Catalog, ContactId};

use super::Said;

/// By these a text is known to be HTML. Anything else with a `<` is text about programs or
/// numbers.
const TAGS: [&str; 28] = [
    "a",
    "b",
    "blockquote",
    "br",
    "code",
    "em",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "hr",
    "i",
    "img",
    "input",
    "label",
    "li",
    "ol",
    "p",
    "pre",
    "s",
    "span",
    "strong",
    "table",
    "td",
    "u",
    "ul",
];

/// Characters that Wrike takes in one comment.
const LONGEST_COMMENT: usize = 20_000;

/// A text in the form that Wrike has, from HTML or from plain text.
///
/// `before` is what it replaces. HTML that is not known may stay, but no more may come: nobody
/// could tell the user what it does, and it could mention people.
pub(super) fn read_text(catalog: &Catalog, text: &str, before: &str) -> Said<String> {
    let old = Document::parse(before);
    let old_parts = unknown_parts(&old.blocks);
    // Whoever changes a text has read it as HTML, and that can be without a tag that is known.
    let is_changed_html = !before.is_empty()
        && (has_reference(text) || old_parts.iter().any(|part| text.contains(part)));
    let document = match is_html(text) || is_changed_html {
        true if !has_lines(text) => Document::parse(&with_breaks(text, &old_parts)),
        true => Document::parse(text),
        false => Document::from_plain_text(text),
    };
    let mut unknown = unknown_parts(&document.blocks);
    for part in old_parts {
        if let Some(at) = unknown.iter().position(|other| *other == part) {
            unknown.swap_remove(at);
        }
    }
    if let Some(part) = unknown.first() {
        let start: String = part.chars().take(60).collect();
        return Err(format!(
            "Shrike does not know this HTML: {start}. Use only {}, and mention people with the \
             argument for that.",
            TAGS.join(", ")
        ));
    }
    let html = if document.blocks.is_empty() { String::new() } else { document.to_html() };
    if hidden_mentions(&html, &document) > hidden_mentions(before, &old) {
        return Err("This text has a mention that Shrike cannot read. Mention people with the \
                    argument for that."
            .to_owned());
    }
    for mention in added(&document, &old) {
        if !mention.starts_with('@') && person(catalog, &mention).is_none() {
            return Err("This text mentions somebody who does not exist. Mention people with the \
                        argument for that."
                .to_owned());
        }
    }
    Ok(html)
}

/// What a comment says, with the people in front whom it is for.
pub(super) fn read_comment(
    catalog: &Catalog,
    text: &str,
    before: &str,
    mention: &[ContactId],
) -> Said<String> {
    let html = read_text(catalog, text, before)?;
    let mut document = Document::parse(&html);
    if document.plain_text().trim().is_empty() {
        return Err("The comment is empty.".to_owned());
    }
    let mut people = Vec::new();
    for id in mention {
        let person = catalog.contacts.get(id).filter(|person| person.active);
        let person = person.filter(|person| !person.mention_key.is_empty());
        let person = person.ok_or("One of these people cannot be mentioned.")?;
        people.push(Inline::from(Mention::new(&person.mention_key, &person.name)));
        people.push(Inline::text(" "));
    }
    if !people.is_empty() {
        match document.blocks.first_mut() {
            Some(Block::Paragraph(first)) if first.check.is_none() => {
                first.content.splice(0..0, people);
            }
            _ => {
                let first = Paragraph { content: people, ..Paragraph::default() };
                document.blocks.insert(0, Block::Paragraph(first));
            }
        }
    }
    let html = document.to_html();
    if html.chars().count() > LONGEST_COMMENT {
        return Err(format!("A comment can have {LONGEST_COMMENT} characters. This is longer."));
    }
    Ok(html)
}

/// The old text, an empty line and then the new one.
pub(super) fn append(before: &str, more: &str) -> String {
    let mut document = Document::parse(before);
    if !document.blocks.is_empty() {
        document.blocks.push(Block::Paragraph(Paragraph::default()));
    }
    document.blocks.extend(Document::parse(more).blocks);
    document.to_html()
}

/// Whether two texts are the same for a reader.
pub(super) fn is_same(one: &str, other: &str) -> bool {
    Document::parse(one) == Document::parse(other)
}

/// Whom a text mentions that the one before did not, by name.
pub(super) fn new_mentions(catalog: &Catalog, text: &str, before: &str) -> Vec<String> {
    let added = added(&Document::parse(text), &Document::parse(before));
    let name = |key: String| match key.strip_prefix('@') {
        // The label can say anything, so it is not shown.
        Some("followers") => "everybody who follows the task".to_owned(),
        Some("assignees") => "everybody the task is assigned to".to_owned(),
        _ => person(catalog, &key).unwrap_or("somebody unknown").to_owned(),
    };
    added.into_iter().map(name).collect()
}

fn person<'a>(catalog: &'a Catalog, key: &str) -> Option<&'a str> {
    let person = catalog.contacts.values().find(|person| person.mention_key == key)?;
    Some(&person.name)
}

/// Mentioning somebody twice notifies them no more than once, but a second time after an edit.
fn added(document: &Document, old: &Document) -> Vec<String> {
    let mut old: Vec<&str> = old.mentions().into_iter().map(|m| m.contact.as_str()).collect();
    let mut added = Vec::new();
    for mention in document.mentions() {
        match old.iter().position(|key| *key == mention.contact) {
            Some(at) => drop(old.swap_remove(at)),
            None => added.push(mention.contact.clone()),
        }
    }
    added
}

fn hidden_mentions(html: &str, document: &Document) -> usize {
    let all = html.to_ascii_lowercase().matches("stream-user-id").count();
    all.saturating_sub(document.mentions().len())
}

fn is_html(text: &str) -> bool {
    text.match_indices('<').any(|(at, _)| {
        let tag = text[at + 1..].trim_start_matches('/');
        let end = tag.find(|c: char| !c.is_ascii_alphanumeric()).unwrap_or(tag.len());
        let (name, rest) = tag.split_at(end);
        let is_tag = rest.starts_with(['>', '/']) || rest.starts_with(char::is_whitespace);
        let known = || TAGS.iter().any(|tag| tag.eq_ignore_ascii_case(name));
        is_tag && known() && rest.contains('>')
    })
}

/// Whether HTML makes its own lines, so that line endings in it mean nothing.
fn has_lines(text: &str) -> bool {
    const WITHOUT: [&str; 11] =
        ["a", "b", "code", "em", "i", "img", "input", "label", "s", "span", "strong"];
    let text = text.to_ascii_lowercase();
    TAGS.iter().filter(|tag| **tag != "u" && !WITHOUT.contains(tag)).any(|tag| {
        let after = |(at, _)| text[at + 1 + tag.len()..].chars().next();
        let ends = |c: char| c == '>' || c == '/' || c.is_whitespace();
        text.match_indices(&format!("<{tag}")).any(|found| after(found).is_some_and(ends))
    })
}

/// With line endings as HTML writes them, but not within a tag. What is in `kept` stays as it is.
fn with_breaks(text: &str, kept: &[&str]) -> String {
    let is_block = |part: &str| matches!(Document::parse(part).blocks[..], [Block::Opaque(_)]);
    let kept: Vec<(&str, bool)> = kept.iter().map(|part| (*part, is_block(part))).collect();
    let next = |rest: &str| {
        let found = kept.iter().copied().filter(|(part, _)| rest.starts_with(part));
        found.max_by_key(|(part, _)| part.len())
    };
    let mut html = String::with_capacity(text.len());
    let mut rest = text;
    let mut is_in_tag = false;
    let mut quote = None;
    // A block has its own lines, so a line ending beside it means nothing.
    let mut is_after_block = false;
    while let Some(c) = rest.chars().next() {
        if !is_in_tag && let Some((part, is_block)) = next(rest) {
            html.push_str(part);
            rest = &rest[part.len()..];
            is_after_block = is_block;
            continue;
        }
        let line = rest.strip_prefix("\r\n").or_else(|| rest.strip_prefix('\n'));
        if !is_in_tag && let Some(after) = line {
            let is_beside_block = is_after_block || next(after).is_some_and(|(_, block)| block);
            html.push_str(if is_beside_block { "\n" } else { "<br>" });
            rest = after;
            is_after_block = false;
            continue;
        }
        match c {
            '<' if !is_in_tag => {
                let begins = |c: char| c.is_ascii_alphabetic() || matches!(c, '/' | '!' | '?');
                is_in_tag = rest[1..].starts_with(begins);
            }
            '>' if quote.is_none() => is_in_tag = false,
            '"' | '\'' if is_in_tag && quote.is_none() => quote = Some(c),
            c if quote == Some(c) => quote = None,
            _ => {}
        }
        html.push(c);
        rest = &rest[c.len_utf8()..];
        is_after_block = false;
    }
    html
}

/// Whether there is something like `&amp;` or `&#39;`.
fn has_reference(text: &str) -> bool {
    text.match_indices('&').any(|(at, _)| {
        let name = text[at + 1..].split_once(';').map_or("", |(name, _)| name);
        let is_number = name.strip_prefix('#').is_some_and(|number| {
            !number.is_empty() && number.trim_start_matches(['x', 'X']).chars().all(is_hex)
        });
        is_number || ["amp", "lt", "gt", "quot", "apos", "nbsp"].contains(&name)
    })
}

fn is_hex(c: char) -> bool {
    c.is_ascii_hexdigit()
}

/// The text for somebody who has to judge it: with the addresses behind links and pictures, which
/// do not show otherwise.
pub(super) fn readable(markup: &str) -> String {
    let mut document = Document::parse(markup);
    spell_out(&mut document.blocks);
    document.plain_text()
}

fn spell_out(blocks: &mut [Block]) {
    for block in blocks {
        match block {
            Block::Paragraph(Paragraph { content, .. }) | Block::Heading { content, .. } => {
                *content = with_addresses(std::mem::take(content));
            }
            Block::List(list) => list.items.iter_mut().for_each(|i| spell_out(&mut i.blocks)),
            Block::Quote { blocks, .. } => spell_out(blocks),
            Block::Table(table) => {
                let cells = table.rows.iter_mut().flat_map(|row| &mut row.cells);
                cells.for_each(|cell| spell_out(&mut cell.blocks));
            }
            Block::Image(image) => {
                let text = Inline::text(picture(image));
                *block =
                    Block::Paragraph(Paragraph { content: vec![text], ..Paragraph::default() });
            }
            Block::Opaque(_) | Block::Code(_) | Block::Divider => {}
        }
    }
}

fn with_addresses(content: Vec<Inline>) -> Vec<Inline> {
    let mut all = Vec::new();
    let mut content = content.into_iter().peekable();
    while let Some(mut inline) = content.next() {
        let link = inline.style.link.clone();
        if let Content::Image(image) = &inline.content {
            inline.content = Content::Text(picture(image));
        }
        all.push(inline);
        // One link can be in several pieces.
        if let Some(link) = link
            && content.peek().is_none_or(|next| next.style.link.as_ref() != Some(&link))
        {
            all.push(Inline::text(format!(" ({})", link.href())));
        }
    }
    all
}

fn picture(image: &Image) -> String {
    format!("[picture {} {}]", image.alt(), image.src)
}

fn unknown_parts(blocks: &[Block]) -> Vec<&str> {
    let mut found = Vec::new();
    gather(blocks, &mut found);
    found
}

fn gather<'a>(blocks: &'a [Block], found: &mut Vec<&'a str>) {
    for block in blocks {
        match block {
            Block::Paragraph(Paragraph { content, .. }) | Block::Heading { content, .. } => {
                found.extend(content.iter().filter_map(|inline| match &inline.content {
                    Content::Opaque(opaque) => Some(opaque.source()),
                    _ => None,
                }));
            }
            Block::List(List { items, .. }) => {
                items.iter().for_each(|item| gather(&item.blocks, found));
            }
            Block::Quote { blocks, .. } => gather(blocks, found),
            Block::Table(table) => {
                let cells = table.rows.iter().flat_map(|row| &row.cells);
                cells.for_each(|cell| gather(&cell.blocks, found));
            }
            Block::Opaque(opaque) => found.push(opaque.source()),
            Block::Code(_) | Block::Image(_) | Block::Divider => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use demo::DemoBackend;
    use demo::known::people::{MARA, THEO};
    use model::Backend;

    use super::*;

    fn read(text: &str, before: &str) -> Said<String> {
        read_text(&DemoBackend::new().catalog(), text, before)
    }

    #[test]
    fn plain_text_keeps_its_lines_and_what_looks_like_a_tag() {
        assert_eq!(read("one\ntwo", "").unwrap(), "one<br />two");
        let text = read("if a < b, use Vec<String>", "").unwrap();
        assert_eq!(Document::parse(&text).plain_text(), "if a < b, use Vec<String>");
        assert_eq!(read("", "").unwrap(), "");
        assert_eq!(read("so <b>bold</b>", "").unwrap(), "so <b>bold</b>");
        let text =
            read("<b>Status</b>\nDone: motor\r\n<a\nhref=\"https://a.b\">x</a>", "").unwrap();
        assert_eq!(Document::parse(&text).plain_text(), "Status\nDone: motor\nx");
        let text = read("<b>Limits</b>\nload < 5 kg\nheight < 2 m\nDone", "").unwrap();
        let text = Document::parse(&text).plain_text();
        assert_eq!(text, "Limits\nload < 5 kg\nheight < 2 m\nDone");
        let text = read("<a href=\"https://a.b\" title=\"a > b\nc\">x</a>\ny", "").unwrap();
        assert!(!text.contains("&lt;br"), "{text}");
        assert_eq!(Document::parse(&text).plain_text(), "x\ny");
        // Here the tags say where lines end.
        let text = read("<p>one\ntwo</p>\n<p>three</p>", "").unwrap();
        assert_eq!(Document::parse(&text).plain_text(), "one two\nthree");
    }

    #[test]
    fn a_text_that_was_read_as_html_goes_back_without_a_change() {
        for before in ["Don&#39;t call Q&amp;A", "<div>odd</div>", "a &lt;b&gt; c"] {
            let html = Document::parse(before).to_html();
            assert_eq!(Document::parse(&read(&html, before).unwrap()), Document::parse(before));
            let more = read(&format!("{html} &#43; more"), before).unwrap();
            let more = Document::parse(&more).plain_text();
            assert!(more.ends_with("+ more") && !more.contains("&#"), "{more}");
        }
        // Nobody read anything here, so it is about HTML.
        let text = read("write &amp; in HTML", "").unwrap();
        assert_eq!(Document::parse(&text).plain_text(), "write &amp; in HTML");
    }

    #[test]
    fn line_endings_in_html_that_is_not_known_stay_as_they_are() {
        for before in [
            "<div>one\ntwo</div>",
            "<div>one</div>\n<div>two</div>",
            "a <sup>one\r\ntwo</sup> b",
            "<dl>\n<dt>one</dt>\n</dl>",
        ] {
            let html = Document::parse(before).to_html();
            let same = read(&html, before).unwrap();
            assert_eq!(Document::parse(&same), Document::parse(before), "{before:?}");
            let more = read(&format!("{html}\nmore\nand more"), before).unwrap();
            let more = Document::parse(&more).plain_text();
            assert!(more.ends_with("more\nand more"), "{more:?}");
        }
    }

    #[test]
    fn whoever_judges_a_text_sees_where_links_lead() {
        let text = r#"see <a href="https://example.com/a">the <b>plan</b></a> now"#;
        assert_eq!(readable(text), "see the plan (https://example.com/a) now");
    }

    #[test]
    fn unknown_html_may_stay_but_not_come() {
        let old = "a<div>b</div>";
        assert!(read("<br>a<div>b</div>", old).is_ok());
        assert!(read("a<div>b</div><div>c</div><br>", old).is_err());
        assert!(read("<div>x</div><br>", "").unwrap_err().contains("<div>"));
    }

    #[test]
    fn nobody_is_mentioned_without_being_named() {
        let catalog = DemoBackend::new().catalog();
        let mention = demo::mention(MARA, "Somebody Else");
        let names = |text: &str, before: &str| {
            let text = read_text(&catalog, text, before).unwrap();
            new_mentions(&catalog, &text, before)
        };
        let mara = catalog.contacts[&MARA].name.clone();
        assert_eq!(names(&mention, ""), [mara.as_str()]);
        assert!(names(&format!("{mention}<br>more"), &mention).is_empty());
        assert_eq!(names(&format!("{mention} {mention}"), &mention), [mara]);
        let all = r#"<a class="stream-user-id" rel="@followers">@one</a>"#;
        assert_eq!(names(all, ""), ["everybody who follows the task"]);
        for smuggled in [
            format!("<div>{all}</div><br>"),
            r#"<a class="stream-user-id" rel="NOBODY">@x</a>"#.to_owned(),
            r#"<a class="stream-user-id">@x</a>"#.to_owned(),
            r#"<a href="https://example.com" class="x-Stream-User-Id" rel="KDEMO001">x</a>"#
                .to_owned(),
        ] {
            assert!(read(&smuggled, "").is_err(), "{smuggled}");
        }
    }

    #[test]
    fn a_comment_begins_with_the_people_it_is_for() {
        let catalog = DemoBackend::new().catalog();
        let html = read_comment(&catalog, "please look", "", &[MARA, THEO]).unwrap();
        assert_eq!(new_mentions(&catalog, &html, "").len(), 2);
        assert!(Document::parse(&html).plain_text().ends_with(" please look"));
        assert!(read_comment(&catalog, " \n", "", &[]).is_err());
        let list = read_comment(&catalog, "<ul><li>one</li></ul>", "", &[MARA]).unwrap();
        assert_eq!(new_mentions(&catalog, &list, "").len(), 1);
    }

    #[test]
    fn more_text_leaves_the_old_as_it_is() {
        let old = "<h2>Plan</h2><div data-x=\"1\">odd</div>";
        let all = append(old, "and more");
        assert!(all.contains("<div data-x=\"1\">odd</div>"));
        assert!(all.ends_with("and more"));
        assert_eq!(append("", "new"), "new");
    }
}
