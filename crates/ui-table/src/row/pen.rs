//! Draws a row.

use super::*;

/// Lines between rows and columns. They have to be seen in high contrast.
pub fn line_color(palette: &Palette) -> RGBA {
    if palette.high_contrast { color::alpha(palette.fg, 0.5) } else { palette.line }
}

/// Everything needed to draw.
pub struct Pen<'a> {
    pub snapshot: &'a gtk::Snapshot,
    pub row: &'a Row,
    pub texts: &'a TextCache,
    pub palette: &'a Palette,
    pub height: f32,
    pub hover: Option<Zone>,
}

impl Pen<'_> {
    pub fn middle(&self) -> f32 {
        ((self.height - 1.0) / 2.0).floor()
    }

    pub fn color(&self, tone: Tone) -> RGBA {
        match tone {
            Tone::Normal => self.palette.fg,
            Tone::Dim => self.palette.dim,
            Tone::Late => self.palette.error,
            Tone::Today => self.palette.today,
        }
    }

    /// Outlines of what can be clicked.
    pub fn edge(&self) -> RGBA {
        if self.palette.high_contrast { self.palette.fg } else { self.palette.faint }
    }

    /// Draws text into a width and returns how much of it was used.
    pub fn text(
        &self,
        text: &str,
        (x, y): (f32, f32),
        width: i32,
        style: TextStyle,
        color: RGBA,
    ) -> f32 {
        if width <= 0 {
            return 0.0;
        }
        let layout = self.texts.line(self.row, text, width, style);
        // Names in Arabic or Hebrew start next to their picture as well, not at the far end.
        let start = layout.pixel_extents().1.x() as f32;
        self.texts.draw(self.snapshot, &layout, (x - start, y), color)
    }

    pub fn task(
        &self,
        content: &Content,
        layout: &Layout,
        scroll: i32,
        quiet: bool,
        recurring: bool,
    ) {
        let pinned = layout.pinned();
        // Columns that scroll sideways go under the title.
        let rest = Rect::new(pinned as f32, 0.0, self.row.width() as f32, self.height);
        self.snapshot.push_clip(&rest);
        for column in 1..layout.places.len() {
            let Some((x, width)) = layout.span(column, scroll) else { continue };
            if x + width <= pinned || x >= self.row.width() {
                continue;
            }
            let Some(cell) = content.cells.get(column) else { continue };
            let editable = content.editable.get(column).copied().unwrap_or(false);
            let hovered = editable && self.hover == Some(Zone::Cell(column));
            if hovered {
                let rect = inside(x + 1, width - 2, self.height, 2.0);
                paint::outline(self.snapshot, rect, 5.0, 1.0, self.edge());
            }
            self.cell(cell, x + PAD, width - 2 * PAD, quiet, hovered);
        }
        if scroll > 0 {
            // Tells where the columns disappear.
            let edge = Rect::new(pinned as f32, 0.0, 1.0, self.height);
            self.snapshot.append_color(&line_color(self.palette), &edge);
        }
        self.snapshot.pop();
        self.title(content, layout, quiet, recurring);
    }

    pub fn title(&self, content: &Content, layout: &Layout, quiet: bool, recurring: bool) {
        let Some(place) = layout.places.first() else { return };
        let start = title_start(content, layout);
        let end = place.x + place.width - PAD;
        if let Some(open) = content.open {
            let color = match self.hover {
                Some(Zone::Arrow) => self.palette.fg,
                _ => self.palette.dim,
            };
            self.arrow((start - layout.slot + 5) as f32, open, color);
        }
        let color = if quiet { self.palette.dim } else { self.palette.fg };
        let style = if content.open.is_some() { TextStyle::Bold } else { TextStyle::Body };
        let room = end - start - title_marks(content);
        let at = (start as f32, self.middle());
        let mut x = start as f32 + self.text(&content.title, at, room, style, color) + 7.0;
        if recurring {
            self.text("↻", (x, self.middle()), 16, TextStyle::Body, self.palette.dim);
            x += 16.0;
        }
        match content.sync {
            SyncState::Synced => {}
            SyncState::Pending => {
                let ring = Rect::new(x, self.middle() - 3.0, 7.0, 7.0);
                paint::outline(self.snapshot, ring, 3.5, 1.5, self.palette.faint);
            }
            SyncState::NeedsAttention => self.warning(x, self.middle()),
        }
    }

    pub fn cell(&self, cell: &Cell, x: i32, width: i32, quiet: bool, hovered: bool) {
        let at = (x as f32, self.middle());
        let normal = if quiet { self.palette.dim } else { self.palette.fg };
        let color = |tone| match tone {
            Tone::Normal => normal,
            tone => self.color(tone),
        };
        match cell {
            Cell::Empty if hovered => {
                self.text("+", at, width, TextStyle::Body, self.palette.dim);
            }
            Cell::Empty | Cell::Checked(false) => {}
            Cell::Text(text, tone) => {
                self.text(text, at, width, TextStyle::Body, color(*tone));
            }
            Cell::Marked(mark, text) => {
                let y = self.middle() - (paint::SWATCH / 2.0).floor();
                paint::swatch(self.snapshot, at.0, y, *mark);
                let at = (at.0 + 16.0, at.1);
                self.text(text, at, width - 16, TextStyle::Body, normal);
            }
            Cell::People(people, names) => self.people(people, names, at, width, normal),
            Cell::Checked(true) => {
                self.check(at.0 + 1.0, at.1 - 5.0, normal);
            }
            Cell::Milestone => self.diamond(at.0 + 6.0, at.1, normal),
            Cell::Place(title, path) => {
                let used = self.text(title, at, width, TextStyle::Body, normal).ceil() as i32 + 8;
                let room = width - used;
                // A few letters of a path say nothing.
                if room >= 48 {
                    let at = (at.0 + used as f32, at.1);
                    self.text(path, at, room, TextStyle::Body, self.palette.dim);
                }
            }
        }
    }

    pub fn people(
        &self,
        people: &[Contact],
        names: &str,
        (x, y): (f32, f32),
        width: i32,
        color: RGBA,
    ) {
        const STEP: f32 = 14.0;
        let context = self.row.pango_context();
        let shown = people.len().min(Avatars::MAX);
        let top = y - (paint::AVATAR / 2.0);
        for (at, person) in people.iter().take(shown).enumerate().rev() {
            let at = (x + at as f32 * STEP, top);
            paint::avatar(self.snapshot, &context, at, paint::AVATAR, person);
        }
        let used = paint::AVATAR as i32 + (shown as i32 - 1) * STEP as i32 + 6;
        self.text(names, (x + used as f32, y), width - used, TextStyle::Body, color);
    }

    pub fn heading(
        &self,
        content: &Content,
        layout: &Layout,
        color: Option<model::Color>,
        count: usize,
        tone: Tone,
        my_work: bool,
    ) {
        // In My Work the air above the heading separates it from the group before.
        let y = if my_work { self.height - 16.0 } else { self.middle() };
        let mut x = (layout.left + BOX_X) as f32;
        let hovered = self.hover.is_some();
        let arrow = if hovered { self.palette.fg } else { self.palette.dim };
        self.arrow_at((x + 2.0, y), content.open.unwrap_or(true), arrow);
        x = layout.places.first().map_or(x, |title| (title.x + layout.slot) as f32);
        if let Some(color) = color {
            paint::swatch(self.snapshot, x, y - (paint::SWATCH / 2.0).floor(), color);
            x += 16.0;
        }
        let end = layout.right.min(self.row.width()) - PAD;
        let room = end - x as i32 - 48;
        x += self.text(&content.title, (x, y), room, TextStyle::Bold, self.color(tone)) + 7.0;
        self.text(&count.to_string(), (x, y), 48, TextStyle::Body, self.palette.dim);
    }

    pub fn add(&self, content: &Content, layout: &Layout, draft: bool) {
        let Some(title) = layout.places.first() else { return };
        let bright = draft || self.hover.is_some();
        let color = if bright { self.palette.fg } else { self.palette.dim };
        let (x, y) = ((title.x + layout.slot) as f32, self.middle());
        // A plus of two lines, so that it is sharp at every text size.
        let plus = (layout.left + BOX_X) as f32 + 6.0;
        self.snapshot.append_color(&color, &Rect::new(plus - 5.0, y, 11.0, 1.0));
        self.snapshot.append_color(&color, &Rect::new(plus, y - 5.0, 1.0, 11.0));
        self.text(&content.title, (x, y), title.width - PAD, TextStyle::Body, color);
    }

    pub fn select_box(&self, layout: &Layout, selected: bool) {
        let x = (layout.left + BOX_X) as f32;
        let rect = Rect::new(x, self.middle() - 6.0, BOX, BOX);
        if selected {
            paint::fill(self.snapshot, rect, 3.5, self.palette.accent);
            self.check(x + 2.0, self.middle() - 5.0, self.palette.accent_fg);
        } else {
            let near = matches!(self.hover, Some(Zone::Box));
            let color = if near { self.palette.fg } else { self.edge() };
            paint::outline(self.snapshot, rect, 3.5, 1.0, color);
        }
    }

    pub fn round_box(&self, layout: &Layout) {
        let x = (layout.left + BOX_X) as f32;
        let rect = Rect::new(x, self.middle() - 7.0, BOX + 1.0, BOX + 1.0);
        let near = matches!(self.hover, Some(Zone::Box));
        let color = if near { self.palette.success } else { self.edge() };
        paint::outline(self.snapshot, rect, 7.0, if near { 1.5 } else { 1.0 }, color);
        if near {
            self.check(x + 2.5, self.middle() - 5.0, self.palette.success);
        }
    }

    /// A check mark, ten pixels wide.
    pub fn check(&self, x: f32, y: f32, color: RGBA) {
        let path = gsk::PathBuilder::new();
        path.move_to(x, y + 5.5);
        path.line_to(x + 3.2, y + 8.5);
        path.line_to(x + 9.0, y + 2.0);
        let stroke = gsk::Stroke::new(1.8);
        self.snapshot.append_stroke(&path.to_path(), &stroke, &color);
    }

    pub fn arrow(&self, x: f32, open: bool, color: RGBA) {
        self.arrow_at((x, self.middle()), open, color);
    }

    /// A small triangle that points down, or right if it is closed.
    pub fn arrow_at(&self, (x, y): (f32, f32), open: bool, color: RGBA) {
        let corners = if open {
            [(-1.0, -2.0), (7.0, -2.0), (3.0, 3.0)]
        } else {
            [(0.0, -4.0), (5.0, 0.0), (0.0, 4.0)]
        };
        self.shape(&corners.map(|(dx, dy)| (x + dx, y + dy)), color);
    }

    pub fn diamond(&self, x: f32, y: f32, color: RGBA) {
        self.shape(&[(x, y - 5.5), (x + 5.5, y), (x, y + 5.5), (x - 5.5, y)], color);
    }

    pub fn warning(&self, x: f32, y: f32) {
        let color = self.palette.warning;
        self.shape(&[(x + 5.0, y - 5.0), (x + 10.5, y + 5.0), (x - 0.5, y + 5.0)], color);
        let mark = self.palette.view_bg;
        self.snapshot.append_color(&mark, &Rect::new(x + 4.25, y - 1.5, 1.5, 3.5));
        self.snapshot.append_color(&mark, &Rect::new(x + 4.25, y + 2.8, 1.5, 1.4));
    }

    pub fn shape(&self, corners: &[(f32, f32)], color: RGBA) {
        let path = gsk::PathBuilder::new();
        for (at, (x, y)) in corners.iter().enumerate() {
            if at == 0 {
                path.move_to(*x, *y);
            } else {
                path.line_to(*x, *y);
            }
        }
        path.close();
        self.snapshot.append_fill(&path.to_path(), gsk::FillRule::Winding, &color);
    }
}
