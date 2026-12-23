//! What others did that concerns the user is given out once.

use api::wire;
use jiff::SignedDuration;
use model::{Edit, NewTask, News, NewsKind};
use serde_json::json;
use store::Confirmed;

use crate::support::{World, at, comment, folder, folders, from, task};

const ADA: &str = r#"<a class="stream-user-id avatar" rel="ADA">@Ada Oak</a>"#;

/// Assigned to these people, and otherwise like [`task`].
fn assigned(id: &str, second: i64, to: &[&str]) -> wire::Task {
    wire::Task {
        responsible_ids: Some(to.iter().map(|id| (*id).into()).collect()),
        author_ids: Some(vec!["BEN".into()]),
        ..task(id, second)
    }
}

/// Assigned to Ada in the space AWAY.
fn away(id: &str, second: i64) -> wire::Task {
    wire::Task { parent_ids: Some(vec!["AWAY".into()]), ..assigned(id, second, &["ADA"]) }
}

impl World {
    /// T1 to T3 are there, T3 is Ada's, and the first sync has ended at second 100.
    fn watched() -> Self {
        let mut world = Self::with_tasks(2);
        world.fetch(&assigned("T3", 10, &["ADA"]));
        world.said(&comment("C1", "T1", &format!("{ADA} an old question"), 5));
        world.store.synced_at(at(100)).unwrap();
        assert_eq!(world.told(), []);
        world
    }

    fn said(&mut self, comment: &wire::Comment) {
        let asked = self.store.next_request();
        self.store.write(|tx| tx.apply_comments(std::slice::from_ref(comment), asked)).unwrap();
    }

    /// Short forms of what is given out: the task, and the text of a comment.
    fn told(&mut self) -> Vec<(String, Option<String>)> {
        let news = self.store.take_news().unwrap();
        news.into_iter()
            .map(|news| {
                let text = match news.what {
                    NewsKind::Assigned => None,
                    NewsKind::Mentioned { text, .. } => Some(text),
                };
                (news.task_title, text)
            })
            .collect()
    }

    #[track_caller]
    fn tells(&mut self, expected: &[&str]) {
        let told: Vec<String> = self.told().into_iter().map(|(title, _)| title).collect();
        assert_eq!(told, expected);
    }
}

#[test]
fn cap_notifications__once_and_not_on_the_first_sync() {
    let mut world = World::new();
    world.fetch(&assigned("T1", 10, &["ADA"]));
    world.said(&comment("C1", "T1", ADA, 20));
    // Assigned while the first sync is still running.
    world.fetch(&assigned("T2", 10, &[]));
    world.fetch(&assigned("T2", 20, &["ADA"]));
    assert_eq!(world.told(), []);
    world.store.synced_at(at(100)).unwrap();
    assert_eq!(world.told(), []);
    // A list that comes late, or the comments of a task that is opened for the first time.
    world.fetch(&assigned("T3", 30, &["ADA"]));
    world.said(&comment("C2", "T1", ADA, 30));
    assert_eq!(world.told(), []);
}

#[test]
fn cap_notifications__once_for_an_assignment_of_a_known_task() {
    let mut world = World::watched();
    world.fetch(&assigned("T1", 200, &["BEN", "ADA"]));
    let news = world.store.take_news().unwrap();
    let id = world.id("T1");
    let expected = News { task: id, task_title: "Task T1".to_owned(), what: NewsKind::Assigned };
    assert_eq!(news, [expected]);

    // The same page again, a later change, and everything anew after a restart.
    world.fetch(&assigned("T1", 200, &["BEN", "ADA"]));
    world.fetch(&assigned("T1", 300, &["ADA"]));
    let mut world = world.reopen();
    world.store.synced_at(at(400)).unwrap();
    for id in ["T1", "T3"] {
        world.fetch(&assigned(id, 500, &["ADA"]));
    }
    world.tells(&[]);
    // Taken away and given back is new again.
    world.fetch(&assigned("T1", 600, &[]));
    world.tells(&[]);
    world.fetch(&assigned("T1", 700, &["ADA"]));
    world.tells(&["Task T1"]);
    world.check();
}

#[test]
fn cap_notifications__once_for_a_new_task_of_the_user() {
    let mut world = World::watched();
    world.fetch(&assigned("T9", 200, &["ADA"]));
    world.fetch(&assigned("T8", 200, &["BEN"]));
    world.tells(&["Task T9"]);
    world.fetch(&assigned("T9", 210, &["ADA"]));
    world.tells(&[]);
}

#[test]
fn cap_notifications__once_for_a_comment_that_mentions_the_user() {
    let mut world = World::watched();
    let text =
        format!("<blockquote>Was it {ADA}?</blockquote>{ADA} is the <b>oak</b> &amp; elm in?");
    let said = comment("C2", "T1", &text, 200);
    world.said(&said);
    let news = world.store.take_news().unwrap();
    let what = NewsKind::Mentioned {
        by: Some(world.person("Ben")),
        text: "@Ada Oak is the oak & elm in?".into(),
    };
    assert_eq!(news, [News { task: world.id("T1"), task_title: "Task T1".to_owned(), what }]);

    world.said(&said);
    let (id, asked) = (world.id("T1"), world.store.next_request());
    world.store.write(|tx| tx.apply_task_comments(id, &[said], asked)).unwrap();
    let mut world = world.reopen();
    world.tells(&[]);
}

