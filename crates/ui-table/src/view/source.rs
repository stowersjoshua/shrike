//! Tells the grid what each line shows, and does what the header asks for.

use super::*;

impl TableView {
    fn task_content(&self, at: usize, id: TaskId, lines: &Lines) -> Option<Content> {
        let set = self.cx.data.tasks();
        let row = lines.table.rows.get(at)?;
        let task = set.tasks.get(row.task).filter(|task| task.id == id)?;
        let catalog = self.cx.data.catalog();
        let cx = query::Context {
            catalog: &catalog,
            today: self.day.get(),
            zone: &self.zone,
            first_weekday: ui_kit::first_weekday(),
        };
        let group = catalog.status_group(task.status);
        let layout = self.grid.layout();
        let cells = layout.places.iter().map(|place| {
            let cell = cell(task, place.property, &set.tasks, &cx);
            match cell {
                Shown::Empty if place.property == Property::Folders => {
                    self.parent_place(task).unwrap_or_default()
                }
                // The parent is a subtask as well, and what it belongs to may not be loaded.
                Shown::Place(title, path) if self.is_my_work() && path.is_empty() => {
                    self.parent_place(task).unwrap_or(Shown::Place(title, path))
                }
                // The heading already says how urgent it is.
                Shown::Text(text, Tone::Late | Tone::Today | Tone::Normal) if self.is_my_work() => {
                    Shown::Text(text, Tone::Dim)
                }
                cell => cell,
            }
        });
        Some(Content {
            kind: Kind::Task {
                id,
                quiet: row.context
                    || matches!(group, StatusGroup::Completed | StatusGroup::Canceled),
                recurring: task.recurring,
            },
            title: task.title.clone(),
            cells: cells.collect(),
            editable: layout.places.iter().map(|p| is_editable(p.property, &catalog)).collect(),
            depth: row.depth,
            open: lines.table.has_children(at).then(|| !self.folds.borrow().tasks.contains(&id)),
            selected: self.cx.selection.contains(id),
            sync: task.sync,
        })
    }

    /// Where a subtask is whose parent is not listed. It is known a moment later.
    fn parent_place(&self, task: &Task) -> Option<Shown> {
        let parent = task.parents.first().copied().filter(|_| task.folders.is_empty())?;
        if let Some(known) = self.parents.borrow().get(&parent) {
            return known.clone();
        }
        self.parents.borrow_mut().insert(parent, None);
        let weak = self.this.clone();
        let backend = self.cx.data.backend().clone();
        glib::spawn_future_local(async move {
            let Ok(first) = backend.detail(parent).await else { return };
            let title = first.task.title.clone();
            // A parent can be a subtask itself. Only the topmost one is in a folder.
            let mut top = first;
            for _ in 0..8 {
                let above = top.parents.first().map(|above| above.id);
                match above.filter(|_| top.task.folders.is_empty()) {
                    Some(above) => match backend.detail(above).await {
                        Ok(detail) => top = detail,
                        Err(_) => break,
                    },
                    None => break,
                }
            }
            let Some(this) = weak.upgrade() else { return };
            let path = path(&top.task, &this.cx.data.catalog());
            this.parents.borrow_mut().insert(parent, Some(Shown::Place(title, path)));
            this.grid.refresh(false);
        });
        None
    }

    fn heading(&self, section: &Section) -> Content {
        let key = &section.label.key;
        let tone = match key {
            Key::When(When::Overdue) => Tone::Late,
            Key::When(When::Today) => Tone::Today,
            _ => Tone::Normal,
        };
        let title = match key {
            Key::Empty if self.is_my_work() => "No date".to_owned(),
            _ => section.label.title.clone(),
        };
        Content {
            kind: Kind::Heading { color: section.label.color, count: section.count, tone },
            title,
            open: Some(self.is_open(key)),
            ..Content::default()
        }
    }
}

