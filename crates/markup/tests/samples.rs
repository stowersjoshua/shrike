//! Invented descriptions and comments of the kinds people write, and what we make of them.

use std::fmt::Write;

use markup::{Block, Document, RichText, Style, to_pango};

fn styles(style: &Style) -> String {
    let all = format!("{style:?}");
    let on = all.trim_start_matches("Style { ").trim_end_matches(" }").split(", ");
    on.filter(|s| !s.ends_with("false") && !s.ends_with("None")).collect::<Vec<_>>().join(", ")
}

fn check(name: &str, source: &str) {
    insta::with_settings!({ omit_expression => true, prepend_module_to_snapshot => false }, {
        insta::assert_snapshot!(name, describe(source));
    });
}

/// The markup we would send, the plain text, and each line as the editor and the reader see it.
fn describe(source: &str) -> String {
    let document = Document::parse(source);
    let mut out = format!(
        "editable: {}\npreview: {}\n\n# source\n{source}\n\n# html\n{}\n\n# text\n{}\n\n# lines\n",
        document.is_fully_editable(),
        document.preview(60),
        document.to_html(),
        document.plain_text(),
    );
    let rich = RichText::from(&document);
    for (text, line) in rich.text.split('\n').zip(&rich.lines) {
        let _ = writeln!(out, "{:?} check={:?} {text:?}", line.kind, line.check);
    }
    out.push_str("\n# styles\n");
    for span in &rich.spans {
        let _ = writeln!(out, "{:?} {}", &rich.text[span.range.clone()], styles(&span.style));
    }
    out.push_str("\n# pango\n");
    for block in &document.blocks {
        if let Block::Paragraph(paragraph) = block {
            let _ = writeln!(out, "{}", to_pango(&paragraph.content));
        }
    }
    out
}

#[test]
fn description_with_headings_and_lists() {
    check(
        "description_with_headings_and_lists",
        "<h2>Garden shed</h2>Build a <b>dry</b> place for the bikes.<br /><br />\
         <h3>Materials</h3>\n<ul>\n<li>Timber, <i>treated</i></li>\n<li>Roof\
         <ul>\n<li>Felt &amp; nails</li>\n<li><s>Slate</s> too heavy</li>\n</ul>\n</li>\n</ul>\n\
         <ol><li>Dig</li><li>Pour<br />then wait</li></ol>\
         See <a href=\"https://example.com/plan?a=1&amp;b=2\" rel=\"nofollow\">the plan</a>.",
    );
}

#[test]
fn description_with_checklist() {
    check(
        "description_with_checklist",
        "Before we start:<br /><label><input type=\"checkbox\" checked=\"checked\" />Measure the \
         plot</label><br /><label><input type=\"checkbox\" />Ask the <strong>neighbours</strong>\
         </label><br /><ul class=\"checklist\" style=\"list-style-type: none;\"><li><label><input type=\"checkbox\" /> Order timber\
         </label></li><li><label><input type=\"checkbox\" checked /> Rent a mixer</label></li></ul>",
    );
}

#[test]
fn description_with_table_image_and_highlights() {
    check(
        "description_with_table_image_and_highlights",
        "<p>Costs so far, <span style=\"background-color: #FFCC80;\">not final</span></p><p>&nbsp;</p>\
         <table border=\"1\"><tbody><tr><td><b>Item</b></td><td>Price</td></tr>\
         <tr><td>Oak<br />boards</td><td>120&nbsp;€</td></tr></tbody></table>\
         <p>Sketch:<br><img src=\"https://example.com/shed.png\" alt=\"Front view\" width=\"300\">\
         </p><br><img src=\"https://example.com/roof.png\">",
    );
}

#[test]
fn description_pasted_from_elsewhere() {
    check(
        "description_pasted_from_elsewhere",
        "<div class=\"note\"><p>Pasted <font face=\"Arial\">text</font></p><ul><li>One</li></ul>\
         </div>\n<p style=\"margin:0\"><span style=\"font-size:11pt\">Small print</span><o:p></o:p>\
         </p><ul><li>First</li><ul><li>Badly nested</li></ul></ul><!-- end -->",
    );
}

#[test]
fn comment_with_mentions_link_and_quote() {
    check(
        "comment_with_mentions_link_and_quote",
        "<blockquote data-entrytype=\"comment\" data-entryid=\"IEAEXMPLIM000001\" \
         data-user=\"KUAEXMP1\">Is the timber here?</blockquote>\
         <a class=\"stream-user-id avatar\" rel=\"KUAEXMP1\">&#64;Alex Example</a> it arrives \
         <b>Monday</b>, see <a href=\"mailto:yard@example.com\">yard@example.com</a><br />\
         <a class=\"stream-user-id avatar quasi-contact\" rel=\"@followers\">@followers</a> \
         &lt;3 &amp; thanks \u{1f33b}",
    );
}

#[test]
fn text_field_with_code() {
    check(
        "text_field_with_code",
        "<strong>Steps</strong>\n<ol><li>Run <code>make</code>\n</li><li>Wait\n</li></ol>\
         <pre>if a &lt; b:\n    stop()\n</pre>",
    );
}
