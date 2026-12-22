//! The data set keeps the promises made in `demo::known`.

use std::collections::{HashMap, HashSet};
use std::time::Instant;

use demo::known::{fields, folders, people, statuses, tasks};
use demo::{Clock, DataSet, Record};
use jiff::ToSpan;
use jiff::civil::{Date, date};
use model::{
    ApprovalStatus, FieldKind, FieldValue, FolderKind, Importance, LinkKind, Problem, Schedule,
    StatusGroup, TaskId,
};

fn data() -> DataSet {
    DataSet::new(&Clock::fixed())
}

fn record(data: &DataSet, id: TaskId) -> &Record {
    data.record(id).unwrap_or_else(|| panic!("{id:?} is missing"))
}

const TODAY: Date = date(2027, 1, 18);

#[test]
fn is_the_same_every_time() {
    assert_eq!(data(), data());
    let clock = Clock::fixed();
    assert_eq!(DataSet::with_generated(&clock, 500), DataSet::with_generated(&clock, 500));
}

#[test]
fn harbor_drone_matches_the_mockups() {
    let data = data();
    let rows: Vec<&Record> = (101..=120).map(|id| record(&data, TaskId(id))).collect();
    assert_eq!(rows[0].task.title, "Airframe");
    assert_eq!(rows[19].task.title, "Insurance certificate");

    let drift = record(&data, tasks::SHORELINE_DRIFT);
    assert_eq!(drift.task.title, "Shoreline drift model");
    assert_eq!(drift.task.status, statuses::IN_REVIEW);
    assert_eq!(drift.task.assignees, [people::RAVI]);
    assert_eq!(drift.task.schedule.span(), Some((date(2027, 1, 14), date(2027, 1, 28))));
    assert_eq!(drift.task.schedule.duration(), Some(11 * 480));
    assert_eq!(drift.comments.len(), 3);
    assert!(drift.description.contains("checkbox"));

    let review = record(&data, tasks::PILOT_REVIEW);
    assert!(review.task.schedule.is_milestone());
    assert_eq!(review.task.schedule.due(), Some(date(2027, 2, 19)));

    let direct = |folder| data.records.iter().filter(move |r| r.task.folders.contains(&folder));
    assert_eq!(direct(folders::HARBOR_DRONE).count(), 6);
}

#[test]
fn references_resolve_except_where_the_case_is_a_missing_one() {
    let data = data();
    let catalog = &data.catalog;
    let ids: HashSet<TaskId> = data.records.iter().map(|r| r.task.id).collect();
    assert_eq!(ids.len(), data.records.len());
    for Record { task, .. } in &data.records {
        let known_status = catalog.statuses.contains_key(&task.status);
        assert_eq!(known_status, task.id != tasks::UNKNOWN_STATUS, "{task:?}");
        assert!(task.assignees.iter().all(|who| catalog.contacts.contains_key(who)));
        assert!(task.folders.iter().all(|folder| catalog.folders.contains_key(folder)));
        assert!(task.parents.iter().all(|parent| ids.contains(parent)));
        assert!(task.fields.keys().all(|field| catalog.fields.contains_key(field)));
        assert!(!task.folders.is_empty() || !task.parents.is_empty(), "{task:?} is nowhere");
        assert!(task.created <= task.updated, "{task:?}");
        let done =
            catalog.statuses.get(&task.status).is_some_and(|s| s.group == StatusGroup::Completed);
        assert_eq!(done, task.completed.is_some(), "{task:?}");
    }
    for link in &data.links {
        assert!(ids.contains(&link.predecessor) && ids.contains(&link.successor), "{link:?}");
        assert_ne!(link.predecessor, link.successor);
    }
    let ranks: HashSet<&str> = data.records.iter().map(|r| r.task.rank.as_str()).collect();
    assert_eq!(ranks.len(), data.records.len());
    assert!(ranks.iter().all(|rank| rank.len() == 24));
}

