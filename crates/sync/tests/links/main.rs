//! Deleting tasks that are linked, and undoing that.

#![expect(non_snake_case, reason = "capability tests are named cap_<capability>__<criterion>")]
#![expect(clippy::unwrap_used, reason = "a failed unwrap is a failed test")]

mod coming_back;
#[path = "../common/mod.rs"]
mod common;
mod questions;

use api::request::Dates;
use api::wire::{self, RelationType};
use api::{Id, Request};
use common::{Run, count};
use jiff::SignedDuration;
use jiff::civil::{Date, date};
use model::{Edit, EditBatch, LinkKind, Problem, Receipt, Resolution, Schedule};
use sim::{Fault, SmallWorld};
use sync::Input;

/// The small world after a while. The boat is sanded on March 2 and 3, painted on 4 and 5 and
/// launched on the 6th. The first link has a kind and a lag of its own.
fn at_rest() -> (Run, SmallWorld) {
    let (mut run, ids) = Run::small();
    let day = date(2026, 3, 6);
    run.sim.outside().set_dates(&ids.launch, Dates::span(day, day)).unwrap();
    let links = links_of(&run, &ids.paint);
    let id = |kind| links.iter().find(|link| link.1 == kind).unwrap().0;
    let (first_id, second_id) = (id(LinkKind::FinishToStart), id(LinkKind::FinishToFinish));
    let kind = LinkKind::StartToStart;
    run.submit(Edit::ChangeLink { link: first_id, kind, lag: 480 });
    run.submit(Edit::ChangeLink { link: second_id, kind: LinkKind::FinishToStart, lag: 0 });
    run.pass(120);
    assert_eq!(in_wrike(&run), [first(&ids), second(&ids)]);
    run.sent.clear();
    // The worst that Wrike may do.
    run.sim.quirks().link_moves_successor = true;
    (run, ids)
}

type Link = (Id, Id, RelationType, i64);

fn first(ids: &SmallWorld) -> Link {
    (ids.sand.clone(), ids.paint.clone(), RelationType::StartToStart, 480)
}

fn second(ids: &SmallWorld) -> Link {
    (ids.paint.clone(), ids.launch.clone(), RelationType::FinishToStart, 0)
}

/// All links between tasks in Wrike.
fn in_wrike(run: &Run) -> Vec<Link> {
    let show = |link: &wire::Dependency| {
        Some((
            link.predecessor_id.clone()?,
            link.successor_id.clone()?,
            link.relation_type.clone()?,
            link.lag_time.unwrap_or(0),
        ))
    };
    let mut links: Vec<Link> = run.sim.world().dependencies().iter().filter_map(show).collect();
    links.sort_by_key(|link| link.2 != RelationType::StartToStart);
    links
}

fn links_of(run: &Run, task: &Id) -> Vec<(model::LinkId, LinkKind, i64)> {
    let detail = run.view().detail(run.id(task)).unwrap();
    let links = detail.into_iter().flat_map(|detail| detail.links);
    links.map(|(link, _)| (link.id, link.kind, link.lag)).collect()
}

fn delete(run: &mut Run, tasks: &[&Id]) -> Receipt {
    let edits = tasks.iter().map(|task| Edit::DeleteTask(run.id(task))).collect();
    let now = run.now();
    let batch = EditBatch { label: "Delete".into(), edits };
    let (receipt, _) = run.store().submit(&batch, now).unwrap();
    run.step(Input::Tick);
    receipt
}

fn start_of(run: &Run, id: &Id) -> Date {
    let dates = run.sim.world().task(id).unwrap().dates.unwrap();
    dates.start.or(dates.due).unwrap().date()
}

/// The dates of all three tasks are as they were.
fn nothing_moved(run: &Run, ids: &SmallWorld) {
    let days = [(&ids.sand, 2), (&ids.paint, 4), (&ids.launch, 6)];
    for (task, day) in days {
        assert_eq!(start_of(run, task), date(2026, 3, day));
    }
}

fn makes_link(request: &Request) -> bool {
    matches!(request, Request::CreateDependency { .. })
}

/// The questions about links, as the user reads them.
fn questions(run: &Run) -> Vec<String> {
    let texts = run.attention().into_iter().map(|item| match item.problem {
        Problem::Rejected { message } if matches!(item.edit, Edit::AddLink { .. }) => message,
        _ => panic!("{item:?}"),
    });
    texts.collect()
}

/// The user wants these links, and there are no other questions.
fn agree(run: &mut Run, count: usize) {
    let items = run.attention();
    assert_eq!(items.len(), count, "{items:?}");
    for item in items {
        assert!(matches!(item.edit, Edit::AddLink { .. }), "{item:?}");
        assert!(run.resolve(item.id, Resolution::UseMine));
    }
    run.pass(180);
    assert!(run.attention().is_empty() && run.pending() == 0, "{:?}", run.attention());
}

/// Undoes an action, and returns what undoes that.
fn take_back(run: &mut Run, receipt: &Receipt) -> Receipt {
    let now = run.now();
    let (undone, _) = run.store().undo(receipt.undo, now).unwrap();
    run.step(Input::Tick);
    undone
}
