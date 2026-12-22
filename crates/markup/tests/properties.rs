//! Properties that hold for any input.

use std::time::{Duration, Instant};

use markup::{
    Block, Check, Color, Content, Document, Inline, Line, LineKind, ObjectRange, RichText, Style,
    StyledRange, set_checkbox, to_pango,
};
use proptest::prelude::*;

/// Pieces that are likely to break something when put side by side.
const PIECES: &[&str] = &[
    "<b>",
    "</b>",
    "<strong>",
    "</strong>",
    "<i>",
    "</i>",
    "<em>",
    "</em>",
    "<u>",
    "</u>",
    "<s>",
    "</s>",
    "<code>",
    "</code>",
    "<b class=q>",
    "<span>",
    "</span>",
    "<span style=\"color:#E1BEE7\">",
    "<span style='background-color: rgb(1,2,3);'>",
    "<span style=\"color: #fff; background-color: #000\">",
    "<ul class=\"checklist\" style=\"list-style-type: none;\">",
    "&#64;",
    "<span style=\"font-size:9px\">",
    "<p>",
    "</p>",
    "<p class=\"a\">",
    "<h1>",
    "</h1>",
    "<h2>",
    "</h2>",
    "<ul>",
    "</ul>",
    "<ol start=3>",
    "</ol>",
    "<li>",
    "</li>",
    "<table>",
    "</table>",
    "<tbody>",
    "</tbody>",
    "<tr>",
    "</tr>",
    "<td>",
    "</td>",
    "<th colspan=2>",
    "</th>",
    "<blockquote>",
    "</blockquote>",
    "<blockquote data-entrytype=\"task\">",
    "<pre>",
    "</pre>",
    "<pre>\n",
    "<hr>",
    "<hr class=x>",
    "<br>",
    "<br/>",
    "<div>",
    "</div>",
    "<foo>",
    "</foo>",
    "<foo/>",
    "<bar a=1 =b a=2>",
    "</bar>",
    "<img src=\"a\" alt=\"pic\">",
    "<img>",
    "<a href=\"https://example.com/?a&amp;b\">",
    "<a href=\"javascript:x\">",
    "<a>",
    "</a>",
    "<a class=\"stream-user-id avatar\" rel=\"KU1\">",
    "<a class=stream-user-id>",
    "<label>",
    "<label for=\"i\">",
    "</label>",
    "<input type=\"checkbox\">",
    "<input type=checkbox checked>",
    "<input type=\"text\">",
    "<!--c-->",
    "<!-->",
    "<!---->",
    "<!--<a-->",
    "<!doctype x>",
    "<script>x<b></script>",
    "<title>t</title>",
    "\n",
    " ",
    "  ",
    "\t",
    "\r\n",
    "&nbsp;",
    "&amp;",
    "&lt;",
    "&",
    "&#",
    "&#0;",
    "&#10;",
    "&#x2028;",
    "&foo;",
    "&copy",
    "\u{2028}",
    "\u{2029}",
    "\u{fffc}",
    "\0",
    "\u{1}",
    "<",
    ">",
    "\"",
    "'",
    "é",
    "👩‍👩‍👧",
    "x",
    "y",
];

/// Markup that never ends, which turns all that follows into text.
const UNFINISHED: &[&str] =
    &["<!--", "<a href=\"", "<b", "<script>", "</", "<?", "<title></title a='"];

fn soup() -> impl Strategy<Value = String> {
    let piece = prop_oneof![
        200 => prop::sample::select(PIECES),
        1 => prop::sample::select(UNFINISHED),
    ];
    prop::collection::vec(piece, 0..40).prop_map(|pieces| pieces.concat())
}

/// Every line of a tree that is shown as one label.
fn labels(blocks: &[Block], out: &mut Vec<String>) {
    for block in blocks {
        match block {
            Block::Paragraph(p) => out.push(to_pango(&p.content)),
            Block::Heading { content, .. } => out.push(to_pango(content)),
            Block::List(list) => list.items.iter().for_each(|item| labels(&item.blocks, out)),
            Block::Quote { blocks, .. } => labels(blocks, out),
            Block::Table(table) => table
                .rows
                .iter()
                .flat_map(|row| &row.cells)
                .for_each(|cell| labels(&cell.blocks, out)),
            Block::Code(_) | Block::Image(_) | Block::Divider | Block::Opaque(_) => {}
        }
    }
}

