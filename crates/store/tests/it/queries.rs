//! What views ask for.

use crate::support::{World, comment, from, task};
use api::wire;
use model::{Edit, Scope, SearchHit, SearchQuery, SearchTarget};
use serde_json::json;

fn search(w: &World, text: &str, full_text: bool) -> Vec<SearchHit> {
    w.store.view().search(&SearchQuery { text: text.into(), limit: 10, full_text }).unwrap()
}

fn titles(w: &World, text: &str) -> Vec<String> {
    search(w, text, false).into_iter().map(|hit| hit.title).collect()
}

fn with_titles(list: &[&str]) -> World {
    let mut w = World::new();
    for (title, n) in list.iter().zip(1..) {
        let id = format!("T{n}");
        w.fetch(&wire::Task { title: Some((*title).into()), ..task(&id, 10) });
    }
    w
}

#[test]
fn an_empty_store_has_no_open_tasks_to_count() {
    let dir = tempfile::tempdir().unwrap();
    let store = store::Store::open(&dir.path().join("account")).unwrap();
    assert_eq!(store.view().folder_counts().unwrap().len(), 0);
}

#[test]
fn cap_filter_search__search_finds_words_from_descriptions_and_comments() {
    let mut w = World::with_tasks(3);
    w.fetch(&wire::Task {
        description: Some(
            "<p>Ask the <b>lum</b>beryard about</p><p>delivery &amp; price of beams</p>".into(),
        ),
        ..task("T1", 20)
    });
    let id = w.id("T2");
    let asked = w.store.next_request();
    let said = [comment("C1", "T2", "The <b>lumberyard</b> is closed on Monday", 30)];
    w.store.write(|tx| tx.apply_task_comments(id, &said, asked)).unwrap();

    let hits = search(&w, "lumberyard", true);
    assert_eq!(hits.len(), 2);
    assert_eq!(hits[0].target, SearchTarget::Task(w.id("T1")));
    assert_eq!(hits[0].title, "Task T1");
    assert_eq!(hits[0].location, "Home / Folder YARD");
    let excerpt = hits[0].excerpt.as_deref().unwrap();
    assert!(excerpt.contains("lumberyard about delivery & price"), "{excerpt}");
    assert!(matches!(hits[1].target, SearchTarget::Comment(task, _) if task == id));
    let excerpt = hits[1].excerpt.as_deref().unwrap();
    assert_eq!(excerpt, "The lumberyard is closed on Monday");

    assert!(search(&w, "lumberyard", false).is_empty(), "titles only");
    assert_eq!(search(&w, "beam deliv", true).len(), 1, "unfinished words in any order");
    assert!(search(&w, "lumberyard tuesday", true).is_empty(), "every word must occur");
}

#[test]
fn the_users_own_text_is_found_at_once_and_deleted_text_is_not() {
    let mut w = World::with_tasks(2);
    let id = w.id("T1");
    let said = w.edit(Edit::AddComment { task: id, markup: "Zebra".into(), reply_to: None });
    w.edit(Edit::SetDescription(id, "Giraffe".into()));
    assert_eq!(search(&w, "zebra", true).len(), 1);
    assert_eq!(search(&w, "giraffe", true).len(), 1);
    w.undo(&said);
    assert!(search(&w, "zebra", true).is_empty());
    w.edit(Edit::DeleteTask(id));
    assert!(search(&w, "giraffe", true).is_empty());
}

#[test]
fn titles_are_ranked_like_in_other_pickers() {
    let mut w = with_titles(&["Reorder paint", "Order paint", "Order", "Paint order", "Élan"]);
    assert_eq!(titles(&w, "order"), ["Order", "Order paint", "Paint order", "Reorder paint"]);
    assert_eq!(titles(&w, "PAINT ord"), ["Order paint", "Paint order", "Reorder paint"]);
    assert_eq!(titles(&w, "elan"), ["Élan"]);
    assert_eq!(titles(&w, "  "), Vec::<String>::new());

    // Finished tasks come after open ones that match as well.
    w.edit(Edit::SetStatus(w.id("T2"), w.status("Done")));
    assert_eq!(titles(&w, "paint ord"), ["Paint order", "Order paint", "Reorder paint"]);
}

