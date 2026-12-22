//! Markup to a document tree.
//!
//! First the tags are matched up the way browsers do, with implied end tags. Then the tokens are
//! walked in order. Formatting is a set of switches rather than a tree, because real markup
//! overlaps it. Whatever the walk does not know becomes an [`Opaque`].

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use crate::entity::{Reference, reference};
use crate::token::{Tag, Token, is_raw, tokenise};
use crate::tree::{
    Attrs, Block, Check, Color, Content, Document, Image, Inline, Label, Link, List, ListItem,
    Mention, Opaque, Paragraph, Style, Table, TableCell, TableRow,
};

/// Lists, quotes and tables inside each other. Deeper ones are kept as opaque, so that nothing that
/// walks the tree can run out of stack.
pub(crate) const MAX_DEPTH: usize = 32;

/// Stands where an end tag without a start tag was, inside markup that is kept as written.
const EMPTY_COMMENT: &str = "<!---->";

impl Document {
    pub fn parse(source: &str) -> Self {
        Self { blocks: parse(source).0 }
    }
}

/// Ticks or clears one checklist item in the original markup. All other bytes stay the same.
///
/// `index` counts the items of [`Document::checks`] for this same source. `None` if there is no
/// such item.
pub fn set_checkbox(source: &str, index: usize, checked: bool) -> Option<String> {
    let (_, places) = parse(source);
    let place = places.get(index)?.clone();
    let tokens = tokenise(&source[place.clone()]);
    let Some((Token::Start(tag), _)) = tokens.first() else { return None };
    let old = &source[place.clone()];
    let mut new = String::with_capacity(old.len() + 20);
    if checked {
        if tag.attr("checked").is_some() {
            return Some(source.to_owned());
        }
        // Behind the type, where Wrike has it.
        let after = tag.attrs.iter().find(|a| a.name == "type").map(|a| a.span.end)?;
        new.push_str(&old[..after]);
        new.push_str(" checked=\"checked\"");
        new.push_str(&old[after..]);
    } else {
        let mut from = 0;
        for attr in tag.attrs.iter().filter(|a| a.name == "checked") {
            let before = &old[from..attr.span.start];
            new.push_str(before.trim_end_matches(|c: char| c.is_ascii_whitespace()));
            // Without a space the attributes on both sides would run together.
            if !old[attr.span.end..].starts_with(|c: char| c.is_ascii_whitespace() || c == '>') {
                new.push(' ');
            }
            from = attr.span.end;
        }
        new.push_str(&old[from..]);
    }
    Some([&source[..place.start], &new, &source[place.end..]].concat())
}

/// The blocks, and where in the source the box of each checklist item is.
fn parse(source: &str) -> (Vec<Block>, Vec<Range<usize>>) {
    let tokens = tokenise(source);
    let elements = Matcher::run(&tokens);
    let mut walker =
        Walker { source, tokens: &tokens, elements, format: Format::default(), places: vec![] };
    let blocks = walker.flow(0..tokens.len(), 0, false);
    (blocks, walker.places)
}

fn is_heading(name: &str) -> bool {
    matches!(name, "h1" | "h2" | "h3" | "h4" | "h5" | "h6")
}

/// Elements that belong inside a list or table and do not end a paragraph by themselves.
fn is_part(name: &str) -> bool {
    matches!(name, "li" | "tr" | "td" | "th" | "tbody" | "thead" | "tfoot" | "caption" | "colgroup")
}

fn is_block(name: &str) -> bool {
    is_heading(name)
        || is_part(name)
        || matches!(
            name,
            "p" | "ul"
                | "ol"
                | "table"
                | "blockquote"
                | "pre"
                | "hr"
                | "div"
                | "section"
                | "article"
                | "header"
                | "footer"
                | "nav"
                | "aside"
                | "main"
                | "figure"
                | "figcaption"
                | "details"
                | "summary"
                | "dl"
                | "dt"
                | "dd"
                | "form"
                | "fieldset"
                | "address"
                | "center"
                | "menu"
                | "dir"
        )
}

/// Links with one of these inside are kept whole. A link is a style of words, not of blocks.
fn ends_links(tag: &Tag) -> bool {
    is_block(&tag.name) || tag.is_checkbox()
}

/// Tags that only switch a style on and off.
const SWITCHES: [&str; 9] = ["b", "strong", "i", "em", "u", "s", "strike", "del", "code"];

fn is_formatting(name: &str) -> bool {
    SWITCHES.contains(&name) || matches!(name, "a" | "span" | "label")
}

fn is_void(name: &str) -> bool {
    matches!(
        name,
        "br" | "hr"
            | "img"
            | "input"
            | "area"
            | "base"
            | "col"
            | "embed"
            | "link"
            | "meta"
            | "param"
            | "source"
            | "track"
            | "wbr"
    )
}

