//! Selected rows as text for a spreadsheet, a message or a document.

use gtk::prelude::*;
use gtk::{gdk, glib};

/// One task to copy: its title, its address if it has one, and its cells.
#[derive(Clone, Debug, PartialEq)]
pub struct Copied {
    pub title: String,
    pub link: Option<String>,
    pub cells: Vec<String>,
}

/// Lines with tabs, the way spreadsheets want it. The first line names the columns.
pub fn table(names: &[String], rows: &[Copied]) -> String {
    let line = |cells: &mut dyn Iterator<Item = &String>| {
        let cells: Vec<_> = cells.map(|cell| cell.replace(['\t', '\n', '\r'], " ")).collect();
        cells.join("\t")
    };
    let mut lines = Vec::new();
    if rows.len() > 1 {
        lines.push(line(&mut names.iter()));
    }
    lines.extend(
        rows.iter().map(|row| line(&mut std::iter::once(&row.title).chain(row.cells.iter()))),
    );
    lines.join("\n")
}

/// The same with a link on each title, for documents and mail.
pub fn table_html(names: &[String], rows: &[Copied]) -> String {
    let cells = |tag: &str, cells: &mut dyn Iterator<Item = String>| -> String {
        cells.map(|cell| format!("<{tag}>{cell}</{tag}>")).collect()
    };
    let escape = |text: &String| glib::markup_escape_text(text).to_string();
    let head = cells("th", &mut names.iter().map(escape));
    let body: String = rows
        .iter()
        .map(|row| {
            let title = std::iter::once(anchor(row));
            let line = cells("td", &mut title.chain(row.cells.iter().map(escape)));
            format!("<tr>{line}</tr>")
        })
        .collect();
    format!("<table><tr>{head}</tr>{body}</table>")
}

/// Title and address, one task on each line.
pub fn links(rows: &[Copied]) -> String {
    let line = |row: &Copied| match &row.link {
        Some(link) => format!("{} {link}", row.title),
        None => row.title.clone(),
    };
    rows.iter().map(line).collect::<Vec<_>>().join("\n")
}

pub fn links_html(rows: &[Copied]) -> String {
    rows.iter().map(anchor).collect::<Vec<_>>().join("<br>")
}

fn anchor(row: &Copied) -> String {
    let title = glib::markup_escape_text(&row.title);
    match &row.link {
        Some(link) => format!("<a href=\"{}\">{title}</a>", glib::markup_escape_text(link)),
        None => title.into(),
    }
}

/// Offers both forms; the program that pastes takes the one it likes.
pub fn put(widget: &impl IsA<gtk::Widget>, plain: &str, html: &str) {
    let html = gdk::ContentProvider::for_bytes("text/html", &glib::Bytes::from(html.as_bytes()));
    let plain = gdk::ContentProvider::for_value(&plain.to_value());
    let both = gdk::ContentProvider::new_union(&[html, plain]);
    if let Err(error) = widget.clipboard().set_content(Some(&both)) {
        tracing::warn!(%error, "could not copy");
    }
}
