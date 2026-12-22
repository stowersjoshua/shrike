//! The document tree.

use std::sync::Arc;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Document {
    pub blocks: Vec<Block>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Block {
    Paragraph(Paragraph),
    Heading {
        /// 1 to 6.
        level: u8,
        attrs: Attrs,
        content: Vec<Inline>,
    },
    List(List),
    Quote {
        /// Wrike notes here which comment, task or folder is quoted.
        attrs: Attrs,
        blocks: Vec<Block>,
    },
    Code(String),
    Table(Table),
    /// An image on a line of its own. Images between words are [`Content::Image`].
    Image(Image),
    Divider,
    Opaque(Opaque),
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Paragraph {
    /// Present if this line is a checklist item, in a list or not.
    pub check: Option<Check>,
    /// The attributes of its `<p>`, which has space around it. `None` for a loose line of text.
    pub element: Option<Attrs>,
    pub content: Vec<Inline>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct List {
    pub ordered: bool,
    pub attrs: Attrs,
    pub items: Vec<ListItem>,
}

/// Usually one paragraph, followed by the lists nested below it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ListItem {
    pub attrs: Attrs,
    pub blocks: Vec<Block>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Table {
    pub attrs: Attrs,
    pub rows: Vec<TableRow>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TableRow {
    pub attrs: Attrs,
    pub cells: Vec<TableCell>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TableCell {
    pub header: bool,
    pub attrs: Attrs,
    pub blocks: Vec<Block>,
}

/// The box of a checklist item.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Check {
    pub checked: bool,
    pub(crate) label: Label,
    pub(crate) input: Attrs,
}

/// Where the source puts the `<label>` of a checkbox. Wrike's own editor puts it around the box and
/// the text. Its documentation says nothing about checklists, so other forms are kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Label {
    None,
    Around(Attrs),
    BoxOnly(Attrs),
    TextOnly(Attrs),
}

impl Default for Label {
    fn default() -> Self {
        Self::Around(Attrs::default())
    }
}

impl Check {
    pub fn new(checked: bool) -> Self {
        Self { checked, ..Self::default() }
    }
}

/// A piece of a line with one style.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Inline {
    pub content: Content,
    pub style: Style,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Content {
    Text(String),
    LineBreak,
    Mention(Mention),
    Image(Image),
    Opaque(Opaque),
}

impl Inline {
    pub fn new(content: Content, style: Style) -> Self {
        Self { content, style }
    }

    pub fn text(text: impl Into<String>) -> Self {
        Self::new(Content::Text(text.into()), Style::default())
    }
}

impl From<Mention> for Inline {
    fn from(mention: Mention) -> Self {
        Self::new(Content::Mention(mention), Style::default())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Style {
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
    pub code: bool,
    pub color: Option<Color>,
    /// A highlight behind the text.
    pub background: Option<Color>,
    pub link: Option<Link>,
}

/// Wrike replaces colours outside its palette with the closest one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Color {
    pub red: u8,
    pub green: u8,
    pub blue: u8,
}

impl Color {
    /// `#RRGGBB`
    pub fn to_hex(self) -> String {
        format!("#{:02X}{:02X}{:02X}", self.red, self.green, self.blue)
    }

    /// Whether black text is easier to read on it than white text.
    pub fn is_light(self) -> bool {
        let [r, g, b] = [self.red, self.green, self.blue].map(u32::from);
        r * 299 + g * 587 + b * 114 > 140_000
    }

    /// Reads `#rgb`, `#rrggbb` and `rgb(r, g, b)`.
    pub(crate) fn from_css(css: &str) -> Option<Self> {
        let css = css.trim();
        if let Some(hex) = css.strip_prefix('#') {
            if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                return None;
            }
            let value = u32::from_str_radix(hex, 16).ok()?;
            let [_, red, green, blue] = value.to_be_bytes();
            return match hex.len() {
                6 => Some(Self { red, green, blue }),
                3 => Some(Self {
                    red: green * 0x11,
                    green: (blue >> 4) * 0x11,
                    blue: (blue & 15) * 0x11,
                }),
                _ => None,
            };
        }
        let mut parts = css.strip_prefix("rgb(")?.strip_suffix(')')?.split(',');
        let mut next = || parts.next()?.trim().parse().ok();
        let color = Self { red: next()?, green: next()?, blue: next()? };
        parts.next().is_none().then_some(color)
    }
}

/// An address that is safe to open: `http`, `https` or `mailto`.
#[derive(Debug, Clone)]
pub struct Link(Arc<(String, Attrs)>);

impl PartialEq for Link {
    fn eq(&self, other: &Self) -> bool {
        // Pieces of one long link share it, so most comparisons end here.
        Arc::ptr_eq(&self.0, &other.0) || self.0 == other.0
    }
}

impl Eq for Link {}

impl Link {
    /// `None` if the address is not one we may open. It should then be shown as text.
    pub fn new(href: &str) -> Option<Self> {
        let href = safe_href(href)?;
        // Wrike asks for this on links that leave it.
        let attrs = if is_wrike(href) { vec![] } else { vec![("rel", "nofollow")] };
        Some(Self(Arc::new((href.to_owned(), attrs.into_iter().collect()))))
    }

    pub(crate) fn with_attrs(href: &str, attrs: Attrs) -> Option<Self> {
        Some(Self(Arc::new((safe_href(href)?.to_owned(), attrs))))
    }

    pub fn href(&self) -> &str {
        &self.0.0
    }

    pub(crate) fn attrs(&self) -> &Attrs {
        &self.0.1
    }
}

fn after_scheme<'a>(href: &'a str, scheme: &str) -> Option<&'a str> {
    let (start, rest) = href.split_at_checked(scheme.len())?;
    start.eq_ignore_ascii_case(scheme).then_some(rest).filter(|rest| !rest.is_empty())
}

fn safe_href(href: &str) -> Option<&str> {
    let href = href.trim_matches(|c: char| c.is_ascii_whitespace());
    let known = ["https://", "http://", "mailto:"].iter().any(|s| after_scheme(href, s).is_some());
    (known && !href.contains(char::is_control)).then_some(href)
}

fn is_wrike(href: &str) -> bool {
    let Some(rest) = after_scheme(href, "https://") else {
        return after_scheme(href, "mailto:").is_some();
    };
    let authority = rest.split(['/', '?', '#', '\\']).next().unwrap_or_default();
    let host = authority.to_ascii_lowercase();
    host == "wrike.com" || host.ends_with(".wrike.com")
}

/// A person or group who is notified when the comment is sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mention {
    /// The mention key of a contact, or `@followers` or `@assignees`.
    pub contact: String,
    /// What the reader sees, with its `@`.
    pub label: String,
    pub(crate) attrs: Attrs,
}

