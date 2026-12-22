//! Times the store on 20,000 tasks, on the disk that holds the build directory. By hand:
//!
//! `./dev/run cargo test --release -p store --test it speed -- --ignored --nocapture`

use std::hint::black_box;
use std::time::{Duration, Instant};

use crate::support::{World, at, comment, day, folder, folders, from, link, planned, task};
use api::{Id, wire};
use model::{Edit, EditBatch, Scope, SearchQuery};
use serde_json::json;
use store::Store;

const TASKS: usize = 20_000;
/// In each of the four spaces.
const FOLDERS: usize = 125;
/// So many of them are directly in the space. The others are below those, up to four levels deep.
const TOP: usize = 25;

const WORDS: [&str; 24] = [
    "oak", "elm", "timber", "delivery", "roof", "beam", "paint", "sonar", "harbor", "drone",
    "crane", "bolt", "review", "order", "survey", "plan", "measure", "frame", "cable", "window",
    "report", "north", "budget", "sensor",
];

/// Repeatable numbers without any order to them.
struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut x = self.0;
        x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        usize::try_from((x ^ (x >> 31)) % sides as u64).unwrap()
    }

    fn text(&mut self, words: usize) -> String {
        (0..words).map(|_| WORDS[self.roll(WORDS.len())]).collect::<Vec<_>>().join(" ")
    }
}

/// Four spaces of 5,000 tasks with 125 folders each. Every fifth task is a subtask.
fn invent(dice: &mut Dice, n: usize, second: i64) -> wire::Task {
    let space = n % 4;
    let mut out = task(&format!("T{n}"), second);
    out.title = Some(format!("{} {n}", dice.text(4)));
    out.description = Some(format!("<p>{}</p><p>{}</p>", dice.text(30), dice.text(30)));
    out.custom_status_id = Some(["NEW", "BUSY", "DONE"][dice.roll(3)].into());
    out.priority = Some(format!("{:08}", dice.roll(90_000_000)));
    if n % 5 == 4 {
        // In the same space, and not a subtask itself.
        out.parent_ids = Some(vec![]);
        out.super_task_ids = Some(vec![format!("T{}", n - 4).as_str().into()]);
    } else {
        out.parent_ids =
            Some(vec![format!("F{}", space * FOLDERS + dice.roll(FOLDERS)).as_str().into()]);
    }
    let (start, length) = (dice.roll(20), dice.roll(6));
    let date = |n: usize| day(3, i8::try_from(n + 1).unwrap());
    out.dates = Some(planned(date(start), date(start + length)));
    out.responsible_ids = Some(vec![["ADA", "BEN", "CAT"][dice.roll(3)].into()]);
    out.dependency_ids = None;
    let field =
        |id: &str, value: String| wire::CustomFieldValue { id: id.into(), value: Some(value) };
    out.custom_fields = Some(vec![
        field("SIZE", dice.roll(500).to_string()),
        field("NOTE", dice.text(3)),
        field("WOOD", "[\"Oak\"]".into()),
    ]);
    out
}

/// The folders below one that is the `n`th of its space, or below the space itself.
fn below(space: usize, n: Option<usize>) -> Vec<String> {
    let places = match n {
        None => 0..TOP,
        Some(n) => (TOP + n * 4).min(FOLDERS)..(TOP + n * 4 + 4).min(FOLDERS),
    };
    places.map(|n| format!("F{}", space * FOLDERS + n)).collect()
}

fn fill(store: &mut Store) {
    let mut all = folders();
    all[0].child_ids.as_mut().unwrap().extend(below(0, None).into_iter().map(Id::from));
    let mut spaces = vec![from(json!({"id": "HOME", "title": "Home"}))];
    let children = |ids: &[String], id: &str, parent: &str| {
        folder(id, &[parent], &ids.iter().map(String::as_str).collect::<Vec<_>>())
    };
    for space in 0..4 {
        let id = if space == 0 { "HOME".to_owned() } else { format!("S{space}") };
        if space > 0 {
            all.push(children(&below(space, None), &id, "ROOT"));
            spaces.push(from(json!({"id": id, "title": format!("Space {space}")})));
        }
        for n in 0..FOLDERS {
            let parent = match n.checked_sub(TOP) {
                None => id.clone(),
                Some(rest) => format!("F{}", space * FOLDERS + rest / 4),
            };
            let own = format!("F{}", space * FOLDERS + n);
            all.push(children(&below(space, Some(n)), &own, &parent));
        }
    }
    let asked = store.next_request();
    store
        .write(|tx| {
            tx.apply_spaces(&spaces)?;
            tx.apply_folders(&all, true, asked)
        })
        .unwrap();
    let mut dice = Dice(42);
    let tasks: Vec<wire::Task> = (0..TASKS).map(|n| invent(&mut dice, n, 10)).collect();
    for page in tasks.chunks(1_000) {
        let asked = store.next_request();
        store
            .write(|tx| page.iter().try_for_each(|t| tx.apply_task(t, asked).map(|_| ())))
            .unwrap();
    }
    let links: Vec<_> = (0..TASKS / 5)
        .map(|n| link(&format!("L{n}"), &format!("T{}", n * 4), &format!("T{}", n * 4 + 4)))
        .collect();
    let comments: Vec<_> = (0..TASKS)
        .map(|n| {
            let task = format!("T{}", dice.roll(TASKS));
            comment(&format!("C{n}"), &task, &dice.text(15), i64::try_from(n).unwrap())
        })
        .collect();
    let asked = store.next_request();
    store
        .write(|tx| {
            tx.apply_links(&links, asked)?;
            tx.apply_comments(&comments, asked)
        })
        .unwrap();
}

