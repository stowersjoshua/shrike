//! Plain text from a document, and the other way round.

use crate::tree::{Block, Content, Document, Inline, List, Paragraph, Table};
use crate::write::{escape_html, unix_lines};

impl Document {
    /// One paragraph per line. For text that someone typed into a plain entry.
    pub fn from_plain_text(text: &str) -> Self {
        Self::parse(&escape_html(&unix_lines(text)).replace('\n', "<br>"))
    }

    /// All text with line endings, list markers and tabs between table cells.
    pub fn plain_text(&self) -> String {
        let mut plain = Plain::default();
        plain.blocks(&self.blocks);
        plain.out
    }

    /// The beginning of the text on a single line, at most `max_chars` long.
    pub fn preview(&self, max_chars: usize) -> String {
        let text = self.plain_text();
        let mut preview = String::new();
        let mut length = 0;
        for word in text.split_whitespace() {
            if length > 0 {
                preview.push(' ');
                length += 1;
            }
            preview.push_str(word);
            length += word.chars().count();
            if length > max_chars {
                return shorten(&preview, max_chars);
            }
        }
        preview
    }
}

/// Cuts between words where possible, and leaves room for the ellipsis.
fn shorten(text: &str, max_chars: usize) -> String {
    let Some(keep) = max_chars.checked_sub(1) else { return String::new() };
    let end = text.char_indices().nth(keep).map_or(text.len(), |(at, _)| at);
    let mut short = &text[..end];
    if !text[end..].starts_with(' ') {
        // Half a long word says more than no text at all.
        short = short.rfind(' ').filter(|at| *at > end / 2).map_or(short, |at| &short[..at]);
    }
    format!("{}…", short.trim_end_matches([' ', '\u{200d}']))
}

/// The text of one line without any style.
pub(crate) fn line_text(content: &[Inline]) -> String {
    let mut text = String::new();
    for inline in content {
        match &inline.content {
            Content::Text(piece) => text.push_str(piece),
            Content::LineBreak => text.push('\n'),
            Content::Mention(mention) => text.push_str(&mention.label),
            Content::Image(image) => text.push_str(image.alt()),
            Content::Opaque(opaque) => text.push_str(&opaque.text),
        }
    }
    text
}

#[derive(Default)]
struct Plain {
    out: String,
    started: bool,
    indent: usize,
    /// Goes in front of the next line instead of its indentation.
    marker: Option<String>,
}

impl Plain {
    fn line(&mut self, text: &str) {
        for line in text.split('\n') {
            if std::mem::replace(&mut self.started, true) {
                self.out.push('\n');
            }
            let marker = self.marker.take();
            if marker.is_some() || !line.is_empty() {
                let depth = self.indent.saturating_sub(usize::from(marker.is_some()));
                self.out.push_str(&"  ".repeat(depth));
            }
            self.out.push_str(marker.as_deref().unwrap_or_default());
            self.out.push_str(line);
        }
    }

    fn blocks(&mut self, blocks: &[Block]) {
        for block in blocks {
            match block {
                Block::Paragraph(paragraph) => self.paragraph(paragraph),
                Block::Heading { content, .. } => self.line(&line_text(content)),
                Block::List(list) => self.list(list),
                Block::Quote { blocks, .. } => self.blocks(blocks),
                Block::Code(code) => self.line(code),
                Block::Table(table) => self.table(table),
                Block::Image(image) => {
                    if !image.alt().is_empty() {
                        self.line(image.alt());
                    }
                }
                Block::Opaque(opaque) => {
                    if !opaque.text.is_empty() {
                        self.line(&opaque.text);
                    }
                }
                Block::Divider => {}
            }
        }
    }

    fn paragraph(&mut self, paragraph: &Paragraph) {
        let mut text = line_text(&paragraph.content);
        if let Some(check) = &paragraph.check {
            let bullet = self.marker.take().unwrap_or_default();
            let mark = if check.checked { "☑ " } else { "☐ " };
            self.marker = Some(format!("{}{mark}", bullet.trim_start_matches("• ")));
            // Many sources have a space between the box and the text.
            text.drain(..text.len() - text.trim_start_matches(' ').len());
        }
        self.line(&text);
    }

    fn list(&mut self, list: &List) {
        for (index, item) in list.items.iter().enumerate() {
            let number = i64::from(list.first_number()) + index as i64;
            let marker = if list.ordered { format!("{number}. ") } else { "• ".to_owned() };
            self.indent += 1;
            self.marker = Some(marker);
            self.blocks(&item.blocks);
            if self.marker.is_some() {
                self.line("");
            }
            self.indent -= 1;
        }
    }

    fn table(&mut self, table: &Table) {
        for row in &table.rows {
            let cells: Vec<_> = row
                .cells
                .iter()
                .map(|cell| {
                    let mut plain = Self::default();
                    plain.blocks(&cell.blocks);
                    plain.out.replace(['\n', '\t'], " ")
                })
                .collect();
            self.line(&cells.join("\t"));
        }
    }
}
