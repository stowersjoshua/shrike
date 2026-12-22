//! A document as one string with styles, the way a text buffer sees it.

use std::ops::Range;

use crate::parse::MAX_DEPTH;
use crate::tree::{
    Attrs, Block, Check, Content, Document, Image, Inline, List, ListItem, Paragraph, Style,
};

/// The character that stands for something that is not text.
const OBJECT: &str = "\u{fffc}";
/// A break that does not end the line. Text buffers show it as a line ending inside a paragraph.
const SOFT_BREAK: char = '\u{2028}';

/// A document as text for editing.
///
/// `RichText::from(&document).to_document()` gives back the same document. All positions are byte
/// offsets into `text`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RichText {
    /// Lines separated by `\n`. U+2028 is a break inside a line, U+FFFC a place for an object.
    pub text: String,
    /// One for each line of `text`. A missing one means a plain paragraph.
    pub lines: Vec<Line>,
    /// Text without a range has the default style. If ranges overlap, the first one wins.
    pub spans: Vec<StyledRange>,
    pub objects: Vec<ObjectRange>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Line {
    pub kind: LineKind,
    /// Present on checklist items, which are paragraphs or list items.
    pub check: Option<Check>,
    /// See [`Paragraph::element`].
    pub element: Option<Attrs>,
    /// Starts a new list, quote or code block, although the line before is of the same kind.
    pub restart: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum LineKind {
    #[default]
    Paragraph,
    Heading {
        /// 1 to 6.
        level: u8,
        attrs: Attrs,
    },
    Item {
        /// 0 for items of an outermost list.
        depth: usize,
        ordered: bool,
        list_attrs: Attrs,
        attrs: Attrs,
    },
    Quote {
        attrs: Attrs,
    },
    Code,
    /// A block that cannot be edited as text. Its line is a single U+FFFC. It is gone if the user
    /// deletes that character.
    Object(Block),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StyledRange {
    pub range: Range<usize>,
    pub style: Style,
}

/// A mention, image or unknown markup inside a line.
///
/// A mention covers its label, everything else a U+FFFC. If the text of the range has changed, the
/// object no longer counts and the text is only text. So a half deleted name notifies nobody.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObjectRange {
    pub range: Range<usize>,
    pub content: Content,
}

fn object_text(content: &Content) -> &str {
    match content {
        Content::Mention(mention) => &mention.label,
        _ => OBJECT,
    }
}

impl From<&Document> for RichText {
    fn from(document: &Document) -> Self {
        let mut builder = Builder::default();
        let mut before: Option<&Block> = None;
        for block in &document.blocks {
            builder.block(block, before);
            before = Some(block);
        }
        builder.rich
    }
}

#[derive(Default)]
struct Builder {
    rich: RichText,
}

/// The paragraph at the start of a list item and the lists below it, if there is nothing else.
fn split_item(item: &ListItem) -> Option<(&[Block], &[Block])> {
    let lists_from = item.blocks.iter().position(|b| matches!(b, Block::List(_)));
    let (lead, lists) = item.blocks.split_at(lists_from.unwrap_or(item.blocks.len()));
    let simple_lead = match lead {
        [Block::Paragraph(_)] => true,
        lead => lead.iter().enumerate().all(|(index, block)| match block {
            Block::Paragraph(p) => p.element.is_none() && (index == 0 || p.check.is_none()),
            block => matches!(block, Block::Image(_)),
        }),
    };
    let simple_lists = lists.iter().all(|b| matches!(b, Block::List(list) if is_simple(list)));
    (simple_lead && simple_lists).then_some((lead, lists))
}

fn is_simple(list: &List) -> bool {
    !list.items.is_empty() && list.items.iter().all(|item| split_item(item).is_some())
}

fn is_simple_quote(blocks: &[Block]) -> bool {
    blocks.iter().all(|block| match block {
        Block::Paragraph(p) => p.element.is_none() && p.check.is_none(),
        block => matches!(block, Block::Image(_)),
    })
}

fn continues(list: &List, before: Option<&Block>) -> bool {
    matches!(before, Some(Block::List(other))
        if other.ordered == list.ordered && other.attrs == list.attrs)
}

impl Builder {
    fn line(&mut self, kind: LineKind) -> &mut Line {
        if !self.rich.lines.is_empty() {
            self.rich.text.push('\n');
        }
        let at = self.rich.lines.len();
        self.rich.lines.push(Line { kind, ..Line::default() });
        &mut self.rich.lines[at]
    }

    fn block(&mut self, block: &Block, before: Option<&Block>) {
        match block {
            Block::Paragraph(paragraph) => {
                let line = self.line(LineKind::Paragraph);
                line.check = paragraph.check.clone();
                line.element = paragraph.element.clone();
                self.content(&paragraph.content);
            }
            Block::Image(image) => {
                self.line(LineKind::Paragraph);
                self.image(image);
            }
            Block::Heading { level, attrs, content } => {
                self.line(LineKind::Heading { level: *level, attrs: attrs.clone() });
                self.content(content);
            }
            Block::List(list) if is_simple(list) => self.list(list, 0, before),
            Block::Quote { attrs, blocks } if is_simple_quote(blocks) => {
                let restart = matches!(before, Some(Block::Quote { attrs: a, .. }) if a == attrs);
                for index in 0..blocks.len().max(1) {
                    let line = self.line(LineKind::Quote { attrs: attrs.clone() });
                    line.restart = restart && index == 0;
                    self.loose(blocks.get(index));
                }
            }
            Block::Code(code) => {
                let restart = matches!(before, Some(Block::Code(_)));
                for (index, text) in code.split('\n').enumerate() {
                    self.line(LineKind::Code).restart = restart && index == 0;
                    self.rich.text.push_str(text);
                }
            }
            Block::List(_)
            | Block::Quote { .. }
            | Block::Table(_)
            | Block::Divider
            | Block::Opaque(_) => {
                self.line(LineKind::Object(block.clone()));
                self.rich.text.push_str(OBJECT);
            }
        }
    }

    fn list(&mut self, list: &List, depth: usize, before: Option<&Block>) {
        let restart = continues(list, before);
        for (index, item) in list.items.iter().enumerate() {
            let Some((lead, lists)) = split_item(item) else { continue };
            let line = self.line(LineKind::Item {
                depth,
                ordered: list.ordered,
                list_attrs: list.attrs.clone(),
                attrs: item.attrs.clone(),
            });
            line.restart = restart && index == 0;
            if let Some(Block::Paragraph(first)) = lead.first() {
                line.check = first.check.clone();
                line.element = first.element.clone();
            }
            for (index, block) in lead.iter().enumerate() {
                if index > 0 {
                    self.rich.text.push(SOFT_BREAK);
                }
                self.loose(Some(block));
            }
            let mut before = None;
            for block in lists {
                if let Block::List(nested) = block {
                    self.list(nested, depth + 1, before);
                }
                before = Some(block);
            }
        }
    }

    fn loose(&mut self, block: Option<&Block>) {
        match block {
            Some(Block::Paragraph(paragraph)) => self.content(&paragraph.content),
            Some(Block::Image(image)) => self.image(image),
            _ => {}
        }
    }

    fn image(&mut self, image: &Image) {
        self.content(&[Inline::new(Content::Image(image.clone()), Style::default())]);
    }

    fn content(&mut self, content: &[Inline]) {
        for inline in content {
            let start = self.rich.text.len();
            match &inline.content {
                Content::Text(text) => self.rich.text.push_str(text),
                Content::LineBreak => self.rich.text.push(SOFT_BREAK),
                object => {
                    self.rich.text.push_str(object_text(object));
                    let range = start..self.rich.text.len();
                    self.rich.objects.push(ObjectRange { range, content: object.clone() });
                }
            }
            if inline.style != Style::default() {
                let range = start..self.rich.text.len();
                self.rich.spans.push(StyledRange { range, style: inline.style.clone() });
            }
        }
    }
}

impl RichText {
    /// The document that this text describes.
    ///
    /// Accepts any state a buffer can get into: ranges that no longer fit are ignored, and list
    /// items that are nested too deep move up to where they can be.
    pub fn to_document(&self) -> Document {
        let mut reader = Reader::new(self);
        let mut blocks = Blocks::default();
        let mut start = 0;
        for (index, text) in self.text.split('\n').enumerate() {
            let range = start..start + text.len();
            start = range.end + 1;
            let line = self.lines.get(index).cloned().unwrap_or_default();
            blocks.line(line, text, range, &mut reader);
        }
        blocks.close_lists(0);
        // Reading our own markup back settles everything that has more than one way to say it.
        Document::parse(&Document { blocks: blocks.done }.to_html())
    }
}

/// Reads styles and objects from start to end, so that long texts take linear time.
struct Reader<'a> {
    text: &'a str,
    spans: Vec<&'a StyledRange>,
    objects: Vec<&'a ObjectRange>,
    span: usize,
    object: usize,
}