#[test]
fn catalog_has_the_awkward_cases() {
    let data = data();
    let catalog = &data.catalog;
    let folder = |id| &catalog.folders[&id];

    assert_eq!(folder(folders::SENSORS_BACKLOG).parents.len(), 2);
    assert!(folder(folders::SHARED_TOOLING).children.contains(&folders::RELEASE_ENGINEERING));
    assert!(folder(folders::RELEASE_ENGINEERING).children.contains(&folders::SHARED_TOOLING));
    assert!(folder(folders::EMPTY).children.is_empty());
    assert!(!data.records.iter().any(|r| r.task.folders.contains(&folders::EMPTY)));
    assert!(folder(folders::LONG_TITLE).title.chars().count() > 80);
    for (id, folder) in &catalog.folders {
        for child in &folder.children {
            assert!(catalog.folders[child].parents.contains(id));
        }
    }
    assert!(
        catalog.folders.values().any(|f| matches!(f.kind, FolderKind::Project { end: None, .. }))
    );

    let hidden: Vec<_> = catalog.statuses.values().filter(|status| status.hidden).collect();
    assert_eq!(hidden.len(), 2);
    let groups: HashSet<StatusGroup> = catalog.statuses.values().map(|s| s.group).collect();
    assert_eq!(groups.len(), 4);

    let kinds: HashSet<_> =
        catalog.fields.values().map(|field| std::mem::discriminant(&field.kind)).collect();
    assert_eq!(kinds.len(), 11, "one field of every kind");
    assert!(catalog.fields.values().any(|f| f.read_only && f.kind == FieldKind::Text));

    assert!(!catalog.contacts[&people::FORMER].active);
    assert!(catalog.contacts[&people::CREW_GROUP].is_group);
    assert_eq!(catalog.me, Some(people::RAVI));
    assert!(catalog.calendar.holidays.is_sorted());
}

#[test]
fn tasks_have_the_awkward_cases() {
    let data = data();
    let get = |id| record(&data, id);
    let title = |id| get(id).task.title.as_str();
    let status = |id| get(id).task.status;

    assert!(title(tasks::LONG_TITLE).chars().count() > 400);
    assert!(title(tasks::UNBREAKABLE_TITLE).len() > 60);
    assert!(!title(tasks::UNBREAKABLE_TITLE).contains(' '));
    assert!(title(tasks::MARKUP_IN_TITLE).contains("<b>"));
    assert!(title(tasks::MARKUP_IN_TITLE).contains('&'));
    assert!(title(tasks::RIGHT_TO_LEFT_TITLE).starts_with('ا'));
    assert!(title(tasks::MIXED_DIRECTION_TITLE).contains("Harbour Office"));
    assert!(title(tasks::EMOJI_TITLE).contains("👩🏽‍🔧"));
    assert!(!title(tasks::CJK_TITLE).contains(' '));

    assert_eq!(get(tasks::THIRTY_ASSIGNEES).task.assignees.len(), 30);
    assert_eq!(get(tasks::THREE_FOLDERS).task.folders.len(), 3);
    assert_eq!(get(tasks::TWO_PARENTS).task.parents.len(), 2);
    let deepest = get(tasks::DEPTH_FILTER).task.parents[0];
    assert_eq!(get(deepest).task.parents, [tasks::NAVIGATION]);

    let bare = get(tasks::BARE);
    assert!(bare.task.assignees.is_empty() && bare.description.is_empty());
    assert_eq!(bare.task.schedule, Schedule::UNSCHEDULED);
    let estimate = &get(tasks::ESTIMATE_ONLY).task.schedule;
    assert!(estimate.span().is_none() && estimate.duration().is_some());

    let statuses_by = &data.catalog.statuses;
    assert!(statuses_by[&status(tasks::HIDDEN_STATUS)].hidden);
    assert_ne!(statuses_by[&status(tasks::FOREIGN_STATUS)].workflow, statuses::ENGINEERING);

    assert_eq!(get(tasks::OVERDUE).task.schedule.due(), Some(TODAY - 14.days()));
    assert_eq!(get(tasks::DUE_TODAY).task.schedule.due(), Some(TODAY));
    for id in [tasks::OVERDUE, tasks::DUE_TODAY] {
        assert_eq!(get(id).task.assignees, [people::RAVI]);
    }
    assert!(get(tasks::RECURRING).task.recurring);
    let Schedule::Planned { work_on_weekends, duration, .. } =
        get(tasks::WEEKEND_WORK).task.schedule
    else {
        panic!("not planned");
    };
    assert!(work_on_weekends);
    assert_eq!(duration, 5 * 480);
    assert!(!get(tasks::DETAIL_NOT_LOADED).loaded);

    let importances: HashSet<Importance> = data.records.iter().map(|r| r.task.importance).collect();
    assert_eq!(importances.len(), 3);
}

