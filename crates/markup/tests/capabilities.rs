//! What the task pane and the comments need from this crate.

#![expect(non_snake_case, reason = "capability tests are named cap_<capability>__<criterion>")]

use markup::{
    Attrs, Block, Check, Content, Document, Inline, Line, LineKind, Link, Mention, ObjectRange,
    RichText, Style, StyledRange, set_checkbox, to_pango,
};

fn html_after_editing(source: &str) -> String {
    RichText::from(&Document::parse(source)).to_document().to_html()
}

#[test]
fn cap_task_detail__description_shows_every_kind_of_block() {
    let source = "<h2>Plan</h2>Intro<br><ul><li>One<ul><li>Nested</li></ul></li></ul>\
        <ol start=\"3\"><li>Third</li></ol>\
        <label><input type=\"checkbox\" checked>Done</label><br>\
        <table><tbody><tr><td>A</td><td>B</td></tr></tbody></table>\
        <blockquote>Said</blockquote><pre>let x;\n  y</pre><hr>\
        <img src=\"https://example.com/a.png\" alt=\"Sketch\">";
    let document = Document::parse(source);
    assert!(document.is_fully_editable());
    assert_eq!(
        document.plain_text(),
        "Plan\nIntro\n• One\n  • Nested\n3. Third\n☑ Done\nA\tB\nSaid\nlet x;\n  y\nSketch"
    );
    let kinds: Vec<_> = document.blocks.iter().map(std::mem::discriminant).collect();
    assert_eq!(kinds.len(), 10);
}

/// The forms that Wrike's own editor writes. Saving without a change must not change them.
#[test]
fn cap_task_detail__description_common_forms_come_back_byte_for_byte() {
    for source in [
        "<ul class=\"checklist\" style=\"list-style-type: none;\"><li><label>\
         <input type=\"checkbox\" checked=\"checked\" />Done</label></li><li><label>\
         <input type=\"checkbox\" />To do</label></li></ul>",
        "<ul style=\"list-style-type: none;\"><li style=\"list-style-type: none;\"><label>\
         <input type=\"checkbox\" />To do</label></li></ul>",
        "One<br />Two<br /><br />Three",
        "<p style=\"padding-left: 40px;\">Indented</p>",
        "<h1>A</h1><h2>B</h2><h3>C</h3><h6>D</h6>",
        "<span style=\"color: #8E24AA;\">A</span><span style=\"background-color: #FFCC80;\">B</span>",
        "<b>A</b> <i>B</i> <s>C</s> <u>D</u>",
        "&#34;a&#34; &#61; &#96;b&#96; &#43; it&#39;s &#64;c &amp; &lt;d&gt;&nbsp;",
        "<pre>x &#61; 1\ny</pre>",
        "<a class=\"stream-user-id avatar highlighted\" rel=\"KUAEXMP1\">@Alex</a> hi",
    ] {
        assert!(Document::parse(source).is_fully_editable(), "{source}");
        assert_eq!(Document::parse(source).to_html(), source);
        assert_eq!(html_after_editing(source), source);
    }
}

#[test]
fn cap_task_detail__description_colours_of_nested_spans_add_up() {
    let document = Document::parse(
        "<span style=\"color: #fff\">a<span style=\"background-color:rgb(0, 0, 0)\">b</span></span>",
    );
    let Block::Paragraph(line) = &document.blocks[0] else { panic!("not a paragraph") };
    assert_eq!(
        to_pango(&line.content),
        "<span foreground=\"#FFFFFF\">a</span>\
         <span foreground=\"#FFFFFF\" background=\"#000000\">b</span>"
    );
}

#[test]
fn cap_task_detail__description_unknown_markup_is_kept_and_blocks_editing() {
    for (unknown, shown) in [
        ("<marquee loop=2>Look <b>here</b></marquee>", "Look here"),
        ("<span style=\"font-size: 40px\">Large</span>", "Large"),
        ("<a href=\"ftp://example.com/x\">File</a>", "File"),
        ("<a href=\"javascript:alert(1)\">Press</a>", "Press"),
        ("<!-- note -->", ""),
        ("<script>steal()</script>", ""),
        ("&NotEqualTilde;", "&NotEqualTilde;"),
        ("<input type=\"text\" value=\"x\">", ""),
    ] {
        let source = format!("Before {unknown} after");
        let document = Document::parse(&source);
        assert!(!document.is_fully_editable(), "{unknown}");
        assert_eq!(document.to_html(), source);
        assert_eq!(document.plain_text(), format!("Before {shown} after"));
        assert_eq!(html_after_editing(&source), source);
    }
}