impl<'a> Reader<'a> {
    fn new(rich: &'a RichText) -> Self {
        let text = rich.text.as_str();
        let fits = |range: &Range<usize>| !range.is_empty() && text.get(range.clone()).is_some();
        let mut spans: Vec<_> = rich.spans.iter().filter(|s| fits(&s.range)).collect();
        let mut objects: Vec<_> = rich
            .objects
            .iter()
            .filter(|o| text.get(o.range.clone()) == Some(object_text(&o.content)))
            .filter(|o| fits(&o.range) && !matches!(o.content, Content::Text(_)))
            .collect();
        spans.sort_by_key(|s| s.range.start);
        objects.sort_by_key(|o| o.range.start);
        Self { text, spans, objects, span: 0, object: 0 }
    }

    /// The content of `range`, which has to come after all ranges read before.
    fn content(&mut self, range: Range<usize>) -> Vec<Inline> {
        let mut content = Vec::new();
        let mut at = range.start;
        while at < range.end {
            while self.spans.get(self.span).is_some_and(|s| s.range.end <= at) {
                self.span += 1;
            }
            while self.objects.get(self.object).is_some_and(|o| o.range.start < at) {
                self.object += 1;
            }
            let (style, mut end) = match self.spans.get(self.span) {
                Some(span) if span.range.start <= at => (span.style.clone(), span.range.end),
                Some(span) => (Style::default(), span.range.start),
                None => (Style::default(), range.end),
            };
            end = end.min(range.end);
            if let Some(object) = self.objects.get(self.object) {
                if object.range.start == at && object.range.end <= range.end {
                    content.push(Inline::new(object.content.clone(), style));
                    at = object.range.end;
                    continue;
                }
                if object.range.start > at {
                    end = end.min(object.range.start);
                }
            }
            content.push(Inline::new(Content::Text(self.text[at..end].to_owned()), style));
            at = end;
        }
        content
    }
}

