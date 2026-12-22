//! Finds a task by its title, for links and parents.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk::glib;
use gtk::prelude::*;
use model::{SearchQuery, SearchTarget, TaskId};
use ui_kit::{LiveData, Mark, Row, SearchList};

const LIMIT: usize = 40;

/// Titles of the current view first; typing searches all tasks on this computer. `without` are
/// tasks that make no sense here, such as the task itself.
pub(crate) fn task_picker(
    data: &LiveData,
    placeholder: &str,
    without: Vec<TaskId>,
    on_pick: impl Fn(TaskId, &str) + 'static,
) -> gtk::Popover {
    let list = SearchList::new(placeholder, 320);
    let popover = gtk::Popover::builder()
        .child(list.widget())
        .has_arrow(false)
        .css_classes(["picker"])
        .width_request(340)
        .build();
    let shown: Rc<RefCell<Vec<(TaskId, String)>>> = Rc::default();
    let near: Vec<_> = {
        let tasks = data.tasks();
        let near = tasks.tasks.iter().filter(|task| !without.contains(&task.id)).take(LIMIT);
        near.map(|task| (task.id, task.title.clone(), String::new())).collect()
    };
    // The list lives as long as the popover; the closures must not keep it.
    let owner = Rc::new(list.clone());
    let show = {
        let (list, shown) = (Rc::downgrade(&owner), shown.clone());
        move |found: Vec<(TaskId, String, String)>| {
            let Some(list) = list.upgrade() else { return };
            let rows = found.iter().map(|(_, title, detail)| Row {
                mark: Mark::None,
                title: title.clone(),
                detail: detail.clone(),
                ..Row::default()
            });
            list.set_rows(rows.collect());
            shown.replace(found.into_iter().map(|(id, title, _)| (id, title)).collect());
        }
    };
    show(near.clone());
    let asked = Rc::new(Cell::new(0_u64));
    let backend = data.backend().clone();
    list.on_query(move |text| {
        let number = asked.get() + 1;
        asked.set(number);
        if text.trim().is_empty() {
            show(near.clone());
            return;
        }
        let query = SearchQuery { text: text.to_owned(), limit: LIMIT, full_text: false };
        let reply = backend.search(query);
        let (asked, show, without) = (asked.clone(), show.clone(), without.clone());
        glib::spawn_future_local(async move {
            let Ok(hits) = reply.await else { return };
            // A slower answer to an older question must not replace a newer one.
            if asked.get() != number {
                return;
            }
            let tasks = hits.into_iter().filter_map(|hit| match hit.target {
                SearchTarget::Task(id) if !without.contains(&id) => {
                    Some((id, hit.title, hit.location))
                }
                _ => None,
            });
            show(tasks.collect());
        });
    })
    .tie(&popover);
    list.on_activate({
        let popover = popover.downgrade();
        move |at| {
            let _keep = &owner;
            let picked = shown.borrow().get(at).cloned();
            if let Some(popover) = popover.upgrade() {
                popover.popdown();
            }
            if let Some((id, title)) = picked {
                on_pick(id, &title);
            }
        }
    })
    .tie(&popover);
    let entry = list.entry().clone();
    popover.connect_show(move |_| {
        entry.grab_focus();
    });
    popover
}