#[test]
fn details_have_the_awkward_cases() {
    let data = data();
    let every = &record(&data, tasks::EVERY_FIELD).task.fields;
    assert_eq!(every.len(), data.catalog.fields.len());

    let odd = &record(&data, tasks::ODD_FIELD_VALUES).task.fields;
    let FieldKind::Dropdown { options, .. } = &data.catalog.fields[&fields::SUBSYSTEM].kind else {
        panic!("not a dropdown");
    };
    let FieldValue::Choice(value) = &odd[&fields::SUBSYSTEM] else { panic!("not a choice") };
    assert!(options.iter().all(|option| option.value != *value));
    assert!(matches!(odd[&fields::MASS], FieldValue::Raw(_)));

    let rich = &record(&data, tasks::RICH_DESCRIPTION).description;
    for tag in [
        "br", "li", "ul", "ol", "a", "label", "input", "b", "strong", "i", "em", "s", "span", "p",
        "h2", "h3", "table", "tr", "td", "img",
    ] {
        let found = rich.contains(&format!("<{tag}>")) || rich.contains(&format!("<{tag} "));
        assert!(found, "<{tag}> is missing");
    }

    let talk = &record(&data, tasks::LONG_DISCUSSION).comments;
    assert!(talk.is_sorted_by_key(|comment| comment.created));
    assert!(talk.iter().any(|comment| comment.reply_to.is_some()));
    assert!(talk.iter().any(|comment| comment.edited));
    assert!(talk.iter().any(|comment| comment.author.is_none()));
    assert!(
        talk.iter()
            .any(|comment| comment.markup.contains(&demo::mention(people::RAVI, "Ravi Venn")))
    );

    let files = record(&data, tasks::MANY_ATTACHMENTS);
    assert_eq!(files.task.attachment_count, 9);
    assert!(files.attachments.iter().any(|file| file.size.is_none()));
    assert!(files.attachments.iter().any(|file| file.version > 1));

    let approvals = &record(&data, tasks::EVERY_APPROVAL).approvals;
    let states: HashSet<ApprovalStatus> = approvals.iter().map(|a| a.status).collect();
    assert_eq!(states.len(), 5);

    let kinds: HashSet<LinkKind> = data.links.iter().map(|link| link.kind).collect();
    assert_eq!(kinds.len(), 4);
    assert!(data.links.iter().any(|link| link.lag > 0));
    assert!(data.links.iter().any(|link| link.lag < 0));

    let problems: HashSet<_> =
        data.seeds.iter().filter_map(|s| s.problem.as_ref()).map(std::mem::discriminant).collect();
    assert_eq!(problems.len(), 4);
    assert!(data.seeds.iter().any(|seed| matches!(seed.problem, Some(Problem::MaybeSent))));
    assert_eq!(data.seeds.iter().filter(|seed| seed.problem.is_none()).count(), 2);
}

#[test]
fn the_plan_moves_with_the_clock_by_whole_weeks() {
    // Every day of one week, early in the morning in a zone far from UTC.
    for day in 0..7 {
        let now = (date(2028, 5, 1) + day.days()).at(6, 30, 0, 0).in_tz("Asia/Tokyo").unwrap();
        let clock = Clock::from_fn(move || now.clone());
        let moved = DataSet::new(&clock);
        let schedule = record(&moved, tasks::SHORELINE_DRIFT).task.schedule;
        assert_eq!(schedule.span(), Some((date(2028, 4, 27), date(2028, 5, 11))));
        let now = clock.now().timestamp();
        for record in &moved.records {
            assert!(record.task.updated <= now);
            assert!(record.comments.iter().all(|comment| comment.created <= now));
        }
    }
}

#[test]
fn generated_tasks_are_plausible_and_quick_to_make() {
    let start = Instant::now();
    let data = DataSet::with_generated(&Clock::fixed(), 5_000);
    assert!(start.elapsed().as_secs() < 5);
    let made: Vec<&Record> = data.records.iter().filter(|r| r.task.id.0 >= 100_000).collect();
    assert_eq!(made.len(), 5_000);
    let mut statuses: HashMap<_, usize> = HashMap::new();
    for record in &made {
        *statuses.entry(record.task.status).or_default() += 1;
    }
    assert!(statuses.len() >= 6, "{statuses:?}");
    assert!(data.links.len() > 1_000);
    let days = made.iter().filter_map(|r| r.task.schedule.span());
    let (first, last) = days.fold((TODAY, TODAY), |(a, b), (c, d)| (a.min(c), b.max(d)));
    assert!(last.duration_since(first).as_hours() / 24 > 900);
}

#[test]
fn only_the_mockups_plan_on_days_off() {
    let data = data();
    for Record { task, .. } in &data.records {
        let weekends = matches!(task.schedule, Schedule::Planned { work_on_weekends: true, .. });
        let days = data.catalog.calendar.days(weekends);
        let Some((first, last)) = task.schedule.span() else { continue };
        let fine = days.is_working(first) && days.is_working(last);
        assert_eq!(fine, !(114..=116).contains(&task.id.0), "{task:?}");
        if !task.schedule.is_milestone() {
            assert_eq!(task.schedule.duration(), Some(days.count(first, last) * 480));
        }
    }
}