#[test]
fn cap_task_detail__description_table_with_unknown_parts_is_kept_whole() {
    let source = "<table><caption>Costs</caption><tr><td>A</td><td>B</td></tr></table>";
    let document = Document::parse(source);
    assert!(matches!(&document.blocks[..], [Block::Opaque(o)] if o.source() == source));
    assert_eq!(document.plain_text(), "Costs\nA\tB");
}

#[test]
fn cap_task_detail__description_unknown_attributes_survive_editing() {
    let source = "<ul class=\"plan\"><li value=\"4\">A</li></ul><p dir=\"rtl\">B</p>\
        <table border=\"1\"><tr><td style=\"width:20px\">C</td></tr></table>\
        <a href=\"https://example.com/\" target=\"_blank\">D</a>";
    assert!(Document::parse(source).is_fully_editable());
    assert_eq!(html_after_editing(source), source);
}

#[test]
fn cap_task_detail__description_broken_markup_shows_all_text() {
    for (source, text) in [
        ("<b>one<i>two</b>three</i>", "onetwothree"),
        ("<ul><li>one<li>two</ul>three", "• one\n• two\nthree"),
        ("<p>one<p>two</p></p>three", "one\ntwo\nthree"),
        ("<table><tr><td>one<td>two<tr><td>three</table>four", "one\ttwo\nthree\nfour"),
        ("</div></li>one</b>", "one"),
        ("one < two <3", "one < two <3"),
        ("one <a href=\"https://example.com>two", "one <a href=\"https://example.com>two"),
        ("one <!-- two", "one <!-- two"),
        ("AT&T &amp; x &lt;b&gt; &copy &#8217;", "AT&T & x <b> © ’"),
    ] {
        assert_eq!(Document::parse(source).plain_text(), text, "{source}");
    }
}

#[test]
fn cap_task_detail__description_formatting_reaches_across_breaks() {
    let document = Document::parse("<b>one<br>two</b><br>three");
    let bold: Vec<_> = document
        .blocks
        .iter()
        .map(|block| match block {
            Block::Paragraph(p) => p.content[0].style.bold,
            _ => false,
        })
        .collect();
    assert_eq!(bold, [true, true, false]);
    assert_eq!(document.to_html(), "<b>one<br />two</b><br />three");
}

#[test]
fn cap_task_detail__description_very_deep_nesting_is_kept() {
    let source = format!("{}deep{}", "<ul><li>".repeat(5000), "</li></ul>".repeat(5000));
    let document = Document::parse(&source);
    assert!(!document.is_fully_editable());
    assert_eq!(document.to_html(), source);
    assert!(document.plain_text().ends_with("deep"));
}

#[test]
fn cap_task_detail__checklist_ticking_changes_only_that_item() {
    let source = "<UL  class=x><li><label><input  type='checkbox' checked />A</label></li>\n\
        <li><label><INPUT disabled type=checkbox>B</label><li><input checked=\"checked\"type=checkbox>C\
        </ul><b>rest</i>";
    let checked = |source: &str| -> Vec<bool> {
        Document::parse(source).checks().iter().map(|check| check.checked).collect()
    };
    assert_eq!(checked(source), [true, false, true]);

    let first = set_checkbox(source, 0, false).unwrap();
    assert_eq!(first, source.replace("'checkbox' checked />", "'checkbox' />"));
    let second = set_checkbox(source, 1, true).unwrap();
    let ticked = "disabled type=checkbox checked=\"checked\">";
    assert_eq!(second, source.replace("disabled type=checkbox>", ticked));
    let third = set_checkbox(source, 2, false).unwrap();
    assert_eq!(third, source.replace("<input checked=\"checked\"type", "<input type"));
    assert_eq!(checked(&third), [true, false, false]);

    let wrikes = "<input type=\"checkbox\" />A";
    let ticked = "<input type=\"checkbox\" checked=\"checked\" />A";
    assert_eq!(set_checkbox(wrikes, 0, true).as_deref(), Some(ticked));
    assert_eq!(set_checkbox(ticked, 0, false).as_deref(), Some(wrikes));

    assert_eq!(set_checkbox(source, 0, true).as_deref(), Some(source));
    assert_eq!(set_checkbox(source, 3, true), None);
}