#[test]
fn cap_notifications__once_only_for_comments_that_mention_the_user() {
    let mut world = World::watched();
    world
        .store
        .write(|tx| {
            tx.apply_contacts(&[
                from(json!({"id": "CREW", "type": "Group", "memberIds": ["CAT", "ADA"]})),
                from(json!({"id": "CLUB", "type": "Group", "memberIds": ["CAT"]})),
            ])
        })
        .unwrap();
    let mention = |of: &str| format!(r#"<a class="stream-user-id avatar" rel="{of}">@x</a>"#);
    let said = [
        ("T1", "Ada, ADA, @Ada Oak: no mention".to_owned(), false),
        ("T1", mention("CAT"), false),
        ("T1", format!("<blockquote>{ADA}</blockquote> agreed"), false),
        ("T1", mention("CREW"), true),
        ("T1", mention("CLUB"), false),
        ("T1", mention("@assignees"), false),
        ("T3", mention("@assignees"), true),
        ("T3", mention("@followers"), false),
    ];
    for (number, (task, text, is_news)) in said.into_iter().enumerate() {
        world.said(&comment(&format!("D{number}"), task, &text, 200));
        assert_eq!(world.told().len(), usize::from(is_news), "{text} on {task}");
    }
    let followed =
        wire::Task { follower_ids: Some(vec!["ADA".into()]), ..assigned("T2", 200, &[]) };
    world.fetch(&followed);
    world.said(&comment("E1", "T2", &mention("@followers"), 210));
    world.tells(&["Task T2"]);
}

#[test]
fn cap_notifications__once_when_told_later() {
    let mut world = World::watched();
    world.fetch(&assigned("T1", 200, &["ADA"]));
    world.said(&comment("C2", "T2", ADA, 210));
    // The program ends before it could tell.
    let mut world = world.reopen();
    world.tells(&["Task T1", "Task T2"]);
    let mut world = world.reopen();
    world.tells(&[]);

    // What is no longer so when it could be told.
    world.fetch(&assigned("T2", 300, &["ADA"]));
    world.fetch(&assigned("T2", 310, &[]));
    world.said(&comment("C3", "T2", ADA, 320));
    let (id, asked) = (world.id("T2"), world.store.next_request());
    world.store.write(|tx| tx.apply_task_comments(id, &[], asked)).unwrap();
    world.fetch(&assigned("T9", 330, &["ADA"]));
    world.fetch(&wire::Task {
        scope: Some(wire::ItemScope::RbTask),
        ..assigned("T9", 340, &["ADA"])
    });
    world.tells(&[]);
}

#[test]
fn cap_notifications__once_nothing_of_a_failed_write_is_told() {
    let mut world = World::watched();
    let asked = world.store.next_request();
    let failed = world.store.write(|tx| {
        tx.apply_task(&assigned("T1", 200, &["ADA"]), asked)?;
        Err::<(), _>(store::StoreError::NotFound)
    });
    assert!(failed.is_err());
    world.tells(&[]);
    world.fetch(&assigned("T1", 200, &["ADA"]));
    world.tells(&["Task T1"]);
}

#[test]
fn cap_notifications__once_and_not_for_a_space_that_is_added_later() {
    let mut world = World::new();
    let (home, space) = (world.folder("HOME"), world.folder("AWAY"));
    world.store.write(|tx| tx.set_synced(&[home])).unwrap();
    world.store.synced_at(at(100)).unwrap();
    // The space is chosen, and its tasks come in while a sync of the others ends.
    world.store.write(|tx| tx.set_synced(&[home, space])).unwrap();
    world.fetch(&away("T1", 110));
    world.store.synced_at(at(1000)).unwrap();
    world.fetch(&away("T2", 120));
    world.fetch(&away("T3", 900));
    world.said(&comment("C1", "T3", ADA, 900));
    world.tells(&[]);
    // From then on it is like the others.
    world.fetch(&away("T4", 1100));
    world.said(&comment("C2", "T3", ADA, 1100));
    world.tells(&["Task T4", "Task T3"]);

    // Left out, and chosen again much later.
    world.store.write(|tx| tx.set_synced(&[home])).unwrap();
    for id in ["T1", "T2", "T3", "T4"] {
        let id = world.id(id);
        assert!(world.store.write(|tx| tx.remove_outside(id)).unwrap().0);
    }
    world.store.write(|tx| tx.set_synced(&[home, space])).unwrap();
    world.fetch(&away("T1", 2000));
    world.fetch(&away("T5", 2000));
    world.store.synced_at(at(3000)).unwrap();
    world.fetch(&away("T6", 2900));
    world.tells(&[]);
}

#[test]
fn cap_notifications__once_also_for_a_task_shared_without_its_space() {
    let mut world = World::watched();
    let shared = |id: &str, second| wire::Task {
        parent_ids: Some(Vec::new()),
        ..assigned(id, second, &["ADA"])
    };
    world.fetch(&shared("T8", 20));
    world.tells(&[]);
    world.fetch(&shared("T9", 200));
    world.tells(&["Task T9"]);
}

#[test]
fn cap_notifications__once_and_not_for_a_task_that_was_only_out_of_sight() {
    let mut world = World::watched();
    let id = world.id("T3");
    world.now = at(200);
    world.store.write(|tx| tx.report_missing(id, at(200))).unwrap();
    let later = at(200) + SignedDuration::from_mins(11);
    assert!(world.store.write(|tx| tx.report_missing(id, later)).unwrap().0);
    assert!(world.see(id).is_none());
    world.fetch(&assigned("T3", 1000, &["ADA"]));
    assert!(world.see(id).is_some());
    world.tells(&[]);
}

#[test]
fn cap_notifications__once_and_not_for_what_the_user_did_here() {
    let mut world = World::watched();
    let (ada, id) = (world.person("Ada"), world.id("T1"));
    // A list shows the effect before the answer comes.
    world.edit(Edit::AddAssignee(id, ada));
    let sent = world.only().id;
    world.send(sent);
    world.fetch(&assigned("T1", 200, &["ADA"]));
    world.confirm(sent, Confirmed::Task(&assigned("T1", 200, &["ADA"])));
    world.tells(&[]);

    // The answer does not name the people, and only a later list does.
    let id = world.id("T2");
    world.edit(Edit::AddAssignee(id, ada));
    world.push_task(&wire::Task { responsible_ids: None, ..task("T2", 200) });
    world.fetch(&assigned("T2", 210, &["ADA"]));
    world.tells(&[]);

    // A new task of their own, with an answer that says little.
    let folder = world.folder("YARD");
    let new = NewTask {
        title: "Mine".to_owned(),
        folder: Some(folder),
        parent: None,
        status: None,
        schedule: model::Schedule::UNSCHEDULED,
        assignees: vec![ada],
        importance: model::Importance::Normal,
        description: String::new(),
        place: None,
    };
    world.edit(Edit::CreateTask(new));
    world.push_task(&wire::Task { author_ids: None, ..assigned("T9", 220, &["ADA"]) });
    world.fetch(&assigned("T9", 230, &["ADA"]));
    world.tells(&[]);

    // A comment that mentions its own author.
    let id = world.id("T1");
    world.edit(Edit::AddComment { task: id, markup: ADA.to_owned(), reply_to: None });
    let sent = world.only().id;
    world.send(sent);
    let mut said = comment("C9", "T1", ADA, 240);
    said.author_id = None;
    world.confirm(sent, Confirmed::Comment(&said));
    world.said(&said);
    world.tells(&[]);
    world.check();
}

/// As far as Wrike tells who did it: the author of a comment, and of a task that is new.
#[test]
fn cap_notifications__once_and_not_for_what_the_user_did_in_wrike() {
    let mut world = World::watched();
    let own = wire::Task { author_ids: Some(vec!["ADA".into()]), ..assigned("T9", 200, &["ADA"]) };
    world.fetch(&own);
    let mut said = comment("C2", "T1", ADA, 210);
    said.author_id = Some("ADA".into());
    world.said(&said);
    world.tells(&[]);
}

/// Our own write must not hide what somebody else did at the same time.
#[test]
fn cap_notifications__once_for_an_assignment_seen_in_the_answer_to_an_edit() {
    let mut world = World::watched();
    world.rename("T1", "Oak");
    world.push_task(&wire::Task { title: Some("Oak".into()), ..assigned("T1", 200, &["ADA"]) });
    world.tells(&["Oak"]);
}

#[test]
fn news_of_another_account_is_forgotten() {
    let mut world = World::watched();
    world.fetch(&assigned("T1", 200, &["ADA"]));
    world.store.write(|tx| tx.apply_contacts(&[from(json!({"id": "BEN", "me": true}))])).unwrap();
    world.fetch(&assigned("T2", 210, &["BEN"]));
    world.tells(&[]);
    world.store.synced_at(at(300)).unwrap();
    world.fetch(&assigned("T1", 400, &["ADA", "BEN"]));
    world.fetch(&assigned("T2", 400, &["BEN"]));
    world.tells(&["Task T1"]);
}

/// A folder that moves takes its tasks along; they were known before.
#[test]
fn moving_folders_is_no_news() {
    let mut world = World::watched();
    let mut all = folders();
    all[0] = folder("HOME", &["ROOT"], &["ATTIC"]);
    all[1] = folder("YARD", &["AWAY"], &["SHED"]);
    all[4] = folder("AWAY", &["ROOT"], &["YARD"]);
    let asked = world.store.next_request();
    world.store.write(|tx| tx.apply_folders(&all, true, asked)).unwrap();
    world.tells(&[]);
}
