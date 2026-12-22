//! Wrike's HTML dialect to a document tree and back.
//!
//! - [`Document::parse`] reads any input, however broken, and [`Document::to_html`] writes the
//!   dialect Wrike accepts. `parse(to_html(parse(x)))` is always the same tree as `parse(x)`.
//! - What we do not understand is kept as written in an [`Opaque`] node. Its text is readable, but
//!   [`Document::is_fully_editable`] is then false.
//! - [`RichText`] is the same document as lines, style ranges and objects, for a text buffer.
//! - [`set_checkbox`] ticks one checklist item in the original markup and leaves all other bytes.
//!
//! All input is untrusted. Parsing takes time in proportion to the length, nesting is limited, and
//! a [`Link`] can only hold an address that is safe to open.
//!
//! In loose text every `<br>` ends a [`Paragraph`], so paragraphs are the lines a reader sees.
//! A [`Content::LineBreak`] exists only inside headings and paragraphs that were written as `<p>`.

mod edit;
mod entity;
mod parse;
mod plain;
mod token;
mod tree;
mod write;

pub use edit::{Line, LineKind, ObjectRange, RichText, StyledRange};
pub use parse::set_checkbox;
pub use tree::{
    Attrs, Block, Check, Color, Content, Document, Image, Inline, Link, List, ListItem, Mention,
    Opaque, Paragraph, Style, Table, TableCell, TableRow,
};
pub use write::to_pango;