#[test]
fn cap_task_detail__checklist_forms_are_kept() {
    for source in [
        "<ul><li><label><input type=\"checkbox\" />A</label></li></ul>",
        "<label class=\"c\"><input type=\"checkbox\" id=\"i\" checked=\"checked\" />A</label><br />B",
        "<label><input type=\"checkbox\" /></label>A<br /><input type=\"checkbox\" />B",
        "<input type=\"checkbox\" id=\"i\" /><label for=\"i\">A</label>",
        "<p><label><input type=\"checkbox\" />A</label></p>",
    ] {
        let document = Document::parse(source);
        assert!(document.is_fully_editable(), "{source}");
        assert!(!document.checks().is_empty(), "{source}");
        assert_eq!(document.to_html(), source);
        assert_eq!(html_after_editing(source), source);
    }
}

#[test]
fn cap_task_detail__checklist_items_without_breaks_get_their_own_lines() {
    let source =
        "<label><input type=\"checkbox\">A</label><label><input type=\"checkbox\">B</label>";
    assert_eq!(Document::parse(source).plain_text(), "☐ A\n☐ B");
    assert_eq!(Document::parse(&format!("<p>{source}</p>")).plain_text(), "☐ A\n☐ B");
}

#[test]
fn cap_task_detail__checklist_items_can_be_made_from_lines() {
    let item = |checked| Line {
        kind: LineKind::Item {
            depth: 0,
            ordered: false,
            list_attrs: Attrs::checklist(),
            attrs: Default::default(),
        },
        check: Some(Check::new(checked)),
        ..Line::default()
    };
    let rich = RichText {
        text: "A\nB".into(),
        lines: vec![item(true), item(false)],
        ..RichText::default()
    };
    assert_eq!(
        rich.to_document().to_html(),
        "<ul class=\"checklist\" style=\"list-style-type: none;\"><li><label>\
         <input type=\"checkbox\" checked=\"checked\" />A</label></li><li><label>\
         <input type=\"checkbox\" />B</label></li></ul>"
    );
}

#[test]
fn cap_comments__read_mentions_are_readable() {
    let source = "<a class=\"stream-user-id avatar\" rel=\"KUAEXMP1\">@Alex Example</a> see \
        <a href=\"https://example.com/?a=1&amp;b=2\" rel=\"nofollow\">this</a>";
    let document = Document::parse(source);
    assert!(document.is_fully_editable());
    assert_eq!(document.plain_text(), "@Alex Example see this");
    assert_eq!(document.mentions()[0].contact, "KUAEXMP1");
    assert_eq!(document.to_html(), source);
    let Block::Paragraph(line) = &document.blocks[0] else { panic!("not a paragraph") };
    assert_eq!(
        to_pango(&line.content),
        "<b>@Alex Example</b> see <a href=\"https://example.com/?a=1&amp;b=2\">this</a>"
    );
}

#[test]
fn cap_comments__write_mention_uses_wrikes_markup() {
    let html = |mention: Mention| {
        let rich = RichText {
            text: format!("{} a < b\nbye", mention.label),
            objects: vec![ObjectRange {
                range: 0..mention.label.len(),
                content: Content::Mention(mention),
            }],
            ..RichText::default()
        };
        rich.to_document().to_html()
    };
    assert_eq!(
        html(Mention::new("KUAEXMP1", "Alex Example")),
        "<a class=\"stream-user-id avatar\" rel=\"KUAEXMP1\">@Alex Example</a> a &lt; b<br />bye"
    );
    assert_eq!(
        html(Mention::followers()),
        "<a class=\"stream-user-id avatar quasi-contact\" rel=\"@followers\">@followers</a> \
         a &lt; b<br />bye"
    );
    assert!(html(Mention::assignees()).contains("rel=\"@assignees\">@assignees</a>"));
}

#[test]
fn cap_comments__write_half_deleted_mention_is_only_text() {
    let content = Content::Mention(Mention::new("KUAEXMP1", "Alex Example"));
    let rich = RichText {
        text: "@Alex Exa".into(),
        objects: vec![ObjectRange { range: 0..9, content }],
        ..RichText::default()
    };
    assert_eq!(rich.to_document().to_html(), "&#64;Alex Exa");
}

#[test]
fn cap_comments__write_typed_text_cannot_become_markup() {
    let typed = "1 < 2 && <b>x</b> &amp;\n\n  two  spaces";
    let document = Document::from_plain_text(typed);
    assert_eq!(document.plain_text(), typed);
    assert_eq!(
        document.to_html(),
        "1 &lt; 2 &amp;&amp; &lt;b&gt;x&lt;/b&gt; &amp;amp;<br /><br />  two  spaces"
    );
}

