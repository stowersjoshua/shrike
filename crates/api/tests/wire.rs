//! What Wrike sends can be read, whatever it adds or leaves out. All data is invented.

#![expect(clippy::unwrap_used, reason = "a failed unwrap is a failed test")]

use api::wire::{self, Envelope, ErrorBody};
use api::{ErrorCode, Id};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

const RESEARCH: &str = include_str!("../../../docs/research/wrike-api.md");

/// Reads `sample` as `T` and checks that writing it again loses nothing.
fn lossless<T: DeserializeOwned + Serialize>(sample: &Value) -> T {
    let read: T = serde_json::from_value(sample.clone()).unwrap();
    assert_eq!(&serde_json::to_value(&read).unwrap(), sample);
    read
}

/// The first JSON block after `heading` in the research document.
fn documented(heading: &str) -> Value {
    let section = RESEARCH.split_once(&format!("\n{heading}\n")).unwrap().1;
    let block = section.split_once("```json\n").unwrap().1.split_once("\n```").unwrap().0;
    serde_json::from_str(block).unwrap()
}

#[test]
fn every_json_block_of_the_research_document_is_covered() {
    let headings = ["### Response envelope", "### Errors", "### Folder model", "### Task model"];
    let covered: Vec<_> = headings.into_iter().chain(["## 13. Comments"]).map(documented).collect();
    let blocks: Vec<Value> = RESEARCH
        .split("```json\n")
        .skip(1)
        .map(|rest| serde_json::from_str(rest.split_once("\n```").unwrap().0).unwrap())
        .collect();
    assert_eq!(blocks, covered, "a sample was added; parse it in this file");
}

#[test]
fn documented_envelope() {
    let page: Envelope<wire::Task> = lossless(&documented("### Response envelope"));
    assert_eq!(page.kind, "tasks");
    assert_eq!(page.next_page_token.as_deref(), Some("EXAMPLETOKEN"));
    assert!(page.data.is_empty());
}

#[test]
fn documented_error() {
    let body: ErrorBody = lossless(&documented("### Errors"));
    assert_eq!(body.error, ErrorCode::NotAuthorized);
    assert_eq!(body.error_description, "Access token is unknown or invalid");
}

#[test]
fn documented_folder() {
    let page: Envelope<wire::Folder> = lossless(&documented("### Folder model"));
    let folder = &page.data[0];
    assert_eq!(folder.id, Id::from("IEAEXMPLI4000010"));
    assert_eq!(folder.scope, Some(wire::ItemScope::WsFolder));
    let project = folder.project.as_ref().unwrap();
    assert_eq!(project.status, Some(wire::ProjectStatus::Custom));
    assert_eq!(project.end_date.unwrap().to_string(), "2026-04-30");
}

#[test]
fn documented_task() {
    let task: wire::Task = lossless(&documented("### Task model"));
    let dates = task.dates.unwrap();
    assert_eq!(dates.kind, Some(wire::DatesType::Planned));
    assert_eq!(dates.duration, Some(1440));
    assert_eq!(dates.start.unwrap().to_string(), "2026-03-02T09:00:00");
    assert_eq!(task.updated_date.unwrap().to_string(), "2026-02-02T10:00:03Z");
    assert_eq!(task.super_task_ids, Some(vec![]), "told to be empty");
    assert_eq!(task.responsible_ids, None, "not told");
}

#[test]
fn documented_comment() {
    let comment: wire::Comment = lossless(&documented("## 13. Comments"));
    assert_eq!(comment.text.as_deref(), Some("Timber arrives <b>Monday</b>"));
    assert_eq!(comment.folder_id, None);
}

/// The document gives these samples and models in running text and tables.
#[test]
fn inline_samples() {
    let _: wire::Color = lossless(&json!({ "name": "Brown", "hex": "#795548" }));
    let _: wire::ConvertedId = lossless(&json!({ "id": "IEAEXMPLKQ000001", "apiV2Id": "123456" }));
    let _: wire::FolderNode = lossless(&json!({
        "id": "IEAEXMPLI4000010", "title": "Garden shed", "color": "Purple1",
        "childIds": ["IEAEXMPLI4000011"], "scope": "WsFolder", "space": false,
        "project": { "ownerIds": ["KUAEXMP1"], "status": "Green" }
    }));
    let job: wire::AsyncJob = lossless(&json!({
        "id": "JOB1", "type": "CopyFolder", "status": "Completed", "progressPercent": 100.0,
        "totalCount": 3, "processedCount": 3, "result": { "folderId": "IEAEXMPLI4000012" }
    }));
    assert_eq!(job.result.unwrap().folder_id, Some(Id::from("IEAEXMPLI4000012")));
}