fn check_pango(markup: &str) {
    let wrapped = format!("<markup>{markup}</markup>");
    let xml = roxmltree::Document::parse(&wrapped).unwrap_or_else(|e| panic!("{e}: {markup:?}"));
    for node in xml.descendants().filter(roxmltree::Node::is_element).skip(1) {
        let name = node.tag_name().name();
        assert!(["a", "span", "b", "i", "u", "s", "tt"].contains(&name), "{name}");
        if name == "a" {
            let href = node.attribute("href").unwrap_or_default().to_ascii_lowercase();
            let safe = ["http://", "https://", "mailto:"];
            assert!(safe.iter().any(|scheme| href.starts_with(scheme)), "{href}");
        }
    }
}

fn check_everything(source: &str) {
    let document = Document::parse(source);
    let html = document.to_html();
    let again = Document::parse(&html);
    assert_eq!(again, document, "source {source:?}\nhtml {html:?}");
    assert_eq!(again.to_html(), html);
    assert_eq!(again.plain_text(), document.plain_text());

    let rich = RichText::from(&document);
    assert_eq!(rich.text.split('\n').count(), rich.lines.len().max(1), "{rich:?}");
    assert!(!rich.text.contains(['\r', '\0', '\u{2029}']));
    assert_eq!(rich.to_document(), document, "source {source:?}\nrich {rich:?}");

    let mut pango = Vec::new();
    labels(&document.blocks, &mut pango);
    pango.iter().for_each(|markup| check_pango(markup));

    assert!(document.preview(12).chars().count() <= 12);
}

/// Ticking an item changes that item and nothing else, in the tree and in the bytes.
fn check_ticking(source: &str) {
    let before: Vec<Check> = Document::parse(source).checks().into_iter().cloned().collect();
    assert_eq!(set_checkbox(source, before.len(), true), None);
    for (index, check) in before.iter().enumerate() {
        assert_eq!(set_checkbox(source, index, check.checked).as_deref(), Some(source));
        let ticked = set_checkbox(source, index, !check.checked).unwrap_or_default();
        let mut expected = before.clone();
        expected[index].checked = !check.checked;
        let after = Document::parse(&ticked);
        assert_eq!(after.checks(), expected.iter().collect::<Vec<_>>(), "{source:?}\n{ticked:?}");
        let (short, long) =
            if check.checked { (&ticked, source) } else { (&source.into(), &*ticked) };
        let (short, long) = (short.as_bytes(), long.as_bytes());
        let same_start = short.iter().zip(long).take_while(|(a, b)| a == b).count();
        let same_end =
            short.iter().rev().zip(long.iter().rev()).take_while(|(a, b)| a == b).count();
        assert!(same_start + same_end >= short.len(), "{source:?}\n{ticked:?}");
    }
}

fn style() -> impl Strategy<Value = Style> {
    let link = prop::option::weighted(
        0.2,
        prop::sample::select(vec!["https://example.com/a\"&<b>", "mailto:a@example.com"]),
    );
    let color = || prop::option::weighted(0.2, Just(Color { red: 1, green: 200, blue: 3 }));
    (any::<[bool; 5]>(), color(), color(), link).prop_map(
        |([bold, italic, underline, strike, code], color, background, link)| Style {
            bold,
            italic,
            underline,
            strike,
            code,
            color,
            background,
            link: link.and_then(markup::Link::new),
        },
    )
}