#[test]
fn links_are_only_made_for_safe_addresses() {
    for safe in ["https://example.com", "HTTP://example.com/a b", " mailto:a@example.com "] {
        assert_eq!(Link::new(safe).unwrap().href(), safe.trim());
    }
    for unsafe_or_not_an_address in [
        "javascript:alert(1)",
        "java\nscript:alert(1)",
        "https://exam\nple.com",
        "ftp://example.com",
        "file:///etc/passwd",
        "data:text/html,x",
        "//example.com",
        "/open.htm",
        "https://",
        "mailto:",
        "",
    ] {
        assert!(Link::new(unsafe_or_not_an_address).is_none(), "{unsafe_or_not_an_address:?}");
    }
}

#[test]
fn links_that_leave_wrike_are_marked() {
    let html = |href| {
        let style = Style { link: Link::new(href), ..Style::default() };
        let spans = vec![StyledRange { range: 0..1, style }];
        RichText { text: "x".into(), spans, ..RichText::default() }.to_document().to_html()
    };
    assert_eq!(
        html("https://example.com"),
        "<a href=\"https://example.com\" rel=\"nofollow\">x</a>"
    );
    assert_eq!(html("https://www.wrike.com/a"), "<a href=\"https://www.wrike.com/a\">x</a>");
    assert!(html("https://wrike.com.example.com").contains("nofollow"));
    assert!(html("https://wrike.com@example.com").contains("nofollow"));
}

#[test]
fn pango_escapes_text_and_nests_styles() {
    let document = Document::parse(
        "<b>a &lt;b&gt; &amp; <i>'q'</i></b><span style=\"background-color: #e1bee7\">h</span>\
         <span style=\"background-color:#8E24AA\">d</span><u>u</u><s>s</s><code>c</code>\u{1}",
    );
    let Block::Paragraph(line) = &document.blocks[0] else { panic!("not a paragraph") };
    assert_eq!(
        to_pango(&line.content),
        "<b>a &lt;b&gt; &amp; <i>&#39;q&#39;</i></b>\
         <span foreground=\"#000000\" background=\"#E1BEE7\">h</span>\
         <span foreground=\"#FFFFFF\" background=\"#8E24AA\">d</span><u>u</u><s>s</s><tt>c</tt>\u{fffd}"
    );
    assert_eq!(to_pango(&[Inline::text("a\nb")]), "a\nb");
}

#[test]
fn preview_is_one_short_line() {
    let document =
        Document::parse("<h2>Order timber</h2><ul><li>Oak</li><li>Pine boards</li></ul>");
    assert_eq!(document.preview(100), "Order timber • Oak • Pine boards");
    assert_eq!(document.preview(32), "Order timber • Oak • Pine boards");
    assert_eq!(document.preview(28), "Order timber • Oak • Pine…");
    assert_eq!(document.preview(1), "…");
    assert_eq!(document.preview(0), "");
    assert_eq!(Document::from_plain_text("ééééé").preview(3), "éé…");
}

#[test]
fn rich_text_lists_lines_styles_and_objects() {
    let document = Document::parse(
        "<h2>T</h2><ul><li>a<b>b</b><ol><li>c<br>d</li></ol></li></ul><hr>x<!--n-->",
    );
    let rich = RichText::from(&document);
    assert_eq!(rich.text, "T\nab\nc\u{2028}d\n\u{fffc}\nx\u{fffc}");
    assert!(matches!(rich.lines[2].kind, LineKind::Item { depth: 1, ordered: true, .. }));
    assert!(matches!(rich.lines[3].kind, LineKind::Object(Block::Divider)));
    assert_eq!(rich.spans[0].range, 3..4);
    assert!(rich.spans[0].style.bold);
    assert_eq!(rich.objects.len(), 1);
    assert_eq!(rich.to_document(), document);
}

#[test]
fn rich_text_typing_next_to_a_table_keeps_both() {
    let table = "<table><tr><td>A</td></tr></table>";
    let mut rich = RichText::from(&Document::parse(table));
    rich.text = format!("before{}after", rich.text);
    assert_eq!(rich.to_document().to_html(), format!("before{table}after"));
    rich.text = "only".into();
    assert_eq!(rich.to_document().to_html(), "only");
}

#[test]
fn rich_text_keeps_neighbouring_blocks_apart() {
    for source in [
        "<ol><li>a</li></ol><ol><li>b</li></ol>",
        "<ul><li>a<ul><li>b</li></ul><ul><li>c</li></ul></li><li>d</li></ul>",
        "<pre>a</pre><pre>b\nc</pre>",
        "<blockquote>a<br />b</blockquote><blockquote>c</blockquote>",
        "<ul><li><p>a</p></li></ul><p>b</p>c",
    ] {
        assert_eq!(html_after_editing(source), source);
    }
}
