//! Turns lines into headings, lists and the like.

use gtk::prelude::*;
use markup::{Attrs, Check, Line, LineKind};

use super::{HEADINGS, Inner};
use crate::rich_view::left_margin;

/// What a line can be turned into.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Shape {
    Text,
    Heading(u8),
    Bullets,
    Numbers,
    Checklist,
    Quote,
    Code,
}

impl Shape {
    pub(super) fn of(line: &Line) -> Option<Self> {
        Some(match &line.kind {
            _ if line.check.is_some() => Self::Checklist,
            LineKind::Paragraph => Self::Text,
            LineKind::Heading { level, .. } => Self::Heading(*level),
            LineKind::Item { ordered: true, .. } => Self::Numbers,
            LineKind::Item { .. } => Self::Bullets,
            LineKind::Quote { .. } => Self::Quote,
            LineKind::Code => Self::Code,
            LineKind::Object(_) => return None,
        })
    }

    /// `above` is the line before. An item continues its list if it is of the same kind.
    pub(super) fn apply(self, old: &Line, above: Option<&Line>) -> Line {
        let depth = match &old.kind {
            LineKind::Item { depth, .. } => *depth,
            _ => 0,
        };
        let item = |ordered, list_attrs: Attrs| {
            let same = above.filter(|above| Shape::of(above) == Some(self));
            let (list_attrs, depth) = match same.map(|line| &line.kind) {
                Some(LineKind::Item { list_attrs, depth: above, .. }) => {
                    (list_attrs.clone(), depth.max(*above))
                }
                _ => (list_attrs, depth),
            };
            LineKind::Item { depth, ordered, list_attrs, attrs: Attrs::default() }
        };
        let kind = match self {
            Self::Text => LineKind::Paragraph,
            Self::Heading(level) => LineKind::Heading { level, attrs: Attrs::default() },
            Self::Bullets => item(false, Attrs::default()),
            Self::Numbers => item(true, Attrs::default()),
            Self::Checklist => item(false, Attrs::checklist()),
            Self::Quote => LineKind::Quote { attrs: Attrs::default() },
            Self::Code => LineKind::Code,
        };
        let check = (self == Self::Checklist)
            .then(|| old.check.clone().unwrap_or_else(|| Check::new(false)));
        Line { kind, check, ..Line::default() }
    }
}

/// What a line gets for its font and margins.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Look {
    pub(super) margin: i32,
    pub(super) heading: u8,
    pub(super) code: bool,
}

impl Look {
    pub(super) fn of(line: &Line) -> Self {
        let heading = if let LineKind::Heading { level, .. } = &line.kind { *level } else { 0 };
        Self { margin: left_margin(line), heading, code: line.kind == LineKind::Code }
    }
}

/// What the line after this one is when Enter is pressed at its end.
pub(super) fn next_line(line: &Line) -> Line {
    let kind = match &line.kind {
        LineKind::Item { depth, ordered, list_attrs, .. } => LineKind::Item {
            depth: *depth,
            ordered: *ordered,
            list_attrs: list_attrs.clone(),
            attrs: Attrs::default(),
        },
        LineKind::Quote { attrs } => LineKind::Quote { attrs: attrs.clone() },
        LineKind::Code => LineKind::Code,
        LineKind::Paragraph | LineKind::Heading { .. } | LineKind::Object(_) => LineKind::Paragraph,
    };
    let check = line.check.as_ref().map(|_| Check::new(false));
    // A new line in a paragraph that Wrike wrote as `<p>` is a paragraph like it.
    let element = if kind == LineKind::Paragraph { line.element.clone() } else { None };
    Line { kind, check, element, restart: false }
}

impl Inner {
    pub(super) fn look_tag(&self, line: &Line) -> gtk::TextTag {
        let look = Look::of(line);
        let known = self.tags.borrow().looks.iter().find(|(l, _)| *l == look).map(|l| l.1.clone());
        known.unwrap_or_else(|| {
            let tag = gtk::TextTag::builder().left_margin(look.margin).build();
            if let Some(scale) = HEADINGS.get(usize::from(look.heading).wrapping_sub(1)) {
                tag.set_scale(*scale);
                tag.set_weight(700);
                tag.set_pixels_above_lines(6);
            }
            if look.code {
                tag.set_family(Some("monospace"));
            }
            self.buffer().tag_table().add(&tag);
            // A style is stronger than the line it is in.
            tag.set_priority(0);
            self.tags.borrow_mut().looks.push((look, tag.clone()));
            self.color_tags();
            tag
        })
    }

    /// Gives a line the font and margin of what it is.
    pub(super) fn lay_out(&self, line: i32) {
        let buffer = self.buffer();
        let what = self.view.line(usize::try_from(line).unwrap_or_default());
        let wanted = self.look_tag(&what);
        let Some(start) = buffer.iter_at_line(line) else { return };
        let mut end = start;
        if !end.forward_line() {
            end = buffer.end_iter();
        }
        for (_, tag) in &self.tags.borrow().looks {
            if *tag != wanted {
                buffer.remove_tag(tag, &start, &end);
            }
        }
        buffer.apply_tag(&wanted, &start, &end);
        self.lay_out_end();
    }