fn time(name: &str, target: Option<u64>, runs: usize, mut work: impl FnMut(usize)) -> bool {
    let mut times: Vec<Duration> = (0..runs)
        .map(|run| {
            let start = Instant::now();
            work(run);
            start.elapsed()
        })
        .collect();
    times.sort_unstable();
    let (median, worst) = (times[runs / 2], times[runs - 1]);
    let limit = target.map(Duration::from_millis);
    let wanted = limit.map(|t| format!("target {t:?}")).unwrap_or_default();
    println!("{name:<44} median {median:>9.2?}   worst {worst:>9.2?}   {wanted}");
    limit.is_none_or(|limit| median < limit)
}

#[test]
#[ignore = "only meaningful in release mode on a quiet machine"]
fn twenty_thousand_tasks_answer_at_once() {
    let mut w = World::new_in(env!("CARGO_TARGET_TMPDIR"));
    let start = Instant::now();
    fill(&mut w.store);
    println!("taking in {TASKS} tasks and as many comments: {:.2?}", start.elapsed());
    let size = std::fs::metadata(w.dir.path().join("account/wrike.sqlite")).unwrap().len();
    println!("database: {} MB", size / 1_000_000);
    let reader = w.store.reader().unwrap();
    let space = Scope::Folder(w.folder("S1"));
    assert_eq!(reader.tasks(space).unwrap().tasks.len(), TASKS / 4);

    let counts = reader.folder_counts().unwrap();
    assert!(counts.len() > 4 * FOLDERS, "{} folders have open tasks", counts.len());

    let mut good = true;
    let mut time = |name: &str, target, runs, work: &mut dyn FnMut(usize)| {
        good &= time(name, target, runs, work);
    };
    time("folder of 5,000 tasks", Some(25), 51, &mut |_| {
        black_box(reader.tasks(space).unwrap());
    });
    time("open tasks of every folder", Some(5), 51, &mut |_| {
        black_box(reader.folder_counts().unwrap());
    });
    time("my work", None, 51, &mut |_| {
        black_box(reader.tasks(Scope::MyWork).unwrap());
    });
    let ids: Vec<_> = (0..200).map(|n| w.id(&format!("T{}", n * 4 + 1))).collect();
    time("patch of one task", Some(1), 200, &mut |n| {
        black_box(reader.patch(space, &ids[n..=n]).unwrap());
    });
    time("detail of one task", None, 200, &mut |n| {
        black_box(reader.detail(ids[n]).unwrap());
    });
    for text in ["o", "timber", "sonar 12", "hdr", "nothing like it"] {
        for full_text in [false, true] {
            let query = SearchQuery { text: text.into(), limit: 50, full_text };
            let kind = if full_text { "everything" } else { "titles" };
            let target = (!full_text).then_some(20);
            time(&format!("search {kind}: \"{text}\""), target, 51, &mut |_| {
                black_box(reader.search(&query).unwrap());
            });
        }
    }
    time("edit of a title, stored", None, 100, &mut |n| {
        let edit = Edit::SetTitle(ids[n], format!("New {n}"));
        let batch = EditBatch::one("Rename", edit);
        black_box(w.store.submit(&batch, at(2_000 + i64::try_from(n).unwrap())).unwrap());
    });
    time("undo of it, stored", None, 100, &mut |n| {
        let token = model::UndoToken(i64::try_from(100 - n).unwrap());
        black_box(w.store.undo(token, at(3_000)).unwrap());
    });
    let mut dice = Dice(7);
    let pages: Vec<Vec<wire::Task>> = (0..15)
        .map(|page| {
            let second = 100 + i64::try_from(page).unwrap();
            (0..1_000).map(|n| invent(&mut dice, page * 1_000 + n, second)).collect()
        })
        .collect();
    time("page of 1,000 tasks that changed everywhere", Some(150), 15, &mut |n| {
        let asked = w.store.next_request();
        let page = &pages[n];
        let write =
            w.store.write(|tx| page.iter().try_for_each(|t| tx.apply_task(t, asked).map(|_| ())));
        assert_eq!(write.unwrap().1.tasks.tasks.len(), 1_000);
    });
    time("the same page again", None, 15, &mut |n| {
        let asked = w.store.next_request();
        let page = &pages[n];
        w.store
            .write(|tx| page.iter().try_for_each(|t| tx.apply_task(t, asked).map(|_| ())))
            .unwrap();
    });
    let start = Instant::now();
    assert_eq!(w.store.verify().unwrap(), Vec::<String>::new());
    println!("computing everything anew and comparing: {:.2?}", start.elapsed());
    assert!(good, "a target was missed");
}
