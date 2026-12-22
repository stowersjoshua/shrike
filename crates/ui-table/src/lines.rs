//! What is listed from top to bottom: headings, tasks and the rows to add one.

use std::collections::HashSet;

use model::query::{Group, Key, Row, Section, Table};
use model::{Task, TaskId};

/// One line of the view.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Line {
    /// Index of the section.
    Heading(usize),
    /// Index in `Table::rows`. The id tells whether that row is still about the same task.
    Task(usize, TaskId),
    /// Adds a task to this section, or to a view without sections.
    Add(Option<usize>),
}

/// What a line is about. Unlike its number, this stays the same when the data changes.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum LineKey {
    Heading(Key),
    Task { id: TaskId, parent: Option<TaskId>, section: Option<Key> },
    Add(Option<Key>),
}

/// What the user closed. Everything is open at first.
#[derive(Clone, Debug, Default)]
pub struct Folds {
    pub tasks: HashSet<TaskId>,
    pub sections: HashSet<Key>,
}

/// Heights in pixels. Headings may be taller than rows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Heights {
    pub row: i32,
    pub heading: i32,
}

/// All lines that are not folded away.
#[derive(Clone, Debug, Default)]
pub struct Lines {
    pub table: Table,
    lines: Vec<Line>,
    /// Line numbers of the headings, ascending.
    headings: Vec<usize>,
}

impl Lines {
    /// `can_add` decides which sections end with a row to add a task.
    pub fn new(
        table: Table,
        tasks: &[Task],
        folds: &Folds,
        can_add: impl Fn(Option<&Section>) -> bool,
    ) -> Self {
        let mut lines = Vec::with_capacity(table.rows.len() + table.sections.len() * 2 + 1);
        let mut headings = Vec::with_capacity(table.sections.len());
        let is_open =
            |row: &Row| tasks.get(row.task).is_none_or(|task| !folds.tasks.contains(&task.id));
        let add_rows = |lines: &mut Vec<Line>, range| {
            lines.extend(table.visible(range, is_open).into_iter().filter_map(|at| {
                let task = tasks.get(table.rows.get(at)?.task)?;
                Some(Line::Task(at, task.id))
            }));
        };
        for (at, section) in table.sections.iter().enumerate() {
            headings.push(lines.len());
            lines.push(Line::Heading(at));
            if folds.sections.contains(&section.label.key) {
                continue;
            }
            add_rows(&mut lines, section.rows.clone());
            if can_add(Some(section)) {
                lines.push(Line::Add(Some(at)));
            }
        }
        if table.sections.is_empty() {
            add_rows(&mut lines, 0..table.rows.len());
            if can_add(None) {
                lines.push(Line::Add(None));
            }
        }
        Self { table, lines, headings }
    }

    pub fn len(&self) -> usize {
        self.lines.len()
    }

    pub fn get(&self, line: usize) -> Option<Line> {
        self.lines.get(line).copied()
    }

    pub fn task(&self, line: usize) -> Option<TaskId> {
        match self.get(line) {
            Some(Line::Task(_, id)) => Some(id),
            _ => None,
        }
    }

    pub fn row(&self, line: usize) -> Option<&Row> {
        match self.get(line) {
            Some(Line::Task(row, _)) => self.table.rows.get(row),
            _ => None,
        }
    }

    /// The tasks of some lines, each once, from top to bottom.
    pub fn tasks(&self, lines: impl Iterator<Item = usize>) -> Vec<TaskId> {
        let mut seen = HashSet::new();
        lines.filter_map(|line| self.task(line)).filter(|id| seen.insert(*id)).collect()
    }

    /// The first line of a task.
    pub fn line_of(&self, id: TaskId) -> Option<usize> {
        self.lines.iter().position(|line| matches!(line, Line::Task(_, other) if *other == id))
    }

    /// The heading above a line, or the line itself if it is one.
    pub fn heading_above(&self, line: usize) -> Option<usize> {
        let count = self.headings.partition_point(|heading| *heading <= line);
        self.headings.get(count.checked_sub(1)?).copied()
    }

    pub fn heading_after(&self, line: usize) -> Option<usize> {
        self.headings.get(self.headings.partition_point(|heading| *heading <= line)).copied()
    }