/// The extent of the element that starts at a token.
#[derive(Clone, Copy)]
struct Element {
    /// The first token after its content.
    content_end: usize,
    /// The first token after it. Equal to `content_end` if it has no end tag.
    next: usize,
    /// For a link: whether a block or checkbox is inside.
    has_block: bool,
}

/// What the matching found for every token.
struct Elements {
    starts: Vec<Element>,
    /// For end tags that match, the token of their start tag.
    openers: Vec<Option<usize>>,
}

/// Matches end tags to start tags. Every lookup is constant time, because broken input can leave
/// any number of elements open.
struct Matcher<'t> {
    elements: Elements,
    /// Token and name of the open elements.
    stack: Vec<(usize, &'t str)>,
    /// For each name, where on the stack it is open.
    open: HashMap<&'t str, Vec<usize>>,
    /// Stack positions of elements that stop the search for a start tag.
    blocks: Vec<usize>,
    solid: Vec<usize>,
    lists: Vec<usize>,
    cells: Vec<usize>,
    tables: Vec<usize>,
}

impl<'t> Matcher<'t> {
    fn run(tokens: &'t [(Token<'_>, Range<usize>)]) -> Elements {
        let starts = (1..=tokens.len())
            .map(|next| Element { content_end: next, next, has_block: false })
            .collect();
        let mut matcher = Self {
            elements: Elements { starts, openers: vec![None; tokens.len()] },
            stack: vec![],
            open: HashMap::new(),
            blocks: vec![],
            solid: vec![],
            lists: vec![],
            cells: vec![],
            tables: vec![],
        };
        for (at, (token, _)) in tokens.iter().enumerate() {
            match token {
                Token::Start(tag) => matcher.start(at, tag),
                Token::End(name) => matcher.end(at, name),
                Token::Text(_) | Token::Literal(_) | Token::Raw(_) | Token::Comment => {}
            }
        }
        matcher.close_to(0, tokens.len());
        matcher.elements
    }

    fn last(&self, name: &str) -> Option<usize> {
        self.open.get(name)?.last().copied()
    }

    /// The innermost open element with this name, unless one of `barrier` is further in.
    fn within(&self, name: &str, barrier: &[usize]) -> Option<usize> {
        self.last(name).filter(|at| barrier.last().is_none_or(|b| b <= at))
    }

    fn innermost(&self) -> Option<(usize, &'t str)> {
        let at = *self.solid.last()?;
        Some((at, self.stack[at].1))
    }

    fn start(&mut self, at: usize, tag: &'t Tag) {
        let name = tag.name.as_str();
        self.imply_ends(at, name);
        if ends_links(tag)
            && let Some(link) = self.last("a")
        {
            self.elements.starts[self.stack[link].0].has_block = true;
        }
        if !can_be_open(tag) {
            return;
        }
        let place = self.stack.len();
        self.stack.push((at, name));
        self.open.entry(name).or_default().push(place);
        for barrier in self.barriers(name).into_iter().flatten() {
            barrier.push(place);
        }
    }

    fn barriers(&mut self, name: &str) -> [Option<&mut Vec<usize>>; 5] {
        [
            is_block(name).then_some(&mut self.blocks),
            (!is_formatting(name)).then_some(&mut self.solid),
            matches!(name, "ul" | "ol" | "td" | "th" | "table").then_some(&mut self.lists),
            matches!(name, "td" | "th" | "table").then_some(&mut self.cells),
            (name == "table").then_some(&mut self.tables),
        ]
    }

    fn imply_ends(&mut self, at: usize, name: &str) {
        let target = match name {
            "a" => self.within("a", &self.blocks),
            "td" | "th" => self.within("td", &self.tables).max(self.within("th", &self.tables)),
            "tr" => self.within("tr", &self.tables),
            "tbody" | "thead" | "tfoot" => ["tbody", "thead", "tfoot"]
                .iter()
                .filter_map(|section| self.within(section, &self.tables))
                .max()
                .or_else(|| self.within("tr", &self.tables)),
            _ if is_block(name) && (name == "li" || !is_part(name)) => {
                if let Some((place, "p")) = self.innermost() {
                    self.close_to(place, at);
                }
                self.innermost().and_then(|(place, open)| {
                    let same =
                        (name == "li" && open == "li") || (is_heading(name) && is_heading(open));
                    same.then_some(place)
                })
            }
            _ => None,
        };
        if let Some(place) = target {
            self.close_to(place, at);
        }
    }

    fn end(&mut self, at: usize, name: &str) {
        let barrier = match name {
            "td" | "th" | "tr" | "tbody" | "thead" | "tfoot" | "caption" | "colgroup" => {
                &self.tables
            }
            "table" => &self.tables,
            "li" => &self.lists,
            _ if is_block(name) => &self.cells,
            _ => &self.blocks,
        };
        let Some(place) = self.within(name, barrier) else { return };
        let opener = self.stack[place].0;
        self.close_to(place, at);
        self.elements.starts[opener].next = at + 1;
        self.elements.openers[at] = Some(opener);
    }

    /// Ends all open elements from `place` on, just before token `at`.
    fn close_to(&mut self, place: usize, at: usize) {
        while self.stack.len() > place {
            let Some((token, name)) = self.stack.pop() else { return };
            let element = &mut self.elements.starts[token];
            element.content_end = at;
            element.next = at;
            if let Some(open) = self.open.get_mut(name) {
                open.pop();
            }
            for barrier in self.barriers(name).into_iter().flatten() {
                barrier.pop();
            }
        }
    }
}

