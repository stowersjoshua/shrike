//! A document tree to Wrike's HTML, and lines of text to Pango markup.

use crate::tree::{
    Attrs, Block, Color, Content, Document, Image, Inline, Label, Link, Paragraph, Style,
};

impl Document {
    /// Writes the dialect Wrike accepts.
    pub fn to_html(&self) -> String {
        let mut writer = Writer::new(Target::Html);
        writer.blocks(&self.blocks);
        writer.out
    }
}

/// Pango markup for one line. Always well-formed, whatever is in the text.
///
/// Mentions are bold. Images and unknown markup are replaced by their text.
pub fn to_pango(content: &[Inline]) -> String {
    let mut writer = Writer::new(Target::Pango);
    writer.inlines(content);
    writer.close(0);
    writer.out
}

/// `\n` for every kind of line ending.
pub(crate) fn unix_lines(text: &str) -> String {
    text.replace("\r\n", "\n").replace(['\r', '\u{2028}', '\u{2029}'], "\n")
}

pub(crate) fn escape_html(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    push_text(&mut out, text);
    out
}

fn push_escaped(out: &mut String, text: &str) {
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\u{a0}' => out.push_str("&nbsp;"),
            '\0' => out.push(char::REPLACEMENT_CHARACTER),
            c => out.push(c),
        }
    }
}

/// Text the way Wrike stores it, with more characters escaped than HTML needs.
fn push_text(out: &mut String, text: &str) {
    for c in text.chars() {
        match c {
            '"' | '\'' | '=' | '`' | '+' | '@' => out.push_str(&format!("&#{};", u32::from(c))),
            c => push_escaped(out, c.encode_utf8(&mut [0; 4])),
        }
    }
}

