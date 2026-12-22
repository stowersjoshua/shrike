//! Times the view logic on 20,000 tasks. Run by hand, in release mode:
//!
//! `./dev/run cargo test --release -p model --test speed -- --ignored --nocapture`

#[expect(dead_code, reason = "uses only a part of the shared test data")]
mod common;

use std::hint::black_box;
use std::time::{Duration, Instant};

use common::*;
use model::query;
use model::search::{Candidate, rank};
use model::{Condition, ContactId, DateRange, Filter, Property, Sort, Test, ViewSettings};

const RUNS: usize = 51;

#[expect(clippy::print_stdout, reason = "the timings are the point of this test")]
fn time(name: &str, mut work: impl FnMut()) -> Duration {
    let mut times: Vec<Duration> = (0..RUNS)
        .map(|_| {
            let start = Instant::now();
            work();
            start.elapsed()
        })
        .collect();
    times.sort_unstable();
    let (median, worst) = (times[RUNS / 2], times[RUNS - 1]);
    println!("{name:<34} median {median:>10.2?}   worst {worst:>10.2?}");
    median
}

#[test]
#[ignore = "only meaningful in release mode on a quiet machine"]
fn views_of_20_000_tasks_fit_in_a_frame() {
    let catalog = catalog();
    let cx = context(&catalog);
    let tasks = tasks(20_000, 42);
    let all: Vec<usize> = (0..tasks.len()).collect();
    let mut slowest = Duration::ZERO;
    let mut time = |name: &str, work: &mut dyn FnMut()| slowest = slowest.max(time(name, work));

    let is = |test| Condition { negate: false, test };
    let filter = Filter {
        text: "sonar 1".to_owned(),
        conditions: vec![
            is(Test::AssignedTo(vec![ME, ContactId(2)])),
            is(Test::DateWithin { property: Property::Due, range: DateRange::NextDays(60) }),
        ],
    };
    time("filter: text", &mut || {
        let filter = Filter { text: "sonar 1".to_owned(), ..Filter::default() };
        black_box(query::filter(&tasks, &filter, &cx));
    });
    time("filter: text, person and date", &mut || {
        black_box(query::filter(&tasks, &filter, &cx));
    });
    let properties = [
        ("title", Property::Title),
        ("status", Property::Status),
        ("assignees", Property::Assignees),
        ("due", Property::Due),
        ("number field", Property::Field(COST)),
        ("dropdown field", Property::Field(TEAM)),
    ];
    time("sort: manual", &mut || {
        query::sort(&tasks, &mut all.clone(), Sort::Manual, &cx);
    });
    for (name, property) in properties {
        let sort = Sort::By { property, descending: false };
        time(&format!("sort: {name}"), &mut || {
            query::sort(&tasks, &mut all.clone(), sort, &cx);
        });
        time(&format!("group: {name}"), &mut || {
            black_box(query::group(&tasks, &all, property, &cx));
        });
    }
    let settings = ViewSettings {
        sort: Sort::By { property: Property::Title, descending: false },
        group: Some(Property::Assignees),
        show_completed: true,
        ..ViewSettings::default()
    };
    time("whole table, nothing hidden", &mut || {
        black_box(query::table(&tasks, &settings, &cx));
    });
    time("whole table, filtered", &mut || {
        let settings = ViewSettings { filter: filter.clone(), ..settings.clone() };
        black_box(query::table(&tasks, &settings, &cx));
    });
    time("whole board", &mut || {
        let settings = ViewSettings { group: None, ..settings.clone() };
        black_box(query::board(&tasks, &settings, None, &cx));
    });
    time("my work", &mut || {
        black_box(query::my_work(&tasks, &Filter::default(), &cx));
    });
    for text in ["s", "sonar 12", "hdr", ""] {
        time(&format!("palette: \"{text}\""), &mut || {
            let titles = tasks.iter().map(|task| Candidate { title: &task.title, recent: None });
            black_box(rank(text, titles, 50));
        });
    }
    assert!(slowest < Duration::from_millis(16), "slower than one frame at 60 Hz: {slowest:?}");
}