fn line() -> impl Strategy<Value = Line> {
    let kind = prop_oneof![
        Just(LineKind::Paragraph),
        (1u8..=6).prop_map(|level| LineKind::Heading { level, attrs: Default::default() }),
        (0usize..50, any::<bool>()).prop_map(|(depth, ordered)| LineKind::Item {
            depth,
            ordered,
            list_attrs: Default::default(),
            attrs: Default::default(),
        }),
        Just(LineKind::Quote { attrs: Default::default() }),
        Just(LineKind::Code),
        soup().prop_map(|source| {
            let first = Document::parse(&source).blocks.into_iter().next();
            LineKind::Object(first.unwrap_or(Block::Divider))
        }),
    ];
    let check = prop::option::weighted(0.2, any::<bool>().prop_map(Check::new));
    let element = prop::option::weighted(0.2, Just(Default::default()));
    (kind, check, element, any::<bool>()).prop_map(|(kind, check, element, restart)| Line {
        kind,
        check,
        element,
        restart,
    })
}

fn object() -> impl Strategy<Value = Content> {
    soup().prop_map(|source| {
        let content = Document::parse(&source).blocks.into_iter().find_map(|block| match block {
            Block::Paragraph(p) => p.content.into_iter().find_map(|inline| match inline.content {
                Content::Text(_) | Content::LineBreak => None,
                object => Some(object),
            }),
            _ => None,
        });
        content.unwrap_or_else(|| Content::Mention(markup::Mention::new("KU1", "x")))
    })
}

/// States a buffer could be in after careless editing, with ranges that may not fit.
fn rich_text() -> impl Strategy<Value = RichText> {
    let range = || (0usize..40, 0usize..12).prop_map(|(start, length)| start..start + length);
    let text = prop::collection::vec(
        prop::sample::select(vec![
            "a", "b ", " ", "\n", "\u{fffc}", "@x", "é", "\u{2028}", "<", "&amp;", "\r", "\0",
        ]),
        0..30,
    );
    (
        text.prop_map(|pieces| pieces.concat()),
        prop::collection::vec(line(), 0..12),
        prop::collection::vec((range(), style()), 0..8),
        prop::collection::vec((range(), object()), 0..4),
    )
        .prop_map(|(text, lines, spans, objects)| {
            let spans =
                spans.into_iter().map(|(range, style)| StyledRange { range, style }).collect();
            // Put each object where its text really is, if there is such a place.
            let objects = objects
                .into_iter()
                .map(|(range, content)| {
                    let shown = match &content {
                        Content::Mention(mention) => mention.label.as_str(),
                        _ => "\u{fffc}",
                    };
                    let found = text.find(shown).map(|at| at..at + shown.len());
                    ObjectRange { range: found.unwrap_or(range), content }
                })
                .collect();
            RichText { text, lines, spans, objects }
        })
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 2000, failure_persistence: None, ..Default::default() })]

    #[test]
    fn any_text_survives_a_round_trip(source in ".{0,200}") {
        check_everything(&source);
        check_ticking(&source);
    }

    #[test]
    fn any_markup_survives_a_round_trip(source in soup()) {
        check_everything(&source);
        check_ticking(&source);
    }

    #[test]
    fn any_words_between_tags_stay_readable_and_in_order(
        pieces in prop::collection::vec(
            prop_oneof![prop::sample::select(PIECES), Just("WORD")], 0..60)
    ) {
        let mut words = Vec::new();
        let mut source = String::new();
        for piece in pieces {
            // Text that would become part of a word is of no interest here.
            if piece == "WORD" {
                words.push(format!("w{}w", words.len()));
                source.push_str(&format!("\u{b7}{}\u{b7}", words[words.len() - 1]));
            } else if !matches!(piece, "&" | "&#" | "&copy" | "<") {
                source.push_str(piece);
            }
        }
        let text = Document::parse(&source).plain_text();
        let found: Vec<_> = text
            .split(|c: char| !c.is_ascii_alphanumeric())
            .filter(|word| word.len() > 2 && word.starts_with('w') && word.ends_with('w'))
            .collect();
        prop_assert_eq!(found, words, "{}", source);
    }

    #[test]
    fn typed_text_is_kept_exactly(lines in prop::collection::vec("[ -~é]*[!-~]", 0..6)) {
        let typed = lines.join("\n");
        let document = Document::from_plain_text(&typed);
        prop_assert!(document.is_fully_editable());
        prop_assert_eq!(document.plain_text(), typed);
    }

    #[test]
    fn any_buffer_state_gives_a_document(rich in rich_text()) {
        let document = rich.to_document();
        prop_assert_eq!(RichText::from(&document).to_document(), document.clone());
        check_everything(&document.to_html());
        // Nothing the user typed may be lost.
        let letters = |text: &str| text.chars().filter(|c| "ab<é&".contains(*c)).count();
        let typed = letters(&rich.text);
        prop_assert!(letters(&document.plain_text()) >= typed, "{:?}\n{:?}", rich, document);
    }

    #[test]
    fn any_content_gives_well_formed_pango(
        pieces in prop::collection::vec((".{0,8}", style()), 0..12)
    ) {
        let content: Vec<_> =
            pieces.into_iter().map(|(text, style)| Inline::new(Content::Text(text), style)).collect();
        check_pango(&to_pango(&content));
    }
}

