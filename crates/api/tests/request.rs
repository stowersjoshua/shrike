//! The JSON inside parameters, exactly as Wrike expects it.

#![expect(clippy::unwrap_used, reason = "a failed unwrap is a failed test")]

use api::request::{
    CustomFieldChange, Dates, FolderQuery, MetadataChange, MetadataFilter, TaskListField,
};
use api::{DateOrTime, Id, InstantRange, LocalRange};
use jiff::civil::date;
use serde::Serialize;

fn json(value: &impl Serialize) -> String {
    serde_json::to_string(value).unwrap()
}

#[test]
fn dates_match_the_documented_examples() {
    let (start, due) = (date(2026, 3, 2), date(2026, 3, 4));
    assert_eq!(json(&Dates::backlog(None)), r#"{"type":"Backlog"}"#);
    assert_eq!(json(&Dates::milestone(due)), r#"{"type":"Milestone","due":"2026-03-04"}"#);
    assert_eq!(
        json(&Dates::span(start, due)),
        r#"{"type":"Planned","start":"2026-03-02","due":"2026-03-04"}"#
    );
    assert_eq!(
        json(&Dates::length(start, 1440)),
        r#"{"type":"Planned","start":"2026-03-02","duration":1440}"#
    );
    assert_eq!(
        json(&Dates::span(start.at(9, 0, 0, 0), due.at(17, 0, 0, 0)).with_work_on_weekends(true)),
        r#"{"type":"Planned","start":"2026-03-02T09:00:00","due":"2026-03-04T17:00:00","workOnWeekends":true}"#
    );
}

#[test]
fn custom_field_values_are_text() {
    assert_eq!(json(&CustomFieldChange::text("X", "a")), r#"{"id":"X","value":"a"}"#);
    assert_eq!(json(&CustomFieldChange::clear("X")), r#"{"id":"X","value":null}"#);
    assert_eq!(
        json(&CustomFieldChange::choices("X", &["Oak", "Pine"])),
        r#"{"id":"X","value":"[\"Oak\",\"Pine\"]"}"#
    );
    assert_eq!(
        json(&CustomFieldChange::choices("X", &["2\" pipe"])),
        r#"{"id":"X","value":"[\"2\\\" pipe\"]"}"#
    );
    assert_eq!(
        json(&CustomFieldChange::contacts("X", &[Id::from("KUAEXMP1"), Id::from("KUAEXMP2")])),
        r#"{"id":"X","value":"KUAEXMP1, KUAEXMP2"}"#
    );
}

#[test]
fn metadata_is_removed_with_null_and_filtered_without_it() {
    let change = MetadataChange { key: "mid".into(), value: None };
    assert_eq!(json(&change), r#"{"key":"mid","value":null}"#);
    let filter = MetadataFilter { key: "mid".into(), value: None };
    assert_eq!(json(&filter), r#"{"key":"mid"}"#);
}

#[test]
fn instants_are_whole_seconds_and_never_narrow_a_range() {
    let range = InstantRange::between(
        "2026-02-01T09:12:44.6Z".parse().unwrap(),
        "2026-02-01T10:00:00.2Z".parse().unwrap(),
    );
    assert_eq!(json(&range), r#"{"start":"2026-02-01T09:12:44Z","end":"2026-02-01T10:00:01Z"}"#);
    let range = InstantRange::since("2000-01-01T00:00:00Z".parse().unwrap());
    assert_eq!(json(&range), r#"{"start":"2000-01-01T00:00:00Z"}"#);
}

#[test]
fn local_values_keep_whether_they_have_a_time() {
    let range = LocalRange {
        start: Some(date(2026, 3, 2).into()),
        end: Some(date(2026, 3, 4).at(13, 30, 0, 0).into()),
        equal: None,
    };
    let text = r#"{"start":"2026-03-02","end":"2026-03-04T13:30:00"}"#;
    assert_eq!(json(&range), text);
    assert_eq!(serde_json::from_str::<LocalRange>(text).unwrap(), range);
    assert!("soon".parse::<DateOrTime>().is_err());
}

#[test]
fn field_names_are_wrikes() {
    let fields = [TaskListField::ParentIds, TaskListField::BriefDescription];
    assert_eq!(json(&fields), r#"["parentIds","briefDescription"]"#);
    for field in TaskListField::ALL {
        assert_eq!(json(field), format!("\"{}\"", field.as_str()));
    }
}

#[test]
fn any_folder_filter_leaves_the_tree_form() {
    assert!(FolderQuery::default().is_tree());
    assert!(FolderQuery { deleted: Some(true), ..Default::default() }.is_tree());
    assert!(FolderQuery { descendants: Some(true), ..Default::default() }.is_tree());
    assert!(!FolderQuery { descendants: Some(false), ..Default::default() }.is_tree());
    assert!(!FolderQuery { project: Some(false), ..Default::default() }.is_tree());
}