impl Source for TableView {
    fn content(&self, line: usize) -> Content {
        let lines = self.grid.lines();
        let content = match lines.get(line) {
            Some(Line::Task(at, id)) => self.task_content(at, id, &lines),
            Some(Line::Heading(at)) => lines.table.sections.get(at).map(|s| self.heading(s)),
            Some(Line::Add(at)) => {
                let key = at.and_then(|at| lines.table.sections.get(at)).map(|s| &s.label.key);
                let draft = self.slot(key).and_then(|slot| self.drafts.get(&slot));
                Some(Content {
                    kind: Kind::Add { draft: draft.is_some() },
                    title: draft.unwrap_or_else(|| "Add a task".to_owned()),
                    ..Content::default()
                })
            }
            None => None,
        };
        content.unwrap_or_default()
    }

    fn layout(&self, width: i32, scale: f64) -> Layout {
        let catalog = self.cx.data.catalog();
        if self.is_my_work() {
            Layout::my_work(&catalog, width, scale)
        } else {
            Layout::table(&self.columns.borrow(), &catalog, width, scale)
        }
    }

    fn tooltip(&self, line: usize, zone: Zone) -> Option<String> {
        let row = self.grid.row(line)?;
        let content = row.content();
        if !matches!(content.kind, Kind::Task { .. }) {
            return None;
        }
        match zone {
            Zone::Box if self.is_my_work() => Some("Complete".to_owned()),
            Zone::Box | Zone::Arrow | Zone::Blank => None,
            Zone::Cell(0) => {
                let title = row.is_cut_off(0).then(|| content.title.clone());
                let sync = match content.sync {
                    SyncState::Synced => None,
                    SyncState::Pending => Some("Not sent to Wrike yet".to_owned()),
                    SyncState::NeedsAttention => {
                        Some("A change was not accepted. See “Pending edits”.".to_owned())
                    }
                };
                let lines: Vec<_> = title.into_iter().chain(sync).collect();
                (!lines.is_empty()).then(|| lines.join("\n"))
            }
            Zone::Cell(column) => {
                row.is_cut_off(column).then(|| content.cells.get(column).map(Shown::plain))?
            }
        }
    }

    fn pressed(&self, press: Press) {
        self.press(press);
    }

    fn focused(&self, on: bool) {
        if on && self.cursor.borrow().is_none() {
            self.focus_first();
        }
    }
}

impl TableView {
    pub(super) fn header_asks(&self, ask: Ask) {
        match ask {
            Ask::Sort(column) => self.sort_by(column),
            Ask::ResizeBegin(_) => {
                // From here on the title keeps its width, or the edge would run from the pointer.
                let shown = self.grid.layout().places.first().map(|title| title.width);
                if let (Some(width), Some(title)) = (shown, self.columns.borrow_mut().first_mut()) {
                    title.1 = self.unscaled(width);
                }
            }
            Ask::Resize(column, width) => {
                self.set_width(column, width);
                self.grid.refresh(true);
            }
            Ask::ResizeEnd => self.store_columns(),
            Ask::Move(from, to) => {
                let moved = columns::moved(self.columns.borrow().clone(), from, to);
                self.columns.replace(moved);
                self.store_columns();
            }
            Ask::Menu(column, at) => {
                if let Some(header) = self.grid.header() {
                    self.column_menu(column, header.upcast_ref(), at);
                }
            }
        }
    }

    /// Widths are kept for text of the usual size.
    fn unscaled(&self, width: i32) -> u16 {
        (f64::from(width) / self.grid.text_scale()).round().clamp(0.0, 9999.0) as u16
    }

    /// Sets the width as it is on screen.
    pub fn set_width(&self, column: usize, width: i32) {
        let width = self.unscaled(width);
        if let Some(column) = self.columns.borrow_mut().get_mut(column) {
            let least = if column.0 == Property::Title { 120 } else { columns::NARROWEST };
            column.1 = width.clamp(least, 1200);
        }
    }

    /// Keeps the columns as they are drawn now.
    pub fn store_columns(&self) {
        let catalog = self.cx.data.catalog();
        let chosen = columns::chosen(self.columns.borrow().clone(), &catalog);
        self.cx.options.update(|settings| settings.columns = chosen);
    }
}