/// Input that makes careless parsers take quadratic time or run out of stack.
#[test]
fn hostile_input_takes_linear_time_and_space() {
    const SIZE: usize = 100_000;
    let fill = |piece: &str| piece.repeat(SIZE / piece.len());
    let long = "x".repeat(20_000);
    let mut inputs: Vec<String> = PIECES.iter().map(|piece| fill(piece)).collect();
    inputs.extend(UNFINISHED.iter().map(|piece| fill(piece)));
    for (first, second) in [
        ("<i>", "</b>"),
        ("<foo>", "</bar>"),
        ("<foo>", "</foo>"),
        ("<span>", "<td>x"),
        ("<ul><li>", "</p>"),
        ("<ul><li>", "</li></ul>"),
        ("<table><tr><td>", "</td></tr></table>"),
        ("<blockquote>", "x</blockquote>"),
        ("<b class=q>", "</b>"),
    ] {
        inputs.push(fill(first) + &fill(second));
        inputs.push(format!("<bar><p>{}{}", fill(first), fill(second)));
    }
    for start in [
        format!("<a href=\"https://example.com/{long}\">"),
        format!("<b><a href=\"https://example.com/{long}\">x</b>"),
        format!("<p class=\"{long}\">"),
        format!("<ul class=\"{long}\"><li>"),
        format!("<label class=\"{long}\"><input type=checkbox class=\"{long}\">"),
        "<b><i><u><s><code><span style=\"color:#000000\">".to_owned(),
        "<table><tr><td>".to_owned(),
        "<ul>".to_owned(),
    ] {
        for piece in [
            "x<br>",
            "<li>x",
            "<p>x",
            "<td>x",
            "<b>x</b>",
            "<br><input type=checkbox>x",
            "x<!--<a-->",
            "</b><foo><a>x</a></foo>",
            "<label><input type=checkbox></label>",
            " \n",
            "<h2>x",
        ] {
            inputs.push(start.clone() + &fill(piece));
        }
    }
    inputs.push(format!("<b {}>x", (0..40_000).map(|n| format!("a{n} ")).collect::<String>()));
    inputs.push(format!("<a href=https://example.com {}>x", fill("a ")));

    std::thread::scope(|scope| {
        for share in inputs.chunks(inputs.len().div_ceil(4)) {
            scope.spawn(|| share.iter().for_each(|source| check_effort(source)));
        }
    });
}

fn check_effort(source: &str) {
    let started = Instant::now();
    let document = Document::parse(source);
    let html = document.to_html();
    let rich = RichText::from(&document);
    let edited = rich.to_document();
    document.plain_text();
    document.preview(80);
    let name: String = source.chars().take(60).collect();
    // Each short item may need its own copy of a handful of open styles, but not more.
    assert!(html.len() < 40 * source.len(), "{name}: {} bytes", html.len());
    assert!(started.elapsed() < Duration::from_secs(20), "{name}: {:?}", started.elapsed());
    assert!(Document::parse(&html) == document, "{name}");
    assert!(edited == document, "{name}");
}