#[derive(Default)]
struct Blocks {
    done: Vec<Block>,
    /// The lists that are open, from the outermost in.
    lists: Vec<List>,
    /// Whether the last block can take another line of its kind.
    open: bool,
}

impl Blocks {
    fn close_lists(&mut self, keep: usize) {
        while self.lists.len() > keep {
            let Some(list) = self.lists.pop() else { return };
            let parent = self.lists.last_mut().and_then(|parent| parent.items.last_mut());
            parent.map_or(&mut self.done, |item| &mut item.blocks).push(Block::List(list));
        }
    }

    fn line(&mut self, line: Line, text: &str, range: Range<usize>, reader: &mut Reader<'_>) {
        let Line { kind, check, element, restart } = line;
        let open = std::mem::replace(&mut self.open, false) && !restart;
        if !matches!(kind, LineKind::Item { .. }) {
            self.close_lists(0);
        }
        match kind {
            LineKind::Paragraph => {
                let content = reader.content(range);
                self.done.push(Block::Paragraph(Paragraph { check, element, content }));
            }
            LineKind::Heading { level, attrs } => {
                self.done.push(Block::Heading { level, attrs, content: reader.content(range) });
            }
            LineKind::Item { depth, ordered, list_attrs, attrs } => {
                let depth = depth.min(self.lists.len()).min(MAX_DEPTH - 1);
                self.close_lists(depth + 1);
                let same = self
                    .lists
                    .get(depth)
                    .is_some_and(|list| list.ordered == ordered && list.attrs == list_attrs);
                if !same || restart {
                    self.close_lists(depth);
                    self.lists.push(List { ordered, attrs: list_attrs, items: vec![] });
                }
                let content = reader.content(range);
                let paragraph = Block::Paragraph(Paragraph { check, element, content });
                if let Some(list) = self.lists.last_mut() {
                    list.items.push(ListItem { attrs, blocks: vec![paragraph] });
                }
            }
            LineKind::Quote { attrs } => {
                let content = reader.content(range);
                let paragraph = Block::Paragraph(Paragraph { content, ..Paragraph::default() });
                match self.done.last_mut() {
                    Some(Block::Quote { attrs: before, blocks }) if open && *before == attrs => {
                        blocks.push(paragraph);
                    }
                    _ => self.done.push(Block::Quote { attrs, blocks: vec![paragraph] }),
                }
                self.open = true;
            }
            LineKind::Code => {
                match self.done.last_mut() {
                    Some(Block::Code(code)) if open => {
                        code.push('\n');
                        code.push_str(text);
                    }
                    _ => self.done.push(Block::Code(text.to_owned())),
                }
                self.open = true;
            }
            LineKind::Object(block) => {
                let at = text.find(OBJECT).map(|offset| range.start + offset);
                let before = range.start..at.unwrap_or(range.end);
                let after = at.map_or(range.end, |at| at + OBJECT.len())..range.end;
                self.typed(before, reader);
                if at.is_some() {
                    self.done.push(block);
                }
                self.typed(after, reader);
            }
        }
    }

    /// Text that the user typed next to an object.
    fn typed(&mut self, range: Range<usize>, reader: &mut Reader<'_>) {
        if !range.is_empty() {
            let content = reader.content(range);
            self.done.push(Block::Paragraph(Paragraph { content, ..Paragraph::default() }));
        }
    }
}
