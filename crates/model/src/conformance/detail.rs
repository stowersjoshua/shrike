//! Checks of what belongs to a task besides its row: links and comments.

use std::sync::Arc;

use super::{Probe, finish_to_start};
use crate::{Backend, Edit, Link, LinkKind, NewTask, Scope};

pub fn links_are_in_sets_and_details(backend: Arc<dyn Backend>) {
    let probe = Probe::new(backend);
    let a = probe.create(probe.planned("A"));
    // In another folder, because a set has all links with at least one end in it.
    let b = probe.create(NewTask { folder: Some(probe.other), ..probe.planned("B") });
    probe.submit(vec![finish_to_start(a, b)]);

    let link_in = |folder| -> Option<Link> {
        let links = probe.tasks(Scope::Folder(folder)).links;
        links.into_iter().find(|l| (l.predecessor, l.successor) == (a, b))
    };
    let Some(link) = link_in(probe.folder) else { panic!("no link where the predecessor is") };
    assert_eq!((link.kind, link.lag), (LinkKind::FinishToStart, 0));
    assert_eq!(link_in(probe.other), Some(link), "where the successor is");
    for (task, other) in [(a, b), (b, a)] {
        let links = probe.detail(task).links;
        let ends: Vec<_> = links.iter().map(|(link, task)| (*link, task.id)).collect();
        assert_eq!(ends, [(link, other)], "the detail has the link and the other task");
    }

    let change = Edit::ChangeLink { link: link.id, kind: LinkKind::StartToStart, lag: 960 };
    probe.submit(vec![change]);
    let changed = Link { kind: LinkKind::StartToStart, lag: 960, ..link };
    assert_eq!(link_in(probe.folder), Some(changed));
    probe.submit(vec![Edit::RemoveLink(link.id)]);
    assert_eq!(link_in(probe.folder), None);
    assert!(probe.detail(b).links.is_empty());
}

pub fn comments_are_in_the_detail(backend: Arc<dyn Backend>) {
    let probe = Probe::new(backend);
    let id = probe.create(probe.new_task("Task"));
    let add = |markup: &str, reply_to| {
        probe.submit(vec![Edit::AddComment { task: id, markup: markup.to_owned(), reply_to }]);
    };
    let texts =
        || -> Vec<String> { probe.detail(id).comments.into_iter().map(|c| c.markup).collect() };
    add("First", None);
    let [first] = &probe.detail(id).comments[..] else { panic!("one comment was added") };
    assert_eq!(first.author, probe.me());
    let first = first.id;
    add("Second", Some(first));
    assert_eq!(texts(), ["First", "Second"], "oldest first");
    assert_eq!(probe.task(id).comment_count, 2, "the row of the task has the number");
    assert_eq!(probe.detail(id).comments[1].reply_to, Some(first));

    probe.submit(vec![Edit::ChangeComment { comment: first, markup: "Changed".to_owned() }]);
    assert_eq!(texts(), ["Changed", "Second"]);
    let second = probe.detail(id).comments[1].id;
    probe.submit(vec![Edit::DeleteComment(second)]);
    assert_eq!(texts(), ["Changed"]);
    assert_eq!(probe.task(id).comment_count, 1);
}