/// Colours of a span.
#[derive(Clone, Copy, Default)]
struct Colors {
    text: Option<Color>,
    back: Option<Color>,
}

/// The styles that are switched on.
#[derive(Default)]
struct Format {
    counts: [usize; SWITCHES.len()],
    spans: Vec<Colors>,
    link: Option<Link>,
    /// A table cell cannot switch off what was switched on outside.
    floor: ([usize; SWITCHES.len()], usize),
}

impl Format {
    fn style(&self) -> Style {
        let on = |names: &[&str]| {
            SWITCHES.iter().zip(self.counts).any(|(name, count)| count > 0 && names.contains(name))
        };
        Style {
            bold: on(&["b", "strong"]),
            italic: on(&["i", "em"]),
            underline: on(&["u"]),
            strike: on(&["s", "strike", "del"]),
            code: on(&["code"]),
            color: self.colors().text,
            background: self.colors().back,
            link: self.link.clone(),
        }
    }

    fn colors(&self) -> Colors {
        self.spans.last().copied().unwrap_or_default()
    }

    /// Starts a span. What it has no colour for looks as before.
    fn span(&mut self, colors: Colors) {
        let around = self.colors();
        let (text, back) = (colors.text.or(around.text), colors.back.or(around.back));
        self.spans.push(Colors { text, back });
    }

    fn end(&mut self, name: &str) {
        if let Some(index) = SWITCHES.iter().position(|s| *s == name) {
            self.counts[index] = self.counts[index].saturating_sub(1).max(self.floor.0[index]);
        } else if name == "span" && self.spans.len() > self.floor.1 {
            self.spans.pop();
        } else if name == "a" {
            self.link = None;
        }
    }
}

struct Walker<'s, 't> {
    source: &'s str,
    tokens: &'t [(Token<'s>, Range<usize>)],
    elements: Elements,
    format: Format,
    places: Vec<Range<usize>>,
}

/// The paragraph being read, and those before it.
#[derive(Default)]
struct Lines {
    done: Vec<Block>,
    /// `None` for loose text, where a break ends the line.
    element: Option<Attrs>,
    content: Vec<Inline>,
    check: Option<Check>,
    label_open: bool,
    /// Headings cannot be checklist items.
    no_checks: bool,
}

fn is_space(text: &str) -> bool {
    text.bytes().all(|b| b.is_ascii_whitespace())
}

fn is_blank(content: &[Inline]) -> bool {
    content.iter().all(|inline| match &inline.content {
        Content::Text(text) => is_space(text),
        _ => false,
    })
}

impl Lines {
    fn push(&mut self, content: Content, mut style: Style) {
        match (&content, self.content.last_mut()) {
            (Content::Text(text), _) if text.is_empty() => return,
            (Content::Text(text), Some(Inline { content: Content::Text(last), style: before }))
                if *before == style =>
            {
                last.push_str(text);
                return;
            }
            (Content::LineBreak, _) => style = Style::default(),
            (Content::Mention(_), _) => style.link = None,
            (Content::Opaque(opaque), _) if opaque.ends_links => style.link = None,
            _ => {}
        }
        self.content.push(Inline { content, style });
    }

    fn line_break(&mut self) {
        if self.element.is_some() {
            self.push(Content::LineBreak, Style::default());
        } else {
            self.end_line(true);
        }
    }

    fn take_content(&mut self) -> Vec<Inline> {
        let mut content = clean(std::mem::take(&mut self.content));
        // Browsers do not show a break at the very end of an element.
        if self.element.is_some()
            && content.last().is_some_and(|last| last.content == Content::LineBreak)
        {
            content.pop();
        }
        if is_blank(&content) {
            content.clear();
        }
        content
    }