#[test]
fn reference_data() {
    let account: wire::Account = lossless(&json!({
        "id": "IEAEXMPL", "name": "Example Gardens", "dateFormat": "dd/MM/yyyy",
        "firstDayOfWeek": "Mon", "workDays": ["Mon", "Tue", "Wed", "Thu", "Fri"],
        "rootFolderId": "IEAEXMPLI7777777", "recycleBinId": "IEAEXMPLI7777776",
        "createdDate": "2020-01-01T00:00:00Z", "joinedDate": "2020-01-02T00:00:00Z",
        "subscription": { "type": "Business", "paid": true, "suspended": false, "userLimit": 20 }
    }));
    assert_eq!(account.work_days.unwrap()[4], wire::WeekDay::Friday);

    let contact: wire::Contact = lossless(&json!({
        "id": "KUAEXMP1", "firstName": "Alex", "lastName": "Example", "type": "Person",
        "profiles": [{ "accountId": "IEAEXMPL", "email": "alex@example.com", "role": "User",
                       "external": false, "admin": false, "owner": false, "active": true }],
        "timezone": "Europe/Vienna", "locale": "en", "deleted": false, "me": true,
        "primaryEmail": "alex@example.com"
    }));
    assert_eq!(contact.me, Some(true));

    let _: wire::Group = lossless(&json!({
        "id": "KXEXMP01", "accountId": "IEAEXMPL", "title": "Builders",
        "memberIds": ["KUAEXMP1"], "childIds": [], "parentIds": [], "myTeam": false
    }));

    let workflow: wire::Workflow = lossless(&json!({
        "id": "IEAEXMPLK4000001", "name": "Default Workflow", "standard": true, "hidden": false,
        "customStatuses": [{ "id": "IEAEXMPLJM000001", "name": "In progress",
            "standardName": false, "color": "Turquoise", "standard": true, "group": "Active",
            "hidden": false }]
    }));
    assert_eq!(workflow.custom_statuses.unwrap()[0].group, Some(wire::StatusGroup::Active));

    let field: wire::CustomField = lossless(&json!({
        "id": "IEAEXMPLJU000002", "accountId": "IEAEXMPL", "title": "Wood", "type": "Multiple",
        "spaceId": "IEAEXMPLI4000002", "archived": false,
        "sharing": { "readerIds": [], "spaceReaders": "Member", "spaceWriters": "Admin" },
        "settings": { "readOnly": false, "inheritanceType": "All", "values": ["Oak", "Pine"],
            "options": [{ "value": "Oak", "color": "Brown" }, { "value": "Pine" }],
            "optionColorsEnabled": true }
    }));
    assert_eq!(field.sharing.unwrap().writer_ids, None, "everyone");

    let _: wire::CustomItemType = lossless(&json!({
        "id": "IEAEXMPLPI000001", "title": "Delivery", "relatedType": "Task",
        "icon": { "symbol": "truck" }, "customFieldIds": [], "isDeleted": false
    }));
    let _: wire::Space = lossless(&json!({
        "id": "IEAEXMPLI4000002", "title": "Garden", "accessType": "Private", "archived": false,
        "members": [{ "id": "KUAEXMP1", "accessRoleId": "IEAEXMPLRR000001", "isManager": true }],
        "defaultTaskWorkflowId": "IEAEXMPLK4000001"
    }));
    let _: wire::Blueprint = lossless(&json!({
        "id": "IEAEXMPLBP000001", "title": "Shed", "childIds": [], "scope": "FolderBp"
    }));
    let _: wire::RequestForm = lossless(&json!({
        "id": "FORM1", "title": "Order", "pages": [{ "id": "P1", "title": "One", "fields": [{
            "id": "F1", "title": "When", "type": "Date", "mandatory": true,
            "limit": { "type": "X_DAYS_AFTER_TODAY", "days": 3 } }] }]
    }));
    let _: wire::WorkSchedule = lossless(&json!({
        "id": "WS1", "title": "Default", "scheduleType": "Default",
        "workweek": [{ "workDays": ["Mon", "Tue"], "capacityMinutes": 480 }], "userIds": []
    }));
    let _: wire::ScheduleExclusion = lossless(&json!({
        "id": "WE1", "fromDate": "2026-12-25", "toDate": "2026-12-26", "isWorkDays": false,
        "exclusionType": "PublicHolidays"
    }));
    let _: wire::UserExclusion = lossless(&json!({
        "id": "UX1", "userId": "KUAEXMP1", "fromDate": "2026-07-01", "toDate": "2026-07-10",
        "isWorkDays": false, "exclusionType": "VacationPTO"
    }));
}

