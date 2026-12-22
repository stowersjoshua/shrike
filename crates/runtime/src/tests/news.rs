//! From what somebody does in Wrike to what the user is told, over HTTP.
#![expect(non_snake_case, reason = "capability tests are named cap_<capability>__<criterion>")]

use std::cell::RefCell;

use api::request::{CommentTarget, CommentText, TaskChange};
use api::{Id, Request};
use model::{Backend, News, NewsKind};

use super::{Bench, eventually, until, wait};
use crate::LocalBackend;

impl Bench {
    fn assign(&self, task: &Id) {
        let change =
            TaskChange { add_responsibles: vec![self.ids.me.clone()], ..TaskChange::default() };
        let request = Request::UpdateTask { id: task.clone(), change };
        self.sim().outside().request(&request).unwrap();
    }

    fn mention(&self, task: &Id, words: &str) {
        let me = &self.ids.me;
        let text = format!(r#"<a class="stream-user-id avatar" rel="{me}">@Robin</a> {words}"#);
        let request = Request::CreateComment {
            on: CommentTarget::Task(task.clone()),
            comment: CommentText { text, plain_text: None },
        };
        self.sim().outside().request(&request).unwrap();
    }

    /// Waits until everything that happened so far has arrived for certain.
    fn rounds(&self, backend: &LocalBackend) {
        for _ in 0..2 {
            let before = backend.sync_status().last_success;
            backend.sync_now();
            eventually("another round", || backend.sync_status().last_success > before);
        }
    }
}

fn take(backend: &LocalBackend) -> Vec<News> {
    wait(backend.take_news()).unwrap()
}

#[test]
fn cap_notifications__once_from_wrike_to_the_backend() {
    let bench = Bench::new();
    // Before the first sync, however lately.
    bench.assign(&bench.ids.oar_rack);
    bench.mention(&bench.ids.oar_rack, "look");
    let (accounts, backend) = bench.synced();
    bench.rounds(&backend);
    assert_eq!(take(&backend), []);

    bench.assign(&bench.ids.sand);
    bench.mention(&bench.ids.beans, "is it &lt;dry&gt;?");
    backend.sync_now();
    let told = RefCell::new(Vec::new());
    until(&backend, "both arrived", || {
        told.borrow_mut().extend(take(&backend));
        told.borrow().len() >= 2
    });
    bench.rounds(&backend);
    told.borrow_mut().extend(take(&backend));
    let mut told = told.into_inner();
    told.sort_by(|a, b| a.task_title.cmp(&b.task_title));
    let [beans, sand] = &told[..] else { panic!("two things happened: {told:?}") };
    assert_eq!((sand.task_title.as_str(), &sand.what), ("Sand the hull", &NewsKind::Assigned));
    assert_eq!(beans.task_title, "Plant beans");
    let NewsKind::Mentioned { by, text } = &beans.what else { panic!("{beans:?}") };
    assert_eq!(text, "@Robin is it <dry>?");
    let catalog = backend.catalog();
    let by = by.and_then(|by| catalog.contacts.get(&by)).unwrap();
    assert_eq!(by.name, "Kim Marsh");

    // While the program is not running, and then only once.
    wait(accounts.close()).unwrap();
    drop((accounts, backend));
    bench.assign(&bench.ids.beans);
    let (_accounts, backend) = bench.synced();
    bench.rounds(&backend);
    let told = take(&backend);
    assert_eq!(
        told.iter().map(|news| news.task_title.as_str()).collect::<Vec<_>>(),
        ["Plant beans"]
    );
    assert_eq!(take(&backend), []);
}