    /// Finishes the current line. Without `keep_empty`, a line with nothing on it is dropped.
    fn end_line(&mut self, keep_empty: bool) {
        self.label_open = false;
        let mut content = self.take_content();
        let mut check = self.check.take();
        if content.is_empty() && check.is_none() && !keep_empty {
            return;
        }
        if let Some(Check { label, .. }) = &mut check
            && let (Label::BoxOnly(attrs), true) = (&*label, content.is_empty())
        {
            *label = Label::Around(attrs.clone());
        }
        if self.element.is_none() && check.is_none() && content.len() == 1 {
            match content.remove(0) {
                Inline { content: Content::Image(image), style } if style == Style::default() => {
                    self.done.push(Block::Image(image));
                    return;
                }
                other => content.push(other),
            }
        }
        let element = self.element.clone();
        self.done.push(Block::Paragraph(Paragraph { check, element, content }));
    }

    /// Makes room for a checkbox, which has to be the first thing on its line.
    fn new_line(&mut self) {
        if self.check.is_some() || !is_blank(&self.content) {
            self.end_line(true);
            self.element = self.element.take().map(|_| Attrs::default());
        }
        self.content.clear();
    }
}

/// Settles the white space of a line. A line ending in the source means nothing at the edges of a
/// line and a space between words. Other spaces stay as they are.
fn clean(content: Vec<Inline>) -> Vec<Inline> {
    fn trim_end(line: &mut Vec<Inline>) {
        while let Some(Inline { content: Content::Text(text), .. }) = line.last_mut() {
            text.truncate(text.trim_end_matches('\n').len());
            if !text.is_empty() {
                return;
            }
            line.pop();
        }
    }
    let mut line: Vec<Inline> = Vec::with_capacity(content.len());
    for mut inline in content {
        match &mut inline.content {
            Content::Text(text) => {
                if line.last().is_none_or(|last| last.content == Content::LineBreak) {
                    text.drain(..text.len() - text.trim_start_matches('\n').len());
                }
                if text.is_empty() {
                    continue;
                }
            }
            Content::LineBreak => trim_end(&mut line),
            Content::Mention(_) | Content::Image(_) | Content::Opaque(_) => {}
        }
        line.push(inline);
    }
    trim_end(&mut line);
    for inline in &mut line {
        if let Content::Text(text) = &mut inline.content
            && text.contains('\n')
        {
            while text.contains("\n\n") {
                *text = text.replace("\n\n", "\n");
            }
            *text = text.replace('\n', " ");
        }
    }
    line
}

/// Part of a text token.
enum Segment<'a> {
    Text(String),
    Break,
    /// A character reference we do not know.
    Unknown(&'a str),
}

/// Decodes text. A stretch of white space with a line ending in it becomes one `\n`.
fn segments(raw: &str, decode: bool) -> Vec<Segment<'_>> {
    let mut segments = Vec::new();
    let mut text = String::with_capacity(raw.len());
    let mut after_newline = false;
    let mut rest = raw;
    while let Some(mut c) = rest.chars().next() {
        let mut length = c.len_utf8();
        if c == '&' && decode {
            match reference(&rest[1..], false) {
                Reference::Char(decoded, more) => {
                    c = decoded;
                    length += more;
                }
                Reference::Unknown(more) => {
                    segments.push(Segment::Text(std::mem::take(&mut text)));
                    segments.push(Segment::Unknown(&rest[..1 + more]));
                    after_newline = false;
                    rest = &rest[1 + more..];
                    continue;
                }
                Reference::None => {}
            }
        }
        rest = &rest[length..];
        match c {
            '\n' | '\r' => {
                text.truncate(text.trim_end_matches(|c: char| c.is_ascii_whitespace()).len());
                text.push('\n');
                after_newline = true;
            }
            c if c.is_ascii_whitespace() && after_newline => {}
            // Text widgets end a line at these, so they have to be real breaks.
            '\u{2028}' | '\u{2029}' => {
                segments.push(Segment::Text(std::mem::take(&mut text)));
                segments.push(Segment::Break);
                after_newline = false;
            }
            c => {
                text.push(if c == '\0' { char::REPLACEMENT_CHARACTER } else { c });
                after_newline = false;
            }
        }
    }
    segments.push(Segment::Text(text));
    segments
}

fn attrs_without(tag: &Tag, names: &[&str]) -> Attrs {
    let mut seen: HashSet<&str> = names.iter().copied().collect();
    let kept = tag.attrs.iter().filter(|a| seen.insert(&a.name));
    kept.map(|a| (a.name.as_str(), a.value.as_str())).collect()
}

fn all_attrs(tag: &Tag) -> Attrs {
    attrs_without(tag, &[])
}

/// The colours of a span that has nothing but colours.
fn colors(tag: &Tag) -> Option<Colors> {
    let [style] = tag.attrs.as_slice() else { return None };
    let mut colors = Colors::default();
    let css = style.value.trim().trim_end_matches(';');
    for declaration in css.split(';') {
        let (property, value) = declaration.split_once(':')?;
        let color = Color::from_css(value)?;
        match property.trim().to_ascii_lowercase().as_str() {
            "color" => colors.text = Some(color),
            "background-color" => colors.back = Some(color),
            _ => return None,
        }
    }
    (style.name == "style").then_some(colors)
}

