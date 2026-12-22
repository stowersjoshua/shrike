//! Gantt logic without drawing: rows, scale, bars, links, hit tests, drags.
//!
//! The widget owns no rules. It keeps a [`Plan`] (the data), [`Rows`] (what is listed), a [`Scale`]
//! (dates to pixels) and an [`Interaction`] (the pointer), and for each frame it draws the
//! [`Scene`] that [`layout`] returns. Input goes to [`Interaction::handle`], which answers with a
//! [`Preview`] while dragging and with the edits to submit at the end.
//!
//! Days are counted from 1970-01-01. A day covers `n..n + 1`, so a bar from Monday to Tuesday runs
//! from Monday's number to Wednesday's. Pixels are relative to the top left corner of the drawing
//! area, after scrolling.

mod critical;
mod day;
mod describe;
mod geometry;
mod graph;
mod header;
mod hit;
mod interaction;
mod lag;
mod moves;
mod plan;
mod range;
mod route;
mod rows;
mod rules;
mod scale;
mod signpost;
mod together;
mod work;

pub use critical::{CriticalPath, Float, critical_path};
pub use day::{Days, date_of, day_number};
pub use describe::{
    announce, bar_label, cell_date, dates, describe_link, describe_links, describe_task, duration,
    hidden_text, moved_text, stop_text, tooltip,
};
pub use geometry::{BarKind, BarShape, LinkShape, Metrics, Point, Rect, Scene, Viewport, layout};
pub use header::{Header, HeaderCell, days_off, header, today_x};
pub use hit::{Hit, hit_test};
pub use interaction::{Cursor, Input, Interaction, Reaction, Scroll, Stage};
pub use lag::lag_text;
pub use model::limits::Limit;
pub use moves::{Change, Command, PendingLink, Preview, Role, TaskChange, nudge, nudge_all};
pub use plan::Plan;
pub use range::{Stop, accepted_days};
pub use route::{End, Port, Route, route};
pub use rows::{Collapsed, Folds, Item, Line, Row, RowId, RowQuery, Rows, Span, Splice};
pub use rules::{LinkRefusal, check_link, link_kind};
pub use scale::{Scale, Zoom};
pub use signpost::{Side, Signpost};
pub use together::RoomChange;