#[test]
fn folders_and_files_are_found_too() {
    let mut w = World::with_tasks(1);
    let hits = search(&w, "folder shed", false);
    assert_eq!(hits[0].target, SearchTarget::Folder(w.folder("SHED")));
    assert_eq!(hits[0].location, "Home / Folder YARD");
    let id = w.id("T1");
    let asked = w.store.next_request();
    let file = [from(json!({"id": "F1", "name": "site-plan-2.pdf", "taskId": "T1"}))];
    w.store.write(|tx| tx.apply_task_attachments(id, &file, asked)).unwrap();
    let hits = search(&w, "plan-2", true);
    assert!(matches!(hits[0].target, SearchTarget::Attachment(task, _) if task == id));
    assert_eq!(hits[0].title, "site-plan-2.pdf");
}

#[test]
fn signs_in_a_search_do_no_harm() {
    let w = with_titles(&["HD-1042 \"Oak\" 100%", "Plain"]);
    for text in ["hd-1042", "\"oak\"", "100%", "1042 oak"] {
        assert_eq!(search(&w, text, true).len(), 1, "{text}");
    }
    for text in ["*", "\"", "NEAR(", "title:", "-", "%", "_", "' OR 1=1 --"] {
        search(&w, text, true);
    }
}

#[test]
fn no_more_hits_than_asked() {
    let w = World::with_tasks(30);
    let ask = |limit, full_text| {
        let query = SearchQuery { text: "task".into(), limit, full_text };
        w.store.view().search(&query).unwrap().len()
    };
    assert_eq!([ask(0, true), ask(7, false), ask(7, true)], [0, 7, 7]);
}

#[test]
fn my_work_has_the_active_tasks_of_the_user_only() {
    let mut w = World::with_tasks(3);
    let (me, ben) = (w.person("Ada"), w.person("Ben"));
    w.edit(Edit::AddAssignee(w.id("T1"), me));
    w.edit(Edit::AddAssignee(w.id("T2"), ben));
    let mine = |w: &World| {
        let set = w.store.view().tasks(Scope::MyWork).unwrap();
        set.tasks.into_iter().map(|t| t.id).collect::<Vec<_>>()
    };
    assert_eq!(mine(&w), [w.id("T1")]);
    let (_, changes) = w.try_edit(Edit::SetStatus(w.id("T1"), w.status("Done"))).unwrap();
    assert!(mine(&w).is_empty());
    let patch = w.store.view().patch(Scope::MyWork, &changes.tasks.tasks).unwrap();
    assert_eq!((patch.present.len(), patch.absent), (0, vec![w.id("T1")]));
}

#[test]
fn a_subtask_shows_where_its_parent_is() {
    let mut w = World::with_tasks(1);
    let mut sub = task("T2", 10);
    (sub.parent_ids, sub.super_task_ids) = (Some(vec![]), Some(vec!["T1".into()]));
    w.fetch(&sub);
    let set = w.store.view().tasks(Scope::Folder(w.folder("YARD"))).unwrap();
    assert_eq!(set.tasks.len(), 2);
    assert!(w.show("T2").folders.is_empty());
    assert_eq!(search(&w, "T2", false)[0].location, "Home / Folder YARD");
}

#[test]
fn local_state_is_kept() {
    let mut w = World::new();
    w.store.write(|tx| tx.save_local("stars", "[1]")).unwrap();
    let (_, changes) = w.store.write(|tx| tx.save_local("stars", "[1,2]")).unwrap();
    assert!(changes.is_empty());
    let w = w.reopen();
    assert_eq!(w.store.view().load_local("stars").unwrap().as_deref(), Some("[1,2]"));
    assert_eq!(w.store.view().load_local("view/1").unwrap(), None);
}

#[test]
fn any_pasted_text_can_be_searched_for() {
    let mut w = World::with_tasks(1);
    let mut told = task("T2", 10);
    told.description = Some("Bring a long ladder".into());
    w.fetch(&told);
    let find = |text: &str| {
        let query = SearchQuery { text: text.into(), limit: 9, full_text: true };
        w.store.view().search(&query).unwrap().len()
    };
    assert_eq!(find("long\0ladder"), 1);
    assert_eq!(find("\0"), 0);
    assert_eq!(find(&"ladder ".repeat(2_000)), 1);
    assert_eq!(find(&"x-\" ".repeat(2_000)), 0);
}