    /// The last line can be empty and then has no character for a tag. It uses the view's margin.
    pub(super) fn lay_out_end(&self) {
        let last = self.buffer().line_count() - 1;
        let line = self.view.line(usize::try_from(last).unwrap_or_default());
        let margin = left_margin(&line);
        if self.view.left_margin() != margin {
            self.view.set_left_margin(margin);
        }
    }

    /// Enter on an empty item ends the list.
    pub(super) fn enter(&self) -> bool {
        let cursor = self.cursor();
        let line = self.cursor_line();
        let empty = cursor.starts_line() && cursor.ends_line();
        if !empty || self.buffer().has_selection() {
            return false;
        }
        match self.view.line(line).kind {
            LineKind::Item { depth, .. } if depth > 0 => self.indent(-1),
            LineKind::Item { .. } | LineKind::Quote { .. } | LineKind::Code => {
                self.set_shape_to(Shape::Text);
                true
            }
            _ => false,
        }
    }

    /// Backspace at the start of an item takes the bullet away before it takes a character.
    pub(super) fn backspace(&self) -> bool {
        if self.buffer().has_selection() || !self.cursor().starts_line() {
            return false;
        }
        match self.view.line(self.cursor_line()) {
            Line { kind: LineKind::Item { depth, .. }, .. } if depth > 0 => self.indent(-1),
            Line { kind: LineKind::Object(_), .. } => false,
            Line { kind: LineKind::Paragraph, check: None, .. } => false,
            _ => {
                self.set_shape_to(Shape::Text);
                true
            }
        }
    }

    pub(super) fn selected_lines(&self) -> (i32, i32) {
        match self.buffer().selection_bounds() {
            // The line after a selected line ending is not selected.
            Some((from, to)) if to.starts_line() && to.line() > from.line() => {
                (from.line(), to.line() - 1)
            }
            Some((from, to)) => (from.line(), to.line()),
            None => (self.cursor().line(), self.cursor().line()),
        }
    }

    pub(super) fn indent(&self, by: i32) -> bool {
        let (first, last) = self.selected_lines();
        let range =
            usize::try_from(first).unwrap_or_default()..=usize::try_from(last).unwrap_or_default();
        let lines = self.view.lines();
        let items = range
            .clone()
            .any(|at| matches!(lines[at.min(lines.len() - 1)].kind, LineKind::Item { .. }));
        if !items {
            return false;
        }
        // An item can be one level below the one above it.
        let deepest = range.start().checked_sub(1).and_then(|at| lines.get(at));
        let deepest = match deepest.map(|line| &line.kind) {
            Some(LineKind::Item { depth, .. }) => depth + 1,
            _ => 0,
        };
        self.remember(None);
        self.view.change_lines(|lines| {
            let mut limit = deepest;
            for line in lines.iter_mut().skip(*range.start()).take(range.clone().count()) {
                let LineKind::Item { depth, .. } = &mut line.kind else { continue };
                *depth = if by > 0 { (*depth + 1).min(limit) } else { depth.saturating_sub(1) };
                limit = *depth + 1;
            }
        });
        for line in first..=last {
            self.lay_out(line);
        }
        self.tell();
        true
    }

    pub(super) fn set_shape(&self, shape: Shape) {
        let (first, last) = self.selected_lines();
        let all = (first..=last).all(|line| {
            Shape::of(&self.view.line(usize::try_from(line).unwrap_or_default())) == Some(shape)
        });
        self.set_shape_to(if all { Shape::Text } else { shape });
        self.view.grab_focus();
    }

    pub(super) fn set_shape_to(&self, shape: Shape) {
        self.remember(None);
        let (first, last) = self.selected_lines();
        self.shape_lines(first, last, shape);
        self.tell();
    }

    pub(super) fn shape_lines(&self, first: i32, last: i32, shape: Shape) {
        for line in first..=last {
            let at = usize::try_from(line).unwrap_or_default();
            self.view.change_lines(|lines| {
                let above = at.checked_sub(1).and_then(|above| lines.get(above)).cloned();
                if let Some(line) = lines.get_mut(at)
                    && !matches!(line.kind, LineKind::Object(_))
                {
                    *line = shape.apply(line, above.as_ref());
                }
            });
            self.lay_out(line);
            if let Some(start) = self.buffer().iter_at_line(line) {
                let mut end = start;
                if !end.ends_line() {
                    end.forward_to_line_end();
                }
                self.view.check_again(&start, &end);
            }
        }
    }

    pub(super) fn tick(&self, line: usize) -> bool {
        if self.view.line(line).check.is_none() {
            return false;
        }
        self.remember(None);
        self.view.change_lines(|lines| {
            if let Some(check) = lines.get_mut(line).and_then(|line| line.check.as_mut()) {
                check.checked = !check.checked;
            }
        });
        self.tell();
        true
    }
}
