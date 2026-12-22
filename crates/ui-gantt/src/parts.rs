//! What the canvas says it draws, for test scripts and the text dump.

use gtk::graphene::Rect;
use timeline::{Hit, Item, Side};
use ui_kit::describe::Part;

use crate::chart::Chart;
use crate::view::Gantt;

impl Gantt {
    pub fn parts(&self) -> Vec<Part> {
        let chart = self.chart.borrow();
        let marks = self.marks.borrow();
        let mut parts = Vec::new();
        let (width, height) = (chart.frame.width, chart.frame.height);
        if width < 1.0 {
            return parts;
        }
        let split = chart.frame.split;
        let header = chart.frame.header;
        // Only what can be seen, so that the middle of a part is a place to click.
        let clip = |(left, right): (f64, f64), x: f64, y: f64, w: f64, h: f64| {
            let (x1, y1) = (x.max(left), y.max(header));
            let (x2, y2) = ((x + w).min(right), (y + h).min(height));
            let size = (x2 - x1, y2 - y1);
            (size.0 >= 1.0 && size.1 >= 1.0)
                .then(|| Rect::new(x1 as f32, y1 as f32, size.0 as f32, size.1 as f32))
        };
        let scene = chart.live();
        for at in scene.rows.clone() {
            let Some(row) = chart.row(at) else { continue };
            let mut state = Vec::new();
            if let Some(task) = row.task()
                && marks.selected.contains(&task)
            {
                state.push("selected");
            }
            if marks.cursor == Some(row.id) {
                state.push("cursor");
            }
            if row.expandable {
                state.push(if row.collapsed { "collapsed" } else { "expanded" });
            }
            if row.span.is_none() {
                state.push("no dates");
            }
            let label = chart.title(row.item).to_owned();
            let (y, tall) = (chart.row_y(at), chart.metrics.row_height);
            if let Some(bounds) = clip((0.0, split), 0.0, y, split, tall) {
                parts.push(Part { kind: "row", label, state: state.join(", "), bounds });
            }
        }
        for bar in &scene.bars {
            let label = chart.title(bar.item).to_owned();
            let rect = bar.rect;
            let (x, y) = (rect.x + split, rect.y + header);
            if let Some(bounds) = clip((split, width), x, y, rect.width, rect.height) {
                let state = bar_state(&chart, bar);
                parts.push(Part { kind: "bar", label, state, bounds });
            }
        }
        for signpost in &scene.signposts {
            if chart.interaction.is_dragging() {
                break; // None is drawn.
            }
            let rect = signpost.rect;
            let (x, y) = (rect.x + split, rect.y + header);
            if let Some(bounds) = clip((split, width), x, y, rect.width, rect.height) {
                let label = chart.title(signpost.item).to_owned();
                let side = match signpost.side {
                    Side::Before => "before",
                    Side::After => "after",
                };
                let state = format!("{side}, {}", signpost.text);
                let state = state.trim_end_matches(", ").to_owned();
                parts.push(Part { kind: "signpost", label, state, bounds });
            }
        }
        for link in &scene.links {
            let Some(found) = chart.plan.link(link.link) else { continue };
            // The longest piece, whose middle is certainly on the line.
            let pieces = link.route.points().windows(2).filter_map(|p| {
                let (a, b) = (p[0], p[1]);
                let (x, y) = (a.x.min(b.x) + split - 1.0, a.y.min(b.y) + header - 1.0);
                let (w, h) = ((a.x - b.x).abs() + 2.0, (a.y - b.y).abs() + 2.0);
                clip((split, width), x, y, w, h)
            });
            let area = |rect: &Rect| rect.width() * rect.height();
            let longest = pieces.max_by(|a, b| area(a).total_cmp(&area(b)));
            if let Some(bounds) = longest {
                let title = |id| chart.title(Item::Task(id));
                let label = format!("{} → {}", title(found.predecessor), title(found.successor));
                let mut state = vec![format!("{:?}", link.kind)];
                if link.conflict {
                    state.push("conflict".into());
                }
                if chart.critical().is_some_and(|path| path.is_critical_link(link.link)) {
                    state.push("critical".into());
                }
                parts.push(Part { kind: "link", label, state: state.join(", "), bounds });
            }
        }
        if let Some(Hit::Bar { row, .. } | Hit::Edge { row, .. } | Hit::Handle { row, .. }) =
            chart.interaction.hover()
        {
            let bar = scene.bars.iter().find(|bar| bar.row == row);
            let ends = bar.map(|bar| bar.handles).unwrap_or_default();
            for (dot, name) in ends.into_iter().zip(["start", "finish"]) {
                let bounds = dot.and_then(|dot| {
                    clip((split, width), split + dot.x - 4.0, header + dot.y - 4.0, 8.0, 8.0)
                });
                if let Some(bounds) = bounds {
                    let state = String::new();
                    parts.push(Part { kind: "handle", label: name.into(), state, bounds });
                }
            }
        }
        let note = match chart.interaction.preview() {
            Some(preview) => Some(chart.explained(preview)),
            None => marks.note.as_ref().map(|note| note.0.clone()),
        };
        if let Some(lines) = note {
            let bounds = Rect::new(0.0, 0.0, 1.0, 1.0);
            let label = lines.first().cloned().unwrap_or_default();
            let state = lines.get(1..).unwrap_or_default().join(", ");
            parts.push(Part { kind: "note", label, state, bounds });
        }
        let line = Rect::new(split as f32 - 2.0, header as f32, 4.0, (height - header) as f32);
        parts.push(Part {
            kind: "split",
            label: "list".into(),
            state: String::new(),
            bounds: line,
        });
        parts
    }
}

fn bar_state(chart: &Chart, bar: &timeline::BarShape) -> String {
    let mut state = Vec::new();
    let preview = chart.preview();
    match bar.item {
        Item::Task(id) => {
            let moved = preview.and_then(|p| p.schedule(id));
            let task = chart.plan.task(id);
            if let Some(schedule) = moved.or(task.map(|task| &task.schedule)) {
                state.push(timeline::dates(schedule, chart.today));
            }
            if chart.critical().is_some_and(|path| path.is_critical(id)) {
                state.push("critical".into());
            }
            if let Some(days) = task.and_then(|task| chart.days_late(task)) {
                state.push(format!("{days} days late"));
            }
            if bar.preview {
                state.push("preview".into());
            }
            if preview.is_some_and(|p| p.may_move().contains(&id)) {
                state.push("may move".into());
            }
        }
        Item::Folder(_) => state.push("summary".into()),
    }
    state.join(", ")
}