#[test]
fn work_data() {
    let task: wire::Task = lossless(&json!({
        "id": "IEAEXMPLKQ000001", "authorIds": ["KUAEXMP1"], "responsibleIds": [],
        "customFields": [{ "id": "IEAEXMPLJU000002", "value": "[\"Oak\",\"Pine\"]" },
                         { "id": "IEAEXMPLJU000003", "value": "KUAEXMP1, KUAEXMP2" },
                         { "id": "IEAEXMPLJU000004", "value": "528:00" },
                         { "id": "IEAEXMPLJU000005", "value": "" }],
        "metadata": [{ "key": "mid", "value": "0001" }],
        "effortAllocation": { "mode": "Flexible", "totalEffort": 960, "responsibleAllocation": [{
            "userId": "KUAEXMP1",
            "dailyAllocation": [{ "date": "2026-03-02", "effortMinutes": 240 }] }] },
        "finance": { "plannedCost": 12.5, "currency": "EUR" }
    }));
    let fields = task.custom_fields.unwrap();
    assert_eq!(fields[0].choices(), Some(vec!["Oak".to_owned(), "Pine".to_owned()]));
    assert_eq!(fields[1].contacts(), [Id::from("KUAEXMP1"), Id::from("KUAEXMP2")]);
    assert_eq!(fields[2].choices(), None);
    assert_eq!(fields[3].choices(), Some(vec![]));

    let link: wire::Dependency = lossless(&json!({
        "id": "IEAEXMPLIU000001", "predecessorId": "IEAEXMPLKQ000001",
        "successorId": "IEAEXMPLKQ000002", "relationType": "FinishToStart", "lagTime": -480
    }));
    assert_eq!(link.lag_time, Some(-480));

    let _: wire::Attachment = lossless(&json!({
        "id": "IEAEXMPLIY000001", "authorId": "KUAEXMP1", "name": "plan.pdf",
        "createdDate": "2026-02-10T09:15:00Z", "version": 2, "type": "Wrike",
        "contentType": "application/pdf", "size": 1024, "taskId": "IEAEXMPLKQ000001"
    }));
    let _: wire::AttachmentUrl = lossless(&json!({ "url": "https://storage.example/1" }));
    let _: wire::Approval = lossless(&json!({
        "id": "IEAEXMPLAP000001", "taskId": "IEAEXMPLKQ000001", "authorId": "KUAEXMP1",
        "title": "Plan", "type": "Regular", "status": "Pending", "dueDate": "2026-03-01",
        "updatedDate": "2026-02-10T09:15:00Z", "finished": false,
        "decisions": [{ "approverId": "KUAEXMP2", "status": "Pending" }]
    }));
    let _: wire::Timelog = lossless(&json!({
        "id": "IEAEXMPLJQ000001", "taskId": "IEAEXMPLKQ000001", "userId": "KUAEXMP1",
        "hours": 1.5, "trackedDate": "2026-02-10", "comment": "", "lockStatus": "Unlocked"
    }));
    let _: wire::TimelogCategory = lossless(
        &json!({ "id": "IEAEXMPLTC000001", "name": "Digging", "order": 1, "hidden": false }),
    );
}

#[test]
fn missing_and_null_mean_the_same() {
    let bare: wire::Task = serde_json::from_value(json!({ "id": "T" })).unwrap();
    let nulls: wire::Task = serde_json::from_value(json!({
        "id": "T", "title": null, "dates": null, "attachmentCount": null, "parentIds": null
    }))
    .unwrap();
    assert_eq!(bare, nulls);
    assert_eq!(bare, wire::Task { id: "T".into(), ..Default::default() });
}

#[test]
fn additions_by_wrike_do_no_harm() {
    let task: wire::Task = serde_json::from_value(json!({
        "id": "T", "status": "Paused", "somethingNew": { "nested": [1, 2] }
    }))
    .unwrap();
    assert_eq!(task.status, Some(wire::StatusGroup::Unknown("Paused".into())));
    assert_eq!(serde_json::to_value(&task).unwrap()["status"], "Paused");
}

#[test]
fn numbers_may_be_written_as_floats_or_text() {
    for minutes in [json!(480), json!(480.0), json!("480")] {
        let dates: wire::TaskDates =
            serde_json::from_value(json!({ "duration": minutes })).unwrap();
        assert_eq!(dates.duration, Some(480));
    }
    assert!(serde_json::from_value::<wire::TaskDates>(json!({ "duration": 0.5 })).is_err());
}

#[test]
fn unused_ids_may_be_empty() {
    let project: wire::Project = serde_json::from_value(json!({ "customStatusId": "" })).unwrap();
    assert!(project.custom_status_id.unwrap().is_empty());
}

#[test]
fn oauth_tokens_are_read_but_never_shown() {
    for seconds in [json!("3600"), json!(3600)] {
        let tokens: wire::OAuthTokens = serde_json::from_value(json!({
            "access_token": "invented-access", "refresh_token": "invented-refresh",
            "token_type": "bearer", "host": "www.wrike.com", "expires_in": seconds
        }))
        .unwrap();
        assert_eq!(tokens.expires_in, 3600);
        assert!(!format!("{tokens:?}").contains("invented"));
    }
}