impl Mention {
    /// The class by which Wrike recognises a mention.
    pub(crate) const CLASS: &'static str = "stream-user-id";

    pub fn new(contact: impl Into<String>, name: &str) -> Self {
        let contact = contact.into();
        let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
        let label = if name.starts_with('@') { name } else { format!("@{name}") };
        let quasi = if contact.starts_with('@') { " quasi-contact" } else { "" };
        let class = format!("{} avatar{quasi}", Self::CLASS);
        Self { contact, label, attrs: [("class", class)].into_iter().collect() }
    }

    /// Everyone who follows the task.
    pub fn followers() -> Self {
        Self::new("@followers", "@followers")
    }

    /// Everyone the task is assigned to.
    pub fn assignees() -> Self {
        Self::new("@assignees", "@assignees")
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Image {
    /// As written in the source, so not checked. Never fetch it without looking.
    pub src: String,
    pub attrs: Attrs,
}

impl Image {
    pub fn alt(&self) -> &str {
        self.attrs.get("alt").unwrap_or_default()
    }
}

/// Markup we do not understand. Only the parser makes these, so that one can never disturb the
/// markup around it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Opaque {
    pub(crate) source: String,
    pub(crate) text: String,
    /// It has links or blocks inside, which cannot be part of a link around it.
    pub(crate) ends_links: bool,
}

impl Opaque {
    /// The original markup. Tags left open at its end are closed.
    pub fn source(&self) -> &str {
        &self.source
    }