    pub fn section_of(&self, line: usize) -> Option<&Section> {
        match self.get(self.heading_above(line)?)? {
            Line::Heading(at) => self.table.sections.get(at),
            _ => None,
        }
    }

    /// The line of the task that this one is a subtask of.
    pub fn parent_line(&self, line: usize) -> Option<usize> {
        let depth = self.row(line)?.depth.checked_sub(1)?;
        (0..line).rev().find(|above| self.row(*above).is_some_and(|row| row.depth == depth))
    }

    /// The task that ends the section above a row to add one. Subtasks do not count.
    pub fn last_above(&self, line: usize) -> Option<TaskId> {
        let rows = (0..line).rev().map_while(|above| Some((self.task(above)?, self.row(above)?)));
        rows.filter(|(_, row)| row.depth == 0).map(|(id, _)| id).next()
    }

    pub fn key(&self, line: usize) -> Option<LineKey> {
        let section = || self.section_of(line).map(|section| section.label.key.clone());
        Some(match self.get(line)? {
            Line::Heading(_) => LineKey::Heading(section()?),
            Line::Task(_, id) => LineKey::Task {
                id,
                parent: self.parent_line(line).and_then(|parent| self.task(parent)),
                section: section(),
            },
            Line::Add(_) => LineKey::Add(section()),
        })
    }

    /// Finds the same thing again. A task that moved elsewhere is found at its new place.
    pub fn find(&self, key: &LineKey) -> Option<usize> {
        match key {
            LineKey::Task { id, .. } => {
                let mut places = (0..self.len()).filter(|line| self.task(*line) == Some(*id));
                let first = places.next()?;
                std::iter::once(first)
                    .chain(places)
                    .find(|line| self.key(*line).as_ref() == Some(key))
                    .or(Some(first))
            }
            LineKey::Heading(_) => {
                self.headings.iter().copied().find(|line| self.key(*line).as_ref() == Some(key))
            }
            LineKey::Add(_) => (0..self.len()).find(|line| {
                matches!(self.get(*line), Some(Line::Add(_)))
                    && self.key(*line).as_ref() == Some(key)
            }),
        }
    }

    // Geometry. The lines before a line are rows, except for the headings among them.

    pub fn top(&self, line: usize, heights: Heights) -> i32 {
        let headings = self.headings.partition_point(|heading| *heading < line);
        to_i32(line) * heights.row + to_i32(headings) * (heights.heading - heights.row)
    }

    pub fn height(&self, heights: Heights) -> i32 {
        self.top(self.len(), heights)
    }

    pub fn line_height(&self, line: usize, heights: Heights) -> i32 {
        match self.get(line) {
            Some(Line::Heading(_)) => heights.heading,
            _ => heights.row,
        }
    }

    /// The line at a distance from the top. It may be past the last one.
    pub fn at(&self, y: i32, heights: Heights) -> usize {
        let y = y.max(0);
        let row = heights.row.max(1);
        let above = self.headings.partition_point(|line| self.top(*line, heights) <= y);
        let (first, top) = match above.checked_sub(1).and_then(|at| self.headings.get(at)) {
            Some(heading) => {
                let below = self.top(*heading, heights) + heights.heading;
                if y < below {
                    return *heading;
                }
                (heading + 1, below)
            }
            None => (0, 0),
        };
        first + usize::try_from((y - top) / row).unwrap_or(0)
    }
}

/// The groups of My Work in the form of a table without subtasks. Empty groups are left out.
pub fn from_groups(groups: Vec<Group>) -> Table {
    let mut table = Table::default();
    for group in groups.into_iter().filter(|group| !group.tasks.is_empty()) {
        let start = table.rows.len();
        let rows = group.tasks.iter().enumerate();
        table.rows.extend(rows.map(|(at, task)| Row {
            task: *task,
            depth: 0,
            end: start + at + 1,
            context: false,
        }));
        table.matches += group.tasks.len();
        table.sections.push(Section {
            label: group.label,
            rows: start..table.rows.len(),
            count: group.tasks.len(),
        });
    }
    table
}

fn to_i32(value: usize) -> i32 {
    i32::try_from(value).unwrap_or(i32::MAX)
}
