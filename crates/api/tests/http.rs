//! Requests become exactly the HTTP that Wrike documents, and answers become typed replies.

#![expect(clippy::unwrap_used, reason = "a failed unwrap is a failed test")]

use std::path::PathBuf;
use std::time::Duration;

use api::http::{Body, DecodeError, HttpRequest, Method};
use api::request::*;
use api::wire::{ApprovalStatus, CommentType, Importance, RelationType, StatusGroup};
use api::{DateRange, ErrorCode, HttpResponse, Id, InstantRange, LocalRange, NetError};
use api::{Reply, Request};
use jiff::civil::date;
use proptest::prelude::*;

fn ids<const N: usize>(ids: [&str; N]) -> Vec<Id> {
    ids.map(Id::from).to_vec()
}

fn since() -> InstantRange {
    InstantRange::since("2026-02-01T00:00:00Z".parse().unwrap())
}

fn text(text: &str) -> CommentText {
    CommentText { text: text.into(), plain_text: None }
}

/// A request, its method and path, and its decoded parameters.
type Operation = (Request, &'static str, Vec<(&'static str, &'static str)>);

/// Every operation with what it must produce.
fn operations() -> Vec<Operation> {
    let task = || Item::Task("T1".into());
    let folder = || Item::Folder("F1".into());
    let created = r#"{"start":"2026-02-01T00:00:00Z"}"#;
    vec![
        (Request::GetAccount { fields: vec![] }, "GET /account", vec![]),
        (
            Request::GetAccount { fields: vec![AccountField::Subscription] },
            "GET /account",
            vec![("fields", r#"["subscription"]"#)],
        ),
        (
            Request::ListContacts(ContactQuery { me: true, ..Default::default() }),
            "GET /contacts",
            vec![("me", "true")],
        ),
        // `me` is "if present": it must not be sent as `false`.
        (Request::ListContacts(ContactQuery::default()), "GET /contacts", vec![]),
        (
            Request::GetContacts { ids: ids(["U1", "U2"]), fields: vec![ContactField::JobRoleId] },
            "GET /contacts/U1,U2",
            vec![("fields", r#"["jobRoleId"]"#)],
        ),
        (Request::ListWorkflows { space: None }, "GET /workflows", vec![]),
        (Request::ListWorkflows { space: Some("S1".into()) }, "GET /spaces/S1/workflows", vec![]),
        (Request::ListCustomFields { space: None }, "GET /customfields", vec![]),
        (
            Request::ListCustomFields { space: Some("S1".into()) },
            "GET /spaces/S1/customfields",
            vec![],
        ),
        (
            Request::ListCustomItemTypes { space: None, with_deleted: true },
            "GET /custom_item_types",
            vec![("withDeleted", "true")],
        ),
        (
            Request::ListCustomItemTypes { space: Some("S1".into()), with_deleted: false },
            "GET /spaces/S1/custom_item_types",
            vec![("withDeleted", "false")],
        ),
        (Request::ListColors, "GET /colors", vec![]),
        (
            Request::ListSpaces(SpaceQuery {
                with_archived: Some(true),
                user_is_member: None,
                fields: vec![SpaceField::WorkScheduleId],
            }),
            "GET /spaces",
            vec![("withArchived", "true"), ("fields", r#"["workScheduleId"]"#)],
        ),
        (
            Request::ListFolders { scope: FolderScope::Account, query: FolderQuery::default() },
            "GET /folders",
            vec![],
        ),
        (
            Request::ListFolders {
                scope: FolderScope::Space("S1".into()),
                query: FolderQuery {
                    updated_date: Some(since()),
                    page_size: Some(1000),
                    next_page_token: Some("TOKEN".into()),
                    fields: vec![FolderListField::CustomColumnIds],
                    ..Default::default()
                },
            },
            "GET /spaces/S1/folders",
            vec![
                ("updatedDate", created),
                ("pageSize", "1000"),
                ("nextPageToken", "TOKEN"),
                ("fields", r#"["customColumnIds"]"#),
            ],
        ),
        (
            Request::ListFolders {
                scope: FolderScope::Folder("F1".into()),
                query: FolderQuery { descendants: Some(false), ..Default::default() },
            },
            "GET /folders/F1/folders",
            vec![("descendants", "false")],
        ),
        (
            Request::GetFolders { ids: ids(["F1"]), fields: vec![FolderField::CustomItemTypeId] },
            "GET /folders/F1",
            vec![("fields", r#"["customItemTypeId"]"#)],
        ),
        (
            Request::CreateFolder {
                parent: "F1".into(),
                folder: NewFolder {
                    title: "Paint & brushes".into(),
                    metadata: vec![MetadataChange { key: "mid".into(), value: Some("7".into()) }],
                },
            },
            "POST /folders/F1/folders",
            vec![("title", "Paint & brushes"), ("metadata", r#"[{"key":"mid","value":"7"}]"#)],
        ),
        (
            Request::UpdateFolder {
                id: "F1".into(),
                change: FolderChange { title: Some("Paint".into()), ..Default::default() },
            },
            "PUT /folders/F1",
            vec![("title", "Paint")],
        ),
        (
            Request::UpdateFolder {
                id: "F1".into(),
                change: FolderChange { restore: Some(true), ..Default::default() },
            },
            "PUT /folders/F1",
            vec![("restore", "true")],
        ),
        (Request::DeleteFolder { id: "F1".into() }, "DELETE /folders/F1", vec![]),
        (
            Request::ListTasks {
                scope: TaskScope::Account,
                query: TaskQuery {
                    updated_date: Some(since()),
                    sub_tasks: true,
                    sort_field: Some(TaskSort::UpdatedDate),
                    sort_order: Some(SortOrder::Ascending),
                    page_size: Some(1000),
                    fields: vec![TaskListField::ParentIds, TaskListField::CustomFields],
                    ..Default::default()
                },
            },
            "GET /tasks",
            vec![
                ("updatedDate", created),
                ("subTasks", "true"),
                ("sortField", "UpdatedDate"),
                ("sortOrder", "Asc"),
                ("pageSize", "1000"),
                ("fields", r#"["parentIds","customFields"]"#),
            ],
        ),
        (
            Request::ListTasks {
                scope: TaskScope::Folder { id: "F1".into(), descendants: true },
                query: TaskQuery {
                    status: vec![StatusGroup::Active],
                    metadata: Some(MetadataFilter { key: "mid".into(), value: Some("7".into()) }),
                    due_date: Some(LocalRange {
                        end: Some(date(2026, 3, 4).into()),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
            },
            "GET /folders/F1/tasks",
            vec![
                ("descendants", "true"),
                ("status", r#"["Active"]"#),
                ("metadata", r#"{"key":"mid","value":"7"}"#),
                ("dueDate", r#"{"end":"2026-03-04"}"#),
                ("subTasks", "false"),
            ],
        ),
        (
            Request::ListTasks {
                scope: TaskScope::Space { id: "S1".into(), descendants: false },
                query: TaskQuery::default(),
            },
            "GET /spaces/S1/tasks",
            vec![("descendants", "false"), ("subTasks", "false")],
        ),
        (
            Request::GetTasks {
                ids: ids(["T1", "T2", "T3"]),
                fields: vec![TaskField::Recurrent, TaskField::AttachmentCount],
            },
            "GET /tasks/T1,T2,T3",
            vec![("fields", r#"["recurrent","attachmentCount"]"#)],
        ),
        (
            Request::CreateTask {
                folder: "F1".into(),
                task: NewTask {
                    title: "Order timber".into(),
                    importance: Some(Importance::High),
                    dates: Some(Dates::milestone(date(2026, 3, 4))),
                    super_tasks: ids(["T9"]),
                    metadata: vec![MetadataChange { key: "mid".into(), value: Some("7".into()) }],
                    ..Default::default()
                },
            },
            "POST /folders/F1/tasks",
            vec![
                ("title", "Order timber"),
                ("importance", "High"),
                ("dates", r#"{"type":"Milestone","due":"2026-03-04"}"#),
                ("superTasks", r#"["T9"]"#),
                ("metadata", r#"[{"key":"mid","value":"7"}]"#),
            ],
        ),
        (
            Request::UpdateTask {
                id: "T1".into(),
                change: TaskChange {
                    custom_status: Some("ST2".into()),
                    add_parents: ids(["F2"]),
                    remove_parents: ids(["F1"]),
                    follow: Some(false),
                    priority_after: Some("T7".into()),
                    custom_fields: vec![
                        CustomFieldChange::choices("CF1", &["Oak", "Pine"]),
                        CustomFieldChange::clear("CF2"),
                    ],
                    restore: Some(true),
                    ..Default::default()
                },
            },
            "PUT /tasks/T1",
            vec![
                ("customStatus", "ST2"),
                ("addParents", r#"["F2"]"#),
                ("removeParents", r#"["F1"]"#),
                ("follow", "false"),
                ("priorityAfter", "T7"),
                (
                    "customFields",
                    r#"[{"id":"CF1","value":"[\"Oak\",\"Pine\"]"},{"id":"CF2","value":null}]"#,
                ),
                ("restore", "true"),
            ],
        ),
        (
            Request::UpdateTasks {
                ids: ids(["T1", "T2"]),
                change: BulkTaskChange { add_responsibles: ids(["U1"]), ..Default::default() },
            },
            "PUT /tasks/T1,T2",
            vec![("addResponsibles", r#"["U1"]"#)],
        ),
        (Request::DeleteTask { id: "T1".into() }, "DELETE /tasks/T1", vec![]),
        (Request::ListDependencies { of: task() }, "GET /tasks/T1/dependencies", vec![]),
        (Request::ListDependencies { of: folder() }, "GET /folders/F1/dependencies", vec![]),
        (Request::GetDependencies { ids: ids(["D1", "D2"]) }, "GET /dependencies/D1,D2", vec![]),
        (
            Request::CreateDependency {
                of: task(),
                dependency: NewDependency {
                    other: OtherEnd::Successor("T2".into()),
                    relation_type: RelationType::FinishToStart,
                    lag_time: -480,
                },
            },
            "POST /tasks/T1/dependencies",
            vec![("successorId", "T2"), ("relationType", "FinishToStart"), ("lagTime", "-480")],
        ),
        (
            Request::CreateDependency {
                of: folder(),
                dependency: NewDependency {
                    other: OtherEnd::Predecessor("F2".into()),
                    relation_type: RelationType::StartToStart,
                    lag_time: 0,
                },
            },
            "POST /folders/F1/dependencies",
            vec![("predecessorId", "F2"), ("relationType", "StartToStart"), ("lagTime", "0")],
        ),
        (
            Request::UpdateDependency {
                id: "D1".into(),
                change: DependencyChange {
                    relation_type: RelationType::StartToFinish,
                    lag_time: None,
                },
            },
            "PUT /dependencies/D1",
            vec![("relationType", "StartToFinish")],
        ),
        (Request::DeleteDependency { id: "D1".into() }, "DELETE /dependencies/D1", vec![]),
        (
            Request::ListRecentComments(RecentCommentQuery {
                created_date: Some(since()),
                limit: Some(500),
                ..Default::default()
            }),
            "GET /comments",
            vec![("createdDate", created), ("limit", "500")],
        ),
        (
            Request::ListComments {
                of: task(),
                query: CommentQuery {
                    plain_text: Some(false),
                    types: vec![CommentType::Regular, CommentType::Email],
                    fields: vec![CommentField::Type],
                },
            },
            "GET /tasks/T1/comments",
            vec![
                ("plainText", "false"),
                ("types", r#"["Regular","Email"]"#),
                ("fields", r#"["type"]"#),
            ],
        ),
        (
            Request::ListComments { of: folder(), query: CommentQuery::default() },
            "GET /folders/F1/comments",
            vec![],
        ),
        (Request::ListReplies { comment: "C1".into() }, "GET /comments/C1/comments", vec![]),
        (
            Request::GetComments { ids: ids(["C1", "C2"]), query: CommentQuery::default() },
            "GET /comments/C1,C2",
            vec![],
        ),
        (
            Request::CreateComment {
                on: CommentTarget::Task("T1".into()),
                comment: CommentText { text: "1 < 2".into(), plain_text: Some(true) },
            },
            "POST /tasks/T1/comments",
            vec![("text", "1 < 2"), ("plainText", "true")],
        ),
        (
            Request::CreateComment { on: CommentTarget::Folder("F1".into()), comment: text("a") },
            "POST /folders/F1/comments",
            vec![("text", "a")],
        ),
        (
            Request::CreateComment { on: CommentTarget::Comment("C1".into()), comment: text("a") },
            "POST /comments/C1/comments",
            vec![("text", "a")],
        ),
        (
            Request::UpdateComment { id: "C1".into(), comment: text("b") },
            "PUT /comments/C1",
            vec![("text", "b")],
        ),
        (Request::DeleteComment { id: "C1".into() }, "DELETE /comments/C1", vec![]),
        (
            Request::ListRecentAttachments { created: since(), versions: false },
            "GET /attachments",
            vec![("createdDate", created), ("versions", "false")],
        ),
        (
            Request::ListAttachments { of: task(), versions: true },
            "GET /tasks/T1/attachments",
            vec![("versions", "true")],
        ),
        (
            Request::ListAttachments { of: folder(), versions: false },
            "GET /folders/F1/attachments",
            vec![("versions", "false")],
        ),
        (
            Request::GetAttachments { ids: ids(["A1"]), versions: false },
            "GET /attachments/A1",
            vec![("versions", "false")],
        ),
        (Request::GetAttachmentUrl { id: "A1".into() }, "GET /attachments/A1/url", vec![]),
        (
            Request::ConvertAttachmentNumbers { numbers: vec![1001, 1002] },
            "GET /ids",
            vec![("type", "ApiV2Attachment"), ("ids", "[1001,1002]")],
        ),
        (
            Request::DownloadAttachment { id: "A1".into(), save_to: "/invented/plan.pdf".into() },
            "GET /attachments/A1/download",
            vec![],
        ),
        (
            Request::DownloadPreview {
                id: "A1".into(),
                size: PreviewSize::H400,
                save_to: "/invented/plan.png".into(),
            },
            "GET /attachments/A1/preview",
            vec![("size", "h400")],
        ),
        (upload(UploadTarget::Task("T1".into())), "POST /tasks/T1/attachments", vec![]),
        (upload(UploadTarget::Folder("F1".into())), "POST /folders/F1/attachments", vec![]),
        (upload(UploadTarget::Attachment("A1".into())), "PUT /attachments/A1", vec![]),
        (Request::DeleteAttachment { id: "A1".into() }, "DELETE /attachments/A1", vec![]),
        (
            Request::ListRecentApprovals(ApprovalQuery {
                statuses: vec![ApprovalStatus::Pending],
                pending_approvers: ids(["U1"]),
                ..Default::default()
            }),
            "GET /approvals",
            vec![("statuses", r#"["Pending"]"#), ("pendingApprovers", r#"["U1"]"#)],
        ),
        (Request::ListApprovals { of: task() }, "GET /tasks/T1/approvals", vec![]),
        (Request::ListApprovals { of: folder() }, "GET /folders/F1/approvals", vec![]),
        (Request::GetApprovals { ids: ids(["P1"]) }, "GET /approvals/P1", vec![]),
        (
            Request::ListTimelogs {
                scope: TimelogScope::Account,
                query: TimelogQuery { me: true, page_size: Some(100), ..Default::default() },
            },
            "GET /timelogs",
            vec![("me", "true"), ("pageSize", "100")],
        ),
        (timelogs(TimelogScope::Task("T1".into())), "GET /tasks/T1/timelogs", vec![]),
        (timelogs(TimelogScope::Folder("F1".into())), "GET /folders/F1/timelogs", vec![]),
        (timelogs(TimelogScope::Contact("U1".into())), "GET /contacts/U1/timelogs", vec![]),
        (
            Request::GetTimelogs { ids: ids(["L1"]), plain_text: true },
            "GET /timelogs/L1",
            vec![("plainText", "true")],
        ),
        (
            Request::CreateTimelog {
                task: "T1".into(),
                timelog: NewTimelog {
                    comment: String::new(),
                    hours: 1.5,
                    tracked_date: date(2026, 2, 10),
                    category_id: Some("TC1".into()),
                    plain_text: None,
                },
            },
            "POST /tasks/T1/timelogs",
            vec![
                ("comment", ""),
                ("hours", "1.5"),
                ("trackedDate", "2026-02-10"),
                ("categoryId", "TC1"),
            ],
        ),
        (
            Request::UpdateTimelog {
                id: "L1".into(),
                change: TimelogChange { hours: Some(2.0), ..Default::default() },
            },
            "PUT /timelogs/L1",
            vec![("hours", "2.0")],
        ),
        (Request::DeleteTimelog { id: "L1".into() }, "DELETE /timelogs/L1", vec![]),
        (Request::ListTimelogCategories, "GET /timelog_categories", vec![]),
        (
            Request::ListWorkSchedules { with_users: true },
            "GET /workschedules",
            vec![("fields", r#"["userIds"]"#)],
        ),
        (Request::ListWorkSchedules { with_users: false }, "GET /workschedules", vec![]),
        (
            Request::ListScheduleExclusions {
                schedule: "WS1".into(),
                range: DateRange {
                    start: Some(date(2026, 1, 1)),
                    end: Some(date(2027, 1, 1)),
                    equal: None,
                },
            },
            "GET /workschedules/WS1/workschedule_exclusions",
            vec![("dateRange", r#"{"start":"2026-01-01","end":"2027-01-01"}"#)],
        ),
        (
            Request::ListUserExclusions(UserExclusionQuery {
                user_ids: ids(["U1"]),
                ..Default::default()
            }),
            "GET /user_schedule_exclusions",
            vec![("userIds", r#"["U1"]"#)],
        ),
    ]
}

fn upload(to: UploadTarget) -> Request {
    Request::UploadAttachment {
        to,
        file_name: "plan.pdf".into(),
        source: "/invented/plan.pdf".into(),
    }
}

fn timelogs(scope: TimelogScope) -> Request {
    Request::ListTimelogs { scope, query: TimelogQuery::default() }
}

/// Splits an encoded query or form without using the code under test.
fn split(encoded: &str) -> Vec<(String, String)> {
    let decode =
        |text: &str| percent_encoding::percent_decode_str(text).decode_utf8().unwrap().into_owned();
    let pairs = encoded.split('&').filter(|pair| !pair.is_empty());
    pairs
        .map(|pair| pair.split_once('=').unwrap())
        .map(|(name, value)| (decode(name), decode(value)))
        .collect()
}

#[test]
fn every_operation_has_the_documented_method_path_and_parameters() {
    for (request, line, parameters) in operations() {
        let http = request.to_http().unwrap();
        assert_eq!(format!("{} {}", http.method.as_str(), http.path), line);
        let encoded = match (&http.method, &http.body) {
            (Method::Get | Method::Delete, Body::Empty) => &http.query,
            (Method::Post | Method::Put, Body::Form(form)) => {
                assert_eq!(http.query, "", "{line}: a write must not put content in the address");
                form
            }
            (Method::Post | Method::Put, Body::File { name, source }) => {
                assert_eq!((name.as_str(), source), ("plan.pdf", &"/invented/plan.pdf".into()));
                ""
            }
            other => panic!("{line}: unexpected {other:?}"),
        };
        let expected: Vec<_> =
            parameters.iter().map(|(name, value)| ((*name).into(), (*value).into())).collect();
        assert_eq!(split(encoded), expected, "{line}");
    }
}

#[test]
fn every_operation_can_be_read_back() {
    for (request, line, _) in operations() {
        assert_eq!(Request::from_http(&request.to_http().unwrap()), Ok(request), "{line}");
    }
}

#[test]
fn the_documented_form_body() {
    let change = TaskChange {
        title: Some("Draft outline".into()),
        dates: Some(Dates::span(date(2026, 3, 2), date(2026, 3, 4))),
        ..Default::default()
    };
    let http = Request::UpdateTask { id: "IEAEXMPLKQ000001".into(), change }.to_http().unwrap();
    assert_eq!(http.path, "/tasks/IEAEXMPLKQ000001");
    // Copied from the research document, section 1.
    assert_eq!(
        http.body,
        Body::Form(
            "title=Draft%20outline&dates=%7B%22type%22%3A%22Planned%22%2C%22start%22%3A%222026-03-02%22%2C%22due%22%3A%222026-03-04%22%7D"
                .into()
        )
    );
}

#[test]
fn values_are_encoded_byte_by_byte() {
    let form = |change| match (Request::UpdateTask { id: "T".into(), change }).to_http() {
        Ok(HttpRequest { body: Body::Form(form), .. }) => form,
        other => panic!("unexpected {other:?}"),
    };
    let title = |title: &str| form(TaskChange { title: Some(title.into()), ..Default::default() });
    assert_eq!(title("a&b=c+d%"), "title=a%26b%3Dc%2Bd%25");
    assert_eq!(title("Tür 🌳"), "title=T%C3%BCr%20%F0%9F%8C%B3");
    assert_eq!(title("null"), "title=null");
    assert_eq!(title(""), "title=");
    let choices = CustomFieldChange::choices("X", &["a"]);
    assert_eq!(
        form(TaskChange { custom_fields: vec![choices], ..Default::default() }),
        "customFields=%5B%7B%22id%22%3A%22X%22%2C%22value%22%3A%22%5B%5C%22a%5C%22%5D%22%7D%5D"
    );
}

#[test]
fn ids_cannot_leave_their_place_in_the_path() {
    let path = |id: &str| Request::DeleteTask { id: id.into() }.to_http().map(|http| http.path);
    assert_eq!(path("a/b,c?d").unwrap(), "/tasks/a%2Fb%2Cc%3Fd");
    assert_eq!(path("a:b=c.d-e_f").unwrap(), "/tasks/a%3Ab%3Dc.d-e_f");
    for id in ["", ".", ".."] {
        assert!(path(id).is_err(), "{id:?}");
    }
    let two = Request::GetTasks { ids: ids(["a,b", "c"]), fields: vec![] };
    assert_eq!(two.to_http().unwrap().path, "/tasks/a%2Cb,c");
}

#[test]
fn id_lists_have_limits() {
    let read = |count| Request::GetTasks { ids: vec!["T".into(); count], fields: vec![] }.to_http();
    assert!(read(MAX_IDS_PER_READ).is_ok());
    assert!(read(MAX_IDS_PER_READ + 1).is_err());
    let error = read(0).unwrap_err();
    assert!(matches!(NetError::from(error), NetError::Invalid { .. }));
    let write = |count| Request::UpdateTasks {
        ids: vec!["T".into(); count],
        change: BulkTaskChange::default(),
    };
    assert!(write(MAX_IDS_PER_UPDATE).to_http().is_ok());
    assert!(write(MAX_IDS_PER_UPDATE + 1).to_http().is_err());
}

#[test]
fn hours_must_be_a_number() {
    let change = TimelogChange { hours: Some(f64::NAN), ..Default::default() };
    assert!(Request::UpdateTimelog { id: "L".into(), change }.to_http().is_err());
}

#[test]
fn endpoints_hide_ids() {
    let endpoint = |request: Request| request.to_http().unwrap().endpoint();
    assert_eq!(endpoint(Request::ListColors), "/colors");
    assert_eq!(endpoint(Request::GetTasks { ids: ids(["T1", "T2"]), fields: vec![] }), "/tasks/_");
    assert_eq!(endpoint(Request::GetAttachmentUrl { id: "A1".into() }), "/attachments/_/url");
}

#[test]
fn a_pretend_server_can_refuse_what_wrike_refuses() {
    let read = |method, path: &str, query: &str| {
        Request::from_http(&HttpRequest {
            method,
            path: path.into(),
            query: query.into(),
            body: Body::Empty,
            save_to: None,
        })
    };
    // Valid for a list, not by id.
    for query in [r#"fields=["description"]"#, "color=red", "fields=[", "fields=%FF"] {
        let result = read(Method::Get, "/tasks/T1", query);
        assert!(matches!(result, Err(DecodeError::InvalidParameter(_))), "{query}: {result:?}");
    }
    assert!(read(Method::Get, "/tasks/T1", r#"fields=["recurrent"]"#).is_ok());
    assert_eq!(read(Method::Post, "/colors", ""), Err(DecodeError::UnknownMethod));
    assert_eq!(read(Method::Get, "/version", ""), Err(DecodeError::UnknownMethod));
    let result = read(Method::Post, "/tasks/T1/dependencies", "relationType=FinishToStart");
    assert!(matches!(result, Err(DecodeError::InvalidParameter(_))));
    // Parameters may come from either place, and `+` is a space.
    assert_eq!(
        read(Method::Put, "/comments/C1", "text=two+words"),
        Ok(Request::UpdateComment { id: "C1".into(), comment: text("two words") })
    );
}

// Answers.

fn answer(request: &Request, status: u16, body: &str) -> Result<Reply, NetError> {
    request.read_response(HttpResponse { status, body: body.as_bytes(), ..Default::default() })
}

fn all_tasks() -> Request {
    Request::ListTasks { scope: TaskScope::Account, query: TaskQuery::default() }
}

#[test]
fn a_page_of_tasks() {
    let body = r#"{"kind":"tasks","nextPageToken":"T","responseSize":2,"data":[{"id":"T1"}]}"#;
    let Ok(Reply::Tasks(page)) = answer(&all_tasks(), 200, body) else { panic!("not tasks") };
    assert_eq!(page.items[0].id, Id::from("T1"));
    assert_eq!(page.next_page_token.as_deref(), Some("T"));

    for last in [r#"{"data":[]}"#, r#"{"data":[],"nextPageToken":""}"#] {
        let Ok(Reply::Tasks(page)) = answer(&all_tasks(), 200, last) else { panic!("not tasks") };
        assert_eq!(page.next_page_token, None);
    }
}

#[test]
fn folders_are_read_by_the_kind_of_the_answer() {
    let request =
        Request::ListFolders { scope: FolderScope::Account, query: FolderQuery::default() };
    let tree = r#"{"kind":"folderTree","data":[{"id":"F1","childIds":["F2"]}]}"#;
    assert!(
        matches!(answer(&request, 200, tree), Ok(Reply::FolderTree(nodes)) if nodes.len() == 1)
    );
    let full = r#"{"kind":"folders","data":[{"id":"F1","parentIds":["F0"]}]}"#;
    let Ok(Reply::Folders(page)) = answer(&request, 200, full) else { panic!("not folders") };
    assert_eq!(page.items[0].parent_ids, Some(ids(["F0"])));
}

#[test]
fn every_operation_accepts_an_empty_answer_of_its_kind() {
    for (request, line, _) in operations() {
        let reply = answer(&request, 200, r#"{"kind":"unexpected","data":[]}"#);
        if matches!(request, Request::GetAccount { .. }) {
            assert!(matches!(reply, Err(NetError::Ambiguous { .. })), "an account must exist");
        } else {
            assert!(reply.is_ok(), "{line}: {reply:?}");
        }
    }
    let account = Request::GetAccount { fields: vec![] };
    let reply = answer(&account, 200, r#"{"kind":"accounts","data":[{"id":"A"}]}"#);
    assert!(matches!(reply, Ok(Reply::Account(account)) if account.id == Id::from("A")));
    let delete = Request::DeleteComment { id: "C1".into() };
    assert_eq!(answer(&delete, 200, r#"{"kind":"comments","data":[]}"#), Ok(Reply::Deleted));
}

#[test]
fn wrikes_errors_are_classified() {
    let body =
        r#"{"error":"not_authorized","errorDescription":"Access token is unknown or invalid"}"#;
    let error = answer(&all_tasks(), 401, body).unwrap_err();
    assert_eq!(
        error,
        NetError::Status {
            code: 401,
            error: Some(ErrorCode::NotAuthorized),
            description: "Access token is unknown or invalid".into(),
            retry_after: None,
        }
    );
    assert!(!error.outcome_unknown());

    let error = answer(&all_tasks(), 400, r#"{"error":"brand_new"}"#).unwrap_err();
    let NetError::Status { error: Some(code), .. } = error else { panic!("{error:?}") };
    assert_eq!(code, ErrorCode::Unknown("brand_new".into()));
}

#[test]
fn error_pages_that_are_not_json() {
    for (status, unknown) in [(400, false), (302, false), (502, true), (503, true)] {
        let error = answer(&all_tasks(), status, "<html>Bad request: secret</html>").unwrap_err();
        let NetError::Status { code, error: None, .. } = &error else { panic!("{error:?}") };
        assert_eq!(*code, status);
        assert_eq!(error.outcome_unknown(), unknown);
        assert!(!error.to_string().contains("secret"));
    }
}

#[test]
fn an_unreadable_success_is_ambiguous_and_does_not_quote_the_answer() {
    let bodies = ["", "<html>secret</html>", r#"{"data":"secret"}"#, r#"{"data":[{"id":"T"#];
    for body in bodies {
        let error = answer(&all_tasks(), 200, body).unwrap_err();
        assert!(matches!(error, NetError::Ambiguous { .. }), "{body}");
        assert!(error.outcome_unknown());
        assert!(!error.to_string().contains("secret"), "{error}");
    }
}

#[test]
fn retry_after_in_both_forms() {
    let wait = |retry_after, date| {
        let body = br#"{"error":"too_many_requests"}"#;
        let response = HttpResponse { status: 429, retry_after, date, body };
        match all_tasks().read_response(response) {
            Err(NetError::Status { code: 429, retry_after, .. }) => retry_after,
            other => panic!("unexpected {other:?}"),
        }
    };
    let now = Some("Mon, 21 Dec 2026 10:00:00 GMT");
    assert_eq!(wait(None, now), None);
    assert_eq!(wait(Some("30"), None), Some(Duration::from_secs(30)));
    assert_eq!(wait(Some("Mon, 21 Dec 2026 10:01:30 GMT"), now), Some(Duration::from_secs(90)));
    assert_eq!(wait(Some("Mon, 21 Dec 2026 09:00:00 GMT"), now), Some(Duration::ZERO));
    assert_eq!(wait(Some("Mon, 21 Dec 2026 10:01:30 GMT"), None), None);
    assert_eq!(wait(Some("soon"), now), None);
}

// Any content survives the way to the wire and back.

fn id() -> impl Strategy<Value = Id> {
    prop_oneof!["[A-Za-z0-9:_.=-]{1,20}", "\\PC{1,8}"]
        .prop_filter("not usable in a path", |id| id != "." && id != "..")
        .prop_map(Id::new)
}

fn some_ids() -> impl Strategy<Value = Vec<Id>> {
    prop::collection::vec(id(), 0..4)
}

fn instant() -> impl Strategy<Value = jiff::Timestamp> {
    (0_i64..4_102_444_800).prop_map(|second| jiff::Timestamp::from_second(second).unwrap())
}

fn local() -> impl Strategy<Value = api::DateOrTime> {
    let day = (1970_i16..2100, 1_i8..=12, 1_i8..=28).prop_map(|(y, m, d)| date(y, m, d));
    (day, prop::option::of((0_i8..24, 0_i8..60, 0_i8..60))).prop_map(|(day, time)| match time {
        Some((hour, minute, second)) => day.at(hour, minute, second, 0).into(),
        None => day.into(),
    })
}

fn dates() -> impl Strategy<Value = Dates> {
    prop_oneof![
        prop::option::of(0_i64..1_800_000).prop_map(Dates::backlog),
        local().prop_map(Dates::milestone),
        (local(), local(), any::<bool>())
            .prop_map(|(start, due, on)| Dates::span(start, due).with_work_on_weekends(on)),
        (local(), 1_i64..1_800_000).prop_map(|(start, length)| Dates::length(start, length)),
    ]
}

fn field_changes() -> impl Strategy<Value = Vec<CustomFieldChange>> {
    let change = prop_oneof![
        (id(), any::<String>()).prop_map(|(id, text)| CustomFieldChange::text(id, text)),
        (id(), any::<Vec<String>>())
            .prop_map(|(id, choices)| CustomFieldChange::choices(id, &choices)),
        id().prop_map(CustomFieldChange::clear),
    ];
    prop::collection::vec(change, 0..4)
}

fn metadata() -> impl Strategy<Value = Vec<MetadataChange>> {
    let entry = ("[a-z]{1,9}", any::<Option<String>>())
        .prop_map(|(key, value)| MetadataChange { key, value });
    prop::collection::vec(entry, 0..3)
}

fn task_change() -> impl Strategy<Value = TaskChange> {
    (
        any::<(Option<String>, Option<String>, Option<bool>, Option<bool>)>(),
        prop::option::of(dates()),
        (some_ids(), some_ids(), some_ids()),
        prop::option::of(id()),
        (field_changes(), metadata()),
        prop::sample::subsequence(TaskWriteField::ALL.to_vec(), 0..3),
    )
        .prop_map(
            |((title, description, follow, restore), dates, lists, status, extra, fields)| {
                TaskChange {
                    title,
                    description,
                    follow,
                    restore,
                    dates,
                    add_parents: lists.0,
                    remove_responsibles: lists.1,
                    add_super_tasks: lists.2,
                    custom_status: status,
                    custom_fields: extra.0,
                    metadata: extra.1,
                    fields,
                    ..Default::default()
                }
            },
        )
}

fn task_query() -> impl Strategy<Value = TaskQuery> {
    (
        any::<(Option<String>, Option<String>, bool, Option<u32>, Option<bool>)>(),
        prop::option::of((instant(), instant())),
        prop::option::of(local()),
        some_ids(),
        prop::option::of(prop::sample::select(TaskSort::ALL)),
        prop::sample::subsequence(TaskListField::ALL.to_vec(), 0..=TaskListField::ALL.len()),
    )
        .prop_map(
            |((title, token, sub_tasks, page_size, plain), updated, due, users, sort, fields)| {
                TaskQuery {
                    title,
                    next_page_token: token,
                    sub_tasks,
                    page_size,
                    plain_text_custom_fields: plain,
                    updated_date: updated.map(|(start, end)| InstantRange::between(start, end)),
                    due_date: due.map(|day| LocalRange { equal: Some(day), ..Default::default() }),
                    responsibles: users,
                    sort_field: sort,
                    fields,
                    ..Default::default()
                }
            },
        )
}

fn request() -> impl Strategy<Value = Request> {
    prop_oneof![
        (id(), task_change()).prop_map(|(id, change)| Request::UpdateTask { id, change }),
        (id(), any::<String>(), dates(), field_changes()).prop_map(
            |(folder, title, dates, custom_fields)| Request::CreateTask {
                folder,
                task: NewTask { title, dates: Some(dates), custom_fields, ..Default::default() },
            }
        ),
        (id(), any::<bool>(), task_query()).prop_map(|(id, descendants, query)| {
            Request::ListTasks { scope: TaskScope::Folder { id, descendants }, query }
        }),
        task_query().prop_map(|query| Request::ListTasks { scope: TaskScope::Account, query }),
        prop::collection::vec(id(), 1..9)
            .prop_map(|ids| Request::GetTasks { ids, fields: vec![TaskField::Recurrent] }),
        (prop::collection::vec(id(), 2..9), field_changes()).prop_map(|(ids, custom_fields)| {
            let change = BulkTaskChange { custom_fields, ..Default::default() };
            Request::UpdateTasks { ids, change }
        }),
        (id(), any::<(String, Option<bool>)>()).prop_map(|(id, (text, plain_text))| {
            Request::CreateComment {
                on: CommentTarget::Comment(id),
                comment: CommentText { text, plain_text },
            }
        }),
        (id(), any::<String>(), 0.0..24.0_f64).prop_map(|(task, comment, hours)| {
            Request::CreateTimelog {
                task,
                timelog: NewTimelog {
                    comment,
                    hours,
                    tracked_date: date(2026, 2, 10),
                    category_id: None,
                    plain_text: None,
                },
            }
        }),
        (id(), any::<String>(), metadata()).prop_map(|(parent, title, metadata)| {
            Request::CreateFolder { parent, folder: NewFolder { title, metadata } }
        }),
        (id(), any::<(Option<String>, Option<bool>)>()).prop_map(|(id, (title, restore))| {
            Request::UpdateFolder { id, change: FolderChange { title, restore } }
        }),
        (id(), "\\PC{1,20}").prop_map(|(id, file_name)| Request::UploadAttachment {
            to: UploadTarget::Task(id),
            file_name,
            source: PathBuf::from("/invented"),
        }),
    ]
}

proptest! {
    #[test]
    fn requests_survive_the_wire(request in request()) {
        let http = request.to_http().unwrap();
        prop_assert_eq!(Request::from_http(&http), Ok(request));
    }

    #[test]
    fn everything_sent_is_plain_ascii(request in request()) {
        let http = request.to_http().unwrap();
        let form = if let Body::Form(form) = &http.body { form.as_str() } else { "" };
        for text in [http.path.as_str(), http.query.as_str(), form] {
            prop_assert!(text.bytes().all(|byte| {
                byte.is_ascii_alphanumeric() || b"-_.~%&=/,".contains(&byte)
            }), "{}", text);
        }
    }

    #[test]
    fn choices_survive_double_encoding(choices: Vec<String>) {
        let change = CustomFieldChange::choices("X", &choices);
        let stored: api::wire::CustomFieldValue =
            serde_json::from_str(&serde_json::to_string(&change).unwrap()).unwrap();
        prop_assert_eq!(stored.choices(), Some(choices));
    }

    #[test]
    fn names_wrike_may_add_are_written_back_unchanged(name: String) {
        let json = serde_json::to_string(&name).unwrap();
        let group: StatusGroup = serde_json::from_str(&json).unwrap();
        prop_assert_eq!(serde_json::to_string(&group).unwrap(), json);
    }

    #[test]
    fn no_answer_causes_a_panic(status in 100_u16..600, body: Vec<u8>, header: String) {
        let response = HttpResponse {
            status,
            retry_after: Some(&header),
            date: Some(&header),
            body: &body,
        };
        let _ = all_tasks().read_response(response);
    }
}