    /// What to show in its place. Empty for comments and scripts.
    pub fn text(&self) -> &str {
        &self.text
    }
}

/// Attributes we do not interpret but write back.
#[derive(Debug, Clone, Default)]
pub struct Attrs(Option<Arc<Vec<(String, String)>>>);

impl PartialEq for Attrs {
    fn eq(&self, other: &Self) -> bool {
        match (&self.0, &other.0) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b) || a == b,
            (a, b) => a.is_none() && b.is_none(),
        }
    }
}

impl Eq for Attrs {}

impl<K: Into<String>, V: Into<String>> FromIterator<(K, V)> for Attrs {
    fn from_iter<I: IntoIterator<Item = (K, V)>>(attrs: I) -> Self {
        let attrs: Vec<_> = attrs.into_iter().map(|(k, v)| (k.into(), v.into())).collect();
        Self((!attrs.is_empty()).then(|| Arc::new(attrs)))
    }
}

impl Attrs {
    /// What Wrike's own editor gives a list of checkboxes.
    pub fn checklist() -> Self {
        [("class", "checklist"), ("style", "list-style-type: none;")].into_iter().collect()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_none()
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &str)> {
        self.0.iter().flat_map(|a| a.iter()).map(|(k, v)| (k.as_str(), v.as_str()))
    }

    pub fn get(&self, name: &str) -> Option<&str> {
        self.iter().find(|(k, _)| *k == name).map(|(_, v)| v)
    }
}

impl List {
    /// The number of the first item of an ordered list.
    pub fn first_number(&self) -> i32 {
        self.attrs.get("start").and_then(|s| s.trim().parse().ok()).unwrap_or(1)
    }
}

impl Document {
    /// Whether rich text editing can represent all of it. If not, editing should be refused.
    pub fn is_fully_editable(&self) -> bool {
        let mut editable = true;
        walk(&self.blocks, &mut |node| {
            editable &= !matches!(node, Node::Opaque);
        });
        editable
    }

    /// All checklist items, in the order that [`set_checkbox`](crate::set_checkbox) counts them.
    pub fn checks(&self) -> Vec<&Check> {
        let mut checks = Vec::new();
        walk(&self.blocks, &mut |node| {
            if let Node::Check(check) = node {
                checks.push(check);
            }
        });
        checks
    }

    /// Everyone mentioned, in order. For telling the user who will be notified.
    pub fn mentions(&self) -> Vec<&Mention> {
        let mut mentions = Vec::new();
        walk(&self.blocks, &mut |node| {
            if let Node::Mention(mention) = node {
                mentions.push(mention);
            }
        });
        mentions
    }
}

enum Node<'a> {
    Check(&'a Check),
    Mention(&'a Mention),
    Opaque,
}

fn walk<'a>(blocks: &'a [Block], visit: &mut impl FnMut(Node<'a>)) {
    for block in blocks {
        match block {
            Block::Paragraph(paragraph) => {
                if let Some(check) = &paragraph.check {
                    visit(Node::Check(check));
                }
                walk_inlines(&paragraph.content, visit);
            }
            Block::Heading { content, .. } => walk_inlines(content, visit),
            Block::List(list) => list.items.iter().for_each(|item| walk(&item.blocks, visit)),
            Block::Quote { blocks, .. } => walk(blocks, visit),
            Block::Table(table) => {
                for cell in table.rows.iter().flat_map(|row| &row.cells) {
                    walk(&cell.blocks, visit);
                }
            }
            Block::Opaque(_) => visit(Node::Opaque),
            Block::Code(_) | Block::Image(_) | Block::Divider => {}
        }
    }
}

fn walk_inlines<'a>(content: &'a [Inline], visit: &mut impl FnMut(Node<'a>)) {
    for inline in content {
        match &inline.content {
            Content::Mention(mention) => visit(Node::Mention(mention)),
            Content::Opaque(_) => visit(Node::Opaque),
            Content::Text(_) | Content::LineBreak | Content::Image(_) => {}
        }
    }
}