fn push_pango(out: &mut String, text: &str) {
    for c in text.chars() {
        match c {
            '\'' => out.push_str("&#39;"),
            '\n' | '\t' | '\u{a0}' => out.push(c),
            // Not allowed in XML, not even escaped.
            c if c.is_control() || matches!(c, '\u{fffe}' | '\u{ffff}') => {
                out.push(char::REPLACEMENT_CHARACTER);
            }
            c => push_escaped(out, c.encode_utf8(&mut [0; 4])),
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Target {
    Html,
    Pango,
}

/// An open style. They always nest in this order, so equal text gives equal markup.
#[derive(Clone, PartialEq)]
enum Wrapper {
    Link(Link),
    Color {
        text: Option<Color>,
        back: Option<Color>,
    },
    /// Tag names in HTML and in Pango.
    Tag(&'static str, &'static str),
}

fn wrappers(style: &Style) -> impl Iterator<Item = Wrapper> {
    let tag = |on: bool, html, pango| on.then_some(Wrapper::Tag(html, pango));
    [
        style.link.clone().map(Wrapper::Link),
        (style.color.is_some() || style.background.is_some())
            .then_some(Wrapper::Color { text: style.color, back: style.background }),
        tag(style.bold, "b", "b"),
        tag(style.italic, "i", "i"),
        tag(style.underline, "u", "u"),
        tag(style.strike, "s", "s"),
        tag(style.code, "code", "tt"),
    ]
    .into_iter()
    .flatten()
}

struct Writer {
    target: Target,
    out: String,
    open: Vec<Wrapper>,
    /// Breaks not written yet. Styles that end here should end before them.
    breaks: usize,
}

impl Writer {
    fn new(target: Target) -> Self {
        Self { target, out: String::new(), open: vec![], breaks: 0 }
    }

    /// Ends all styles but the first `keep`, then writes the breaks that wait.
    fn close(&mut self, keep: usize) {
        while self.open.len() > keep {
            let name = match (self.open.pop(), self.target) {
                (Some(Wrapper::Tag(html, _)), Target::Html) => html,
                (Some(Wrapper::Tag(_, pango)), Target::Pango) => pango,
                (Some(Wrapper::Link(_)), _) => "a",
                (Some(Wrapper::Color { .. }), _) => "span",
                (None, _) => return,
            };
            self.end(name);
        }
        let mark = if self.target == Target::Html { "<br />" } else { "\n" };
        for _ in 0..std::mem::take(&mut self.breaks) {
            self.out.push_str(mark);
        }
    }

    fn set_style(&mut self, style: &Style) {
        let wanted: Vec<_> = wrappers(style).collect();
        let shared = self.open.iter().zip(&wanted).take_while(|(a, b)| a == b).count();
        self.close(shared);
        for wrapper in wanted.into_iter().skip(shared) {
            match (&wrapper, self.target) {
                (Wrapper::Link(link), Target::Html) => {
                    self.out.push_str("<a href=\"");
                    push_escaped(&mut self.out, link.href());
                    self.out.push('"');
                    self.attrs(link.attrs());
                    self.out.push('>');
                }
                (Wrapper::Link(link), Target::Pango) => {
                    self.out.push_str("<a href=\"");
                    push_pango(&mut self.out, link.href());
                    self.out.push_str("\">");
                }
                (Wrapper::Color { text, back }, Target::Html) => {
                    let parts = [("color", text), ("background-color", back)];
                    let css = parts.iter().filter_map(|(property, color)| {
                        color.map(|color| format!("{property}: {};", color.to_hex()))
                    });
                    let style = ("style", css.collect::<Vec<_>>().join(" "));
                    self.start("span", &std::iter::once(style).collect());
                }
                (Wrapper::Color { text, back }, Target::Pango) => {
                    // The text colour of a dark theme would be lost on a light highlight.
                    let readable =
                        |back: Color| if back.is_light() { "#000000" } else { "#FFFFFF" };
                    let text = text.map(Color::to_hex).or(back.map(|b| readable(b).to_owned()));
                    let parts = [("foreground", text), ("background", back.map(Color::to_hex))];
                    let parts = parts.into_iter().filter_map(|(name, color)| Some((name, color?)));
                    self.start("span", &parts.collect());
                }
                (Wrapper::Tag(html, _), Target::Html) => self.start(html, &Attrs::default()),
                (Wrapper::Tag(_, pango), Target::Pango) => self.start(pango, &Attrs::default()),
            }
            self.open.push(wrapper);
        }
    }

    fn start(&mut self, name: &str, attrs: &Attrs) {
        self.out.push('<');
        self.out.push_str(name);
        self.attrs(attrs);
        self.out.push('>');
    }

    /// Writes an element without content.
    fn void(&mut self, name: &str, attrs: &Attrs) {
        self.start(name, attrs);
        self.out.pop();
        self.out.push_str(" />");
    }

    fn end(&mut self, name: &str) {
        self.out.push_str("</");
        self.out.push_str(name);
        self.out.push('>');
    }

    fn attrs(&mut self, attrs: &Attrs) {
        for (name, value) in attrs.iter() {
            self.out.push(' ');
            self.out.push_str(name);
            self.out.push_str("=\"");
            push_escaped(&mut self.out, value);
            self.out.push('"');
        }
    }

    fn text(&mut self, text: &str, style: &Style) {
        for (index, line) in unix_lines(text).split('\n').enumerate() {
            self.breaks += usize::from(index > 0);
            if !line.is_empty() {
                self.set_style(style);
                match self.target {
                    Target::Html => push_text(&mut self.out, line),
                    Target::Pango => push_pango(&mut self.out, line),
                }
            }
        }
    }

    fn inlines(&mut self, content: &[Inline]) {
        for inline in content {
            let mut style = inline.style.clone();
            match (&inline.content, self.target) {
                (Content::Text(text), _) => self.text(text, &style),
                (Content::LineBreak, _) => self.breaks += 1,
                (Content::Mention(mention), Target::Html) => {
                    style.link = None;
                    self.set_style(&style);
                    let rel = std::iter::once(("rel", mention.contact.as_str()));
                    self.start("a", &mention.attrs.iter().chain(rel).collect());
                    // With a plain `@`, as documented, although Wrike stores `&#64;`.
                    push_escaped(&mut self.out, &unix_lines(&mention.label).replace('\n', " "));
                    self.end("a");
                }
                (Content::Mention(mention), Target::Pango) => {
                    (style.link, style.bold) = (None, true);
                    self.text(&mention.label, &style);
                }
                (Content::Image(image), Target::Html) => {
                    self.set_style(&style);
                    self.image(image);
                }
                (Content::Image(image), Target::Pango) => self.text(image.alt(), &style),
                (Content::Opaque(opaque), Target::Html) => {
                    if opaque.ends_links {
                        style.link = None;
                    }
                    self.set_style(&style);
                    self.out.push_str(&opaque.source);
                }
                (Content::Opaque(opaque), Target::Pango) => {
                    if opaque.ends_links {
                        style.link = None;
                    }
                    self.text(&opaque.text, &style);
                }
            }
        }
    }

    fn image(&mut self, image: &Image) {
        let src = std::iter::once(("src", image.src.as_str()));
        self.void("img", &src.chain(image.attrs.iter()).collect());
    }

    /// Writes the content of a paragraph with its checkbox. Returns whether a break at the end
    /// would be needed to show its last line.
    fn paragraph(&mut self, paragraph: &Paragraph) -> bool {
        let mut end_label = false;
        if let Some(check) = &paragraph.check {
            self.close(0);
            if let Label::Around(attrs) | Label::BoxOnly(attrs) = &check.label {
                self.start("label", attrs);
            }
            let kind = std::iter::once(("type", "checkbox"));
            let checked = check.checked.then_some(("checked", "checked"));
            self.void("input", &kind.chain(check.input.iter()).chain(checked).collect());
            match &check.label {
                Label::None => {}
                Label::Around(_) => end_label = true,
                Label::BoxOnly(_) => self.end("label"),
                Label::TextOnly(attrs) => {
                    self.start("label", attrs);
                    end_label = true;
                }
            }
        }
        let before = self.out.len();
        let breaks = self.breaks;
        self.inlines(&paragraph.content);
        let nothing = self.out.len() == before && paragraph.check.is_none();
        let open_end =
            if self.out.len() == before { self.breaks > breaks } else { self.breaks > 0 };
        if end_label {
            self.close(0);
            self.end("label");
        }
        nothing || open_end
    }

    fn element(&mut self, name: &str, attrs: &Attrs, paragraph: &Paragraph) {
        self.start(name, attrs);
        self.breaks += usize::from(self.paragraph(paragraph));
        self.close(0);
        self.end(name);
    }

    fn blocks(&mut self, blocks: &[Block]) {
        // Whether the block before was a loose line, and whether it needs a break to be seen.
        let mut line: Option<bool> = None;
        for block in blocks {
            if let Block::Paragraph(Paragraph { element: None, .. }) | Block::Image(_) = block {
                self.breaks += usize::from(line.is_some());
                line = Some(match block {
                    Block::Paragraph(paragraph) => self.paragraph(paragraph),
                    Block::Image(image) => {
                        self.close(0);
                        self.image(image);
                        false
                    }
                    _ => false,
                });
                continue;
            }
            self.breaks += usize::from(line.take() == Some(true));
            self.close(0);
            self.block(block);
        }
        self.breaks += usize::from(line == Some(true));
        self.close(0);
    }

    fn block(&mut self, block: &Block) {
        match block {
            Block::Paragraph(paragraph) => {
                let attrs = paragraph.element.clone().unwrap_or_default();
                self.element("p", &attrs, paragraph);
            }
            Block::Heading { level, attrs, content } => {
                let name = format!("h{}", level.clamp(&1, &6));
                let content = Paragraph { content: content.clone(), ..Paragraph::default() };
                self.element(&name, attrs, &content);
            }
            Block::List(list) => {
                let name = if list.ordered { "ol" } else { "ul" };
                self.start(name, &list.attrs);
                for item in &list.items {
                    self.start("li", &item.attrs);
                    self.blocks(&item.blocks);
                    self.end("li");
                }
                self.end(name);
            }
            Block::Quote { attrs, blocks } => {
                self.start("blockquote", attrs);
                self.blocks(blocks);
                self.end("blockquote");
            }
            Block::Code(code) => {
                self.out.push_str("<pre>");
                let code = unix_lines(code);
                if code.starts_with('\n') {
                    // The first line ending after the tag is not part of the text.
                    self.out.push('\n');
                }
                push_text(&mut self.out, &code);
                self.out.push_str("</pre>");
            }
            Block::Table(table) => {
                self.start("table", &table.attrs);
                for row in &table.rows {
                    self.start("tr", &row.attrs);
                    for cell in &row.cells {
                        let name = if cell.header { "th" } else { "td" };
                        self.start(name, &cell.attrs);
                        self.blocks(&cell.blocks);
                        self.end(name);
                    }
                    self.end("tr");
                }
                self.end("table");
            }
            Block::Image(image) => self.image(image),
            Block::Divider => self.out.push_str("<hr />"),
            Block::Opaque(opaque) => self.out.push_str(&opaque.source),
        }
    }
}
