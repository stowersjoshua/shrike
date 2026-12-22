//! Checks of [`Backend::take_news`].

use std::sync::Arc;

use super::{Probe, ok, wait};
use crate::{Backend, Edit, NewTask};

/// The user knows what they did. What others do cannot be checked here, because a backend has no
/// way to act as somebody else.
pub fn what_the_user_does_is_no_news(backend: Arc<dyn Backend>) {
    let probe = Probe::new(backend);
    let Some(me) = probe.me() else { panic!("the backend needs a signed-in user") };
    // What others did before the check does not matter.
    ok(wait(probe.backend.take_news()), "take_news");

    let catalog = probe.backend.catalog();
    let key = &catalog.contacts[&me].mention_key;
    let markup = format!(r#"<a class="stream-user-id avatar" rel="{key}">@Me</a> remember"#);
    let id = probe.create(probe.new_task("Taken"));
    let mine = NewTask { assignees: vec![me], ..probe.new_task("Made for myself") };
    probe.submit(vec![
        Edit::AddAssignee(id, me),
        Edit::AddComment { task: id, markup, reply_to: None },
        Edit::CreateTask(mine),
    ]);
    let news = ok(wait(probe.backend.take_news()), "take_news");
    assert!(news.iter().all(|news| news.task != id), "the user did this: {news:?}");
    assert!(news.iter().all(|news| news.task_title != "Made for myself"), "{news:?}");
}