impl<'t> Walker<'_, 't> {
    fn start_tag(&self, at: usize) -> Option<&'t Tag> {
        match self.tokens.get(at) {
            Some((Token::Start(tag), _)) => Some(tag),
            _ => None,
        }
    }

    /// Reads content that may hold blocks.
    fn flow(&mut self, range: Range<usize>, depth: usize, is_item: bool) -> Vec<Block> {
        let mut lines = Lines::default();
        let mut at = range.start;
        while at < range.end {
            match self.start_tag(at) {
                Some(tag) if is_block(&tag.name) => {
                    lines.end_line(false);
                    self.format.link = None;
                    self.block(at, depth, &mut lines.done);
                    self.format.link = None;
                    at = self.elements.starts[at].next;
                }
                _ => at = self.inline(at, &mut lines),
            }
        }
        lines.end_line(false);
        self.format.link = None;
        let mut blocks = lines.done;
        // Editors put a break into an empty element to give it height.
        let empty_first = matches!(blocks.first(), Some(Block::Paragraph(first))
            if first.content.is_empty() && first.check.is_none() && first.element.is_none());
        let filler =
            blocks.len() == 1 || (is_item && matches!(blocks.get(1), Some(Block::List(_))));
        if empty_first && filler {
            blocks.remove(0);
        }
        blocks
    }

    /// Reads the block element at `at` and adds it to `out`.
    fn block(&mut self, at: usize, depth: usize, out: &mut Vec<Block>) {
        let Some(tag) = self.start_tag(at) else { return };
        let attrs = all_attrs(tag);
        let content = at + 1..self.elements.starts[at].content_end;
        let nested = depth < MAX_DEPTH;
        let level = tag.name.as_bytes().last().map_or(1, |digit| digit.wrapping_sub(b'0'));
        let block = match tag.name.as_str() {
            "p" => {
                let mut lines = Lines { element: Some(attrs), ..Lines::default() };
                self.inlines(content, &mut lines);
                lines.end_line(true);
                out.append(&mut lines.done);
                return;
            }
            name if is_heading(name) => {
                let element = Some(Attrs::default());
                let mut lines = Lines { element, no_checks: true, ..Lines::default() };
                self.inlines(content, &mut lines);
                Block::Heading { level, attrs, content: lines.take_content() }
            }
            "ul" | "ol" if nested && self.is_plain_list(content.clone()) => {
                let ordered = tag.name == "ol";
                Block::List(List { ordered, attrs, items: self.items(content, depth + 1) })
            }
            "table" if nested && self.is_plain_table(content.clone()) => {
                Block::Table(Table { attrs, rows: self.rows(content, depth + 1) })
            }
            "blockquote" if nested => {
                Block::Quote { attrs, blocks: self.flow(content, depth + 1, false) }
            }
            "hr" if attrs.is_empty() => Block::Divider,
            "pre" if attrs.is_empty() => match self.code(content) {
                Some(code) => Block::Code(code),
                None => Block::Opaque(self.opaque(at)),
            },
            _ => Block::Opaque(self.opaque(at)),
        };
        out.push(block);
    }

    fn inlines(&mut self, range: Range<usize>, lines: &mut Lines) {
        let mut at = range.start;
        while at < range.end {
            at = self.inline(at, lines);
        }
        self.format.link = None;
    }

    /// The elements directly inside `range`. `None` if there is anything else but white space.
    fn children(&self, range: Range<usize>) -> Option<Vec<usize>> {
        let mut children = Vec::new();
        let mut at = range.start;
        while at < range.end {
            match &self.tokens[at].0 {
                Token::Start(_) => {
                    children.push(at);
                    at = self.elements.starts[at].next;
                    continue;
                }
                Token::Text(text) if is_space(text) => {}
                Token::End(_) => {}
                _ => return None,
            }
            at += 1;
        }
        Some(children)
    }

    fn name(&self, at: usize) -> &'t str {
        self.start_tag(at).map_or("", |tag| &tag.name)
    }

    fn content(&self, at: usize) -> Range<usize> {
        at + 1..self.elements.starts[at].content_end
    }

    fn is_plain_list(&self, content: Range<usize>) -> bool {
        self.children(content).is_some_and(|children| {
            children.iter().enumerate().all(|(index, child)| match self.name(*child) {
                "li" => true,
                // Many editors write a nested list next to its item, not inside.
                "ul" | "ol" => index > 0,
                _ => false,
            })
        })
    }

    fn items(&mut self, content: Range<usize>, depth: usize) -> Vec<ListItem> {
        let mut items: Vec<ListItem> = Vec::new();
        for child in self.children(content).unwrap_or_default() {
            if self.name(child) == "li" {
                let attrs = self.start_tag(child).map(all_attrs).unwrap_or_default();
                items.push(ListItem { attrs, blocks: self.flow(self.content(child), depth, true) });
            } else if let Some(item) = items.last_mut() {
                self.block(child, depth, &mut item.blocks);
            }
        }
        items
    }

    /// The rows of a table made of nothing but rows and cells.
    fn row_tokens(&self, content: Range<usize>) -> Option<Vec<usize>> {
        let mut rows = Vec::new();
        for child in self.children(content)? {
            match self.start_tag(child) {
                Some(tag) if tag.name == "tr" => rows.push(child),
                Some(tag) if tag.name == "tbody" && tag.attrs.is_empty() => {
                    for row in self.children(self.content(child))? {
                        if self.name(row) != "tr" {
                            return None;
                        }
                        rows.push(row);
                    }
                }
                _ => return None,
            }
        }
        Some(rows)
    }

    fn is_plain_table(&self, content: Range<usize>) -> bool {
        self.row_tokens(content).is_some_and(|rows| {
            rows.iter().all(|row| {
                self.children(self.content(*row)).is_some_and(|cells| {
                    cells.iter().all(|cell| matches!(self.name(*cell), "td" | "th"))
                })
            })
        })
    }

    fn rows(&mut self, content: Range<usize>, depth: usize) -> Vec<TableRow> {
        let mut rows = Vec::new();
        for row in self.row_tokens(content).unwrap_or_default() {
            let mut cells = Vec::new();
            for cell in self.children(self.content(row)).unwrap_or_default() {
                let header = self.name(cell) == "th";
                let attrs = self.start_tag(cell).map(all_attrs).unwrap_or_default();
                // Formatting that is left open in a cell ends with it.
                let outside = (self.format.counts, self.format.spans.len());
                let floor = std::mem::replace(&mut self.format.floor, outside);
                let blocks = self.flow(self.content(cell), depth, false);
                self.format.counts = outside.0;
                self.format.spans.truncate(outside.1);
                self.format.floor = floor;
                cells.push(TableCell { header, attrs, blocks });
            }
            let attrs = self.start_tag(row).map(all_attrs).unwrap_or_default();
            rows.push(TableRow { attrs, cells });
        }
        rows
    }

    /// The text of a `<pre>`. `None` if there is more in it than text.
    fn code(&self, range: Range<usize>) -> Option<String> {
        let first = range.start;
        let mut code = String::new();
        for at in range {
            let mut raw = match &self.tokens[at].0 {
                Token::Text(raw) | Token::Literal(raw) => *raw,
                Token::Start(tag) if tag.name == "br" => "\n",
                Token::Start(tag) if tag.name == "code" && tag.attrs.is_empty() => continue,
                Token::End(_) => continue,
                _ => return None,
            };
            if at == first {
                // The first line ending only separates the tag from the text.
                raw = raw.strip_prefix("\r\n").or(raw.strip_prefix('\n')).unwrap_or(raw);
            }
            let decode = matches!(self.tokens[at].0, Token::Text(_));
            while let Some(c) = raw.chars().next() {
                raw = &raw[c.len_utf8()..];
                match reference(raw, false) {
                    Reference::Char(decoded, length) if c == '&' && decode => {
                        code.push(decoded);
                        raw = &raw[length..];
                    }
                    Reference::Unknown(_) if c == '&' && decode => return None,
                    _ => code.push(c),
                }
            }
        }
        Some(crate::write::unix_lines(&code).replace('\0', "\u{fffd}"))
    }

    fn text(&self, segments: Vec<Segment<'_>>, lines: &mut Lines) {
        for segment in segments {
            match segment {
                Segment::Text(text) => lines.push(Content::Text(text), self.format.style()),
                Segment::Break => lines.line_break(),
                Segment::Unknown(raw) => {
                    let opaque =
                        Opaque { source: raw.to_owned(), text: raw.to_owned(), ends_links: false };
                    lines.push(Content::Opaque(opaque), self.format.style());
                }
            }
        }
    }

    /// Reads one token, or one element we keep whole. Returns the token after it.
    fn inline(&mut self, at: usize, lines: &mut Lines) -> usize {
        let tokens = self.tokens;
        match &tokens[at].0 {
            Token::Text(raw) => self.text(segments(raw, true), lines),
            Token::Literal(raw) | Token::Raw(raw) => self.text(segments(raw, false), lines),
            Token::Comment if self.is_silent(at) => {}
            Token::Comment => lines.push(Content::Opaque(self.opaque(at)), self.format.style()),
            Token::End(name) if name == "label" => {
                if lines.label_open {
                    lines.label_open = false;
                    if let (Some(check), true) = (&mut lines.check, is_blank(&lines.content))
                        && let Label::Around(attrs) = &check.label
                    {
                        check.label = Label::BoxOnly(attrs.clone());
                    }
                }
            }
            Token::End(name) => self.format.end(name),
            Token::Start(tag) => {
                return self.start(at, tag, lines).unwrap_or_else(|| {
                    let opaque = self.opaque(at);
                    if opaque.ends_links {
                        self.format.link = None;
                    }
                    lines.push(Content::Opaque(opaque), self.format.style());
                    self.elements.starts[at].next
                });
            }
        }
        at + 1
    }

    /// Handles a start tag inside a line. Returns the token to go on with, or `None` if we do not
    /// understand the element.
    fn start(&mut self, at: usize, tag: &Tag, lines: &mut Lines) -> Option<usize> {
        let plain = tag.attrs.is_empty();
        match tag.name.as_str() {
            "br" => lines.line_break(),
            "img" => {
                let src = tag.attr("src").unwrap_or_default().to_owned();
                let image = Image { src, attrs: attrs_without(tag, &["src"]) };
                lines.push(Content::Image(image), self.format.style());
            }
            "span" if plain => self.format.span(Colors::default()),
            "span" => self.format.span(colors(tag)?),
            "a" => return self.anchor(at, tag, lines),
            "label" => return self.label(at, tag, lines),
            "input" if tag.is_checkbox() && !lines.no_checks => {
                if lines.check.is_some() || !is_blank(&lines.content) {
                    return None;
                }
                self.checkbox(at, tag, Label::None, lines);
            }
            name if plain => {
                let index = SWITCHES.iter().position(|s| *s == name)?;
                self.format.counts[index] += 1;
            }
            _ => return None,
        }
        Some(at + 1)
    }

    fn checkbox(&mut self, at: usize, tag: &Tag, label: Label, lines: &mut Lines) {
        lines.new_line();
        self.format.link = None;
        self.places.push(self.tokens[at].1.clone());
        lines.check = Some(Check {
            checked: tag.attr("checked").is_some(),
            label,
            input: attrs_without(tag, &["type", "checked"]),
        });
    }

    /// Whether a token shows nothing by itself: end tags and what switches a style on.
    fn is_silent(&self, at: usize) -> bool {
        match &self.tokens[at].0 {
            Token::End(_) => true,
            Token::Comment => &self.source[self.tokens[at].1.clone()] == EMPTY_COMMENT,
            Token::Start(tag) if tag.attrs.is_empty() => {
                is_formatting(&tag.name) && tag.name != "label"
            }
            Token::Start(tag) => tag.name == "span" && colors(tag).is_some(),
            Token::Text(_) | Token::Literal(_) | Token::Raw(_) => false,
        }
    }

    fn label(&mut self, at: usize, tag: &Tag, lines: &mut Lines) -> Option<usize> {
        if lines.no_checks || lines.label_open {
            return None;
        }
        let first = self.content(at).find(|at| match &self.tokens[*at].0 {
            Token::Text(text) => !is_space(text),
            _ => !self.is_silent(*at),
        });
        if let Some(first) = first
            && let Some(input) = self.start_tag(first).filter(|tag| tag.is_checkbox())
        {
            // White space before the box means nothing, but a style may start or end there.
            (at + 1..first).for_each(|at| _ = self.inline(at, &mut Lines::default()));
            self.checkbox(first, input, Label::Around(all_attrs(tag)), lines);
            lines.label_open = true;
            return Some(first + 1);
        }
        match &mut lines.check {
            Some(Check { label: label @ Label::None, .. }) if is_blank(&lines.content) => {
                *label = Label::TextOnly(all_attrs(tag));
                lines.content.clear();
                lines.label_open = true;
                Some(at + 1)
            }
            _ => None,
        }
    }

    fn anchor(&mut self, at: usize, tag: &Tag, lines: &mut Lines) -> Option<usize> {
        self.format.link = None;
        let is_mention = tag
            .attr("class")
            .is_some_and(|class| class.split_ascii_whitespace().any(|c| c == Mention::CLASS));
        if is_mention {
            lines.push(Content::Mention(self.mention(at, tag)?), self.format.style());
            return Some(self.elements.starts[at].next);
        }
        if !tag.attrs.is_empty() {
            // A link is a style of what is in it, so nothing would be left of an empty one.
            let is_empty = self.content(at).all(|at| match &self.tokens[at].0 {
                // A line ending may turn out to be no more than the layout of the source.
                Token::Text(raw) => {
                    matches!(&segments(raw, true)[..], [Segment::Text(t)] if t == "\n")
                }
                Token::Start(tag) if tag.name == "br" => true,
                _ => self.is_silent(at),
            });
            if self.elements.starts[at].has_block || is_empty {
                return None;
            }
            let href = tag.attr("href").unwrap_or_default();
            self.format.link = Some(Link::with_attrs(href, attrs_without(tag, &["href"]))?);
        }
        Some(at + 1)
    }

    fn mention(&self, at: usize, tag: &Tag) -> Option<Mention> {
        let contact = tag.attr("rel").filter(|rel| !rel.trim().is_empty())?;
        let mut label = String::new();
        for token in self.content(at) {
            let pieces = match &self.tokens[token].0 {
                Token::Text(raw) => segments(raw, true),
                Token::Literal(raw) => segments(raw, false),
                Token::End(_) => continue,
                _ => return None,
            };
            for segment in pieces {
                match segment {
                    Segment::Text(text) => label.push_str(&text),
                    Segment::Break => label.push(' '),
                    Segment::Unknown(_) => return None,
                }
            }
        }
        let label = label.replace('\n', " ").trim().to_owned();
        let attrs = attrs_without(tag, &["rel"]);
        (!label.is_empty()).then(|| Mention { contact: contact.to_owned(), label, attrs })
    }

    /// Keeps the element or comment at `at` as written.
    ///
    /// It has to mean the same wherever it is put. So tags that are open at its end are closed, and
    /// end tags of elements around it become empty comments, which keep the bytes beside them apart.
    fn opaque(&self, at: usize) -> Opaque {
        let element = self.elements.starts[at];
        let mut source = String::new();
        for index in at..element.next {
            let (token, span) = &self.tokens[index];
            match token {
                Token::Literal(raw) => source.push_str(&crate::write::escape_html(raw)),
                Token::End(_) if self.elements.openers[index].is_none_or(|opener| opener < at) => {
                    source.push_str(EMPTY_COMMENT);
                }
                _ => source.push_str(&self.source[span.clone()]),
            }
        }
        if element.content_end == element.next {
            for index in (at..element.next).rev() {
                let Some(tag) = self.start_tag(index).filter(|tag| can_be_open(tag)) else {
                    continue;
                };
                let Element { content_end, next, .. } = self.elements.starts[index];
                if content_end == next && next == element.next {
                    source.push_str("</");
                    source.push_str(&tag.name);
                    source.push('>');
                }
            }
        }
        let mut inside = at..element.next;
        let ends_links = inside
            .any(|at| self.start_tag(at).is_some_and(|tag| tag.name == "a" || ends_links(tag)));
        Opaque { source, text: self.readable(at..element.next), ends_links }
    }

    /// The text a reader would see, with a line for each block.
    fn readable(&self, range: Range<usize>) -> String {
        fn new_line(text: &mut String) {
            text.truncate(text.trim_end_matches(' ').len());
            if !text.is_empty() && !text.ends_with('\n') {
                text.push('\n');
            }
        }
        let mut text = String::new();
        let mut raw_name = "";
        for at in range.clone() {
            let token = &self.tokens[at].0;
            let added = match token {
                Token::Start(tag) => {
                    raw_name = &tag.name;
                    match tag.name.as_str() {
                        "br" => text.push('\n'),
                        "td" | "th" => {
                            if !text.is_empty() && !text.ends_with('\n') {
                                text.push('\t');
                            }
                        }
                        name if is_block(name) => new_line(&mut text),
                        _ => {}
                    }
                    match tag.name.as_str() {
                        "img" => segments(tag.attr("alt").unwrap_or_default(), false),
                        _ => continue,
                    }
                }
                Token::End(name) => {
                    let ours = self.elements.openers[at].is_some_and(|o| o >= range.start);
                    if ours && is_block(name) && !matches!(name.as_str(), "td" | "th") {
                        new_line(&mut text);
                    }
                    continue;
                }
                Token::Text(raw) => segments(raw, true),
                Token::Literal(raw) => segments(raw, false),
                Token::Raw(raw) if matches!(raw_name, "textarea" | "title" | "xmp") => {
                    segments(raw, false)
                }
                Token::Raw(_) | Token::Comment => continue,
            };
            for segment in added {
                match segment {
                    Segment::Text(piece) => {
                        let piece = piece.replace('\n', " ");
                        let at_start = text.is_empty() || text.ends_with(['\n', '\t', ' ']);
                        text.push_str(if at_start {
                            piece.trim_start_matches(' ')
                        } else {
                            &piece
                        });
                    }
                    Segment::Break => text.push('\n'),
                    Segment::Unknown(raw) => text.push_str(raw),
                }
            }
        }
        text.trim().to_owned()
    }
}

/// Whether the element can have content. Browsers ignore the slash in `<p/>`. We believe it for
/// elements we do not know, because then less of the text around them is lost to us.
fn can_be_open(tag: &Tag) -> bool {
    let name = tag.name.as_str();
    let known = is_block(name) || is_formatting(name) || is_raw(name);
    !is_void(name) && (known || !tag.self_closing)
}
