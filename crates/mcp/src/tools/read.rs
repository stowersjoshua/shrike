//! Tools that only look.

use std::collections::BTreeMap;

use markup::Document;
use model::dates_input::format_duration;
use model::{
    Approval, ApprovalStatus, Attachment, AttachmentId, Comment, FieldKind, Folder, FolderId,
    FolderKind, SearchHit, SearchQuery, SearchTarget, SyncPhase, TaskDetail, TaskId,
};
use serde_json::{Value, json};

use super::args::Args;
use super::query::by_status;
use super::show::{
    Column, GROUPS, LINK_KINDS, USUAL_COLUMNS, Writer, compact, every_column, hidden, read_folder,
    word,
};
use super::sight::{Sight, sorry};
use super::{Said, fit};
use crate::access::{Kind, Rule};
use crate::book;

/// Tasks that can be read as a whole at once.
const TASKS: usize = 20;
const COMMENTS: usize = 50;
/// Bytes of one description. A longer one is cut, and then cannot be replaced.
const LONGEST: usize = 40_000;

/// Of a search. Nobody reads that many.
const MOST_HITS: usize = 2000;

const PARTS: [&str; 7] =
    ["description", "comments", "files", "links", "subtasks", "followers", "approvals"];

pub(super) async fn get_status(sight: &Sight, args: Args) -> Said<Value> {
    args.done()?;
    let status = sight.backend().sync_status();
    let connection = match status.phase {
        SyncPhase::Idle => "up to date".to_owned(),
        SyncPhase::Syncing { .. } => "getting changes from Wrike".to_owned(),
        SyncPhase::Offline => "offline, with what was there last".to_owned(),
        SyncPhase::Throttled => "waiting, because Wrike asked for a pause".to_owned(),
        SyncPhase::NeedsSignIn => "the user has to sign in again".to_owned(),
        SyncPhase::Failed { message } => format!("failed: {message}"),
    };
    let writer = Writer::new(sight);
    let found = sight.tasks(None).await?;
    let access = sight.access();
    let mut rules = BTreeMap::new();
    for kind in Kind::ALL {
        let rule = match access.rule(kind) {
            Rule::Never => "no",
            Rule::Ask => "the user is asked",
            Rule::Allow => "yes",
        };
        rules.insert(kind.title(), rule);
    }
    let parts = [
        (access.descriptions, "descriptions"),
        (access.comments, "comments"),
        (access.files, "files"),
        (access.fields, "custom fields"),
    ];
    let unseen: Vec<&str> =
        parts.into_iter().filter(|(is_shown, _)| !is_shown).map(|(_, what)| what).collect();
    let paths = |folders: &Option<Vec<FolderId>>| {
        let folders = folders.as_ref()?.iter().filter(|id| sight.sees_folder(**id));
        let paths: Vec<String> = folders.map(|id| sight.path(*id)).collect();
        // An empty list would be left out, and then there would seem to be no limit.
        Some(if paths.is_empty() { json!("none that you can see") } else { json!(paths) })
    };
    Ok(compact(json!({
        "user": sight.catalog.me.map(|me| writer.person(me)),
        "now": sight.now.strftime("%Y-%m-%dT%H:%M %A").to_string(),
        "time_zone": sight.now.time_zone().iana_name(),
        "connection": connection,
        "last_in_step_with_wrike": status.last_success.map(|at| writer.time(at)),
        "first_sync_is_over": sight.was_synced().await?,
        "tasks": by_status(sight, &found.tasks),
        "not_kept_on_this_computer": sight.left_out(),
        "you_see": compact(json!({
            "folders": paths(&access.folders).unwrap_or(json!("all")),
            "only_tasks_of_the_user": access.only_mine.then_some(true),
            "not": unseen,
        })),
        "you_may_change": rules,
        "only_in": paths(&access.change_folders),
        "only_tasks_of_the_user": access.change_only_mine.then_some(true),
        "changes_left_this_hour": sight.host.room(&sight.client),
    })))
}

pub(super) async fn list_folders(sight: &Sight, mut args: Args) -> Said<Value> {
    let under = args.take("under").map(|folder| read_folder(sight, &folder)).transpose()?;
    let depth = args.count("depth", usize::MAX, usize::MAX)?;
    let text = args.text("text")?.map(|text| text.to_lowercase());
    let offset = args.count("offset", 0, usize::MAX)?;
    let limit = args.count("limit", 200, 1000)?;
    args.done()?;

    // The numbers would tell how many tasks there are that are not the user's.
    // Those of a snapshot would tell how many have moved to where it may not look.
    let is_hidden = sight.access().only_mine || (sight.is_limited() && sight.taken().is_some());
    let counts = match is_hidden {
        true => None,
        false => Some(sight.backend().folder_counts().await.map_err(|error| sorry(&error))?),
    };
    let roots = under.map_or_else(|| sight.roots(), |folder| vec![folder]);
    let mut found = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut open: Vec<(FolderId, usize)> = roots.into_iter().rev().map(|id| (id, 0)).collect();
    while let Some((id, level)) = open.pop() {
        if !sight.sees_folder(id) || !seen.insert(id) {
            continue;
        }
        let Some(folder) = sight.catalog.folders.get(&id) else { continue };
        if level < depth {
            open.extend(folder.children.iter().rev().map(|child| (*child, level + 1)));
        }
        if text.as_ref().is_some_and(|text| !folder.title.to_lowercase().contains(text)) {
            continue;
        }
        found.push(folder);
    }
    let total = found.len();
    let writer = Writer::new(sight);
    let rows = found.into_iter().skip(offset).take(limit).map(|folder| {
        let tasks = counts.as_ref().map(|counts| counts.get(&folder.id).copied().unwrap_or(0));
        folder_row(sight, &writer, folder, tasks)
    });
    let (rows, _) = fit(rows.collect());
    let next = offset.saturating_add(rows.len());
    let next = Some(next).filter(|next| *next < total && !rows.is_empty());
    Ok(compact(json!({ "total": total, "folders": rows, "next_offset": next })))
}

fn folder_row(
    sight: &Sight,
    writer: &Writer<'_>,
    folder: &Folder,
    open_tasks: Option<u32>,
) -> Value {
    let is_left_out = sight.is_left_out(folder.id);
    let mut row = json!({
        "id": folder.id.0,
        "path": sight.path(folder.id),
        // What is not kept here has no tasks here, which is not the same as having none.
        "open_tasks": open_tasks.filter(|_| !is_left_out),
        "not_kept_on_this_computer": is_left_out.then_some(true),
        "url": folder.permalink,
    });
    let row_of_kind = match &folder.kind {
        FolderKind::Folder => json!({ "is": "folder" }),
        FolderKind::Space => json!({ "is": "space" }),
        FolderKind::Project { status, start, end, owners } => json!({
            "is": "project",
            "status": status.map(|status| writer.status(status)),
            "start": start.map(|day| day.to_string()),
            "end": end.map(|day| day.to_string()),
            "owners": owners.iter().map(|id| writer.person(*id)).collect::<Vec<_>>(),
        }),
    };
    if let (Value::Object(row), Value::Object(more)) = (&mut row, row_of_kind) {
        row.extend(more);
    }
    compact(row)
}

pub(super) fn list_people(sight: &Sight, mut args: Args) -> Said<Value> {
    let text = args.text("text")?.unwrap_or_default().to_lowercase();
    let with_former = args.flag("include_former")?.unwrap_or(false);
    args.done()?;
    let mut people: Vec<_> = sight.catalog.contacts.values().collect();
    people.retain(|person| with_former || person.active);
    people.retain(|person| person.name.to_lowercase().contains(&text));
    people.sort_by_cached_key(|person| (person.name.to_lowercase(), person.id));
    let rows = people.into_iter().map(|person| {
        compact(json!({
            "id": person.id.0,
            "name": person.name,
            "is_user": (sight.catalog.me == Some(person.id)).then_some(true),
            "is_group": person.is_group.then_some(true),
            "former": (!person.active).then_some(true),
        }))
    });
    let (rows, left) = fit(rows.collect());
    let left = Some(left).filter(|left| *left > 0);
    Ok(compact(json!({ "people": rows, "left_out": left })))
}

pub(super) fn list_workflows(sight: &Sight, args: Args) -> Said<Value> {
    args.done()?;
    let mut workflows: Vec<_> = sight.catalog.workflows.values().collect();
    workflows.sort_by_key(|workflow| workflow.id);
    let rows = workflows.into_iter().map(|workflow| {
        let statuses = workflow.statuses.iter().filter_map(|id| sight.catalog.statuses.get(id));
        let statuses = statuses.map(|status| {
            compact(json!({
                "id": status.id.0,
                "name": status.name,
                "group": word(&GROUPS, status.group),
                "retired": status.hidden.then_some(true),
            }))
        });
        json!({ "name": workflow.name, "statuses": statuses.collect::<Vec<_>>() })
    });
    let (rows, left) = fit(rows.collect());
    let left = Some(left).filter(|left| *left > 0);
    Ok(compact(json!({ "workflows": rows, "left_out": left })))
}

pub(super) fn list_fields(sight: &Sight, mut args: Args) -> Said<Value> {
    let text = args.text("text")?.unwrap_or_default().to_lowercase();
    args.done()?;
    if !sight.access().fields {
        return Err(hidden("custom fields"));
    }
    let named = sight.fields();
    let fields = named.iter().filter(|field| field.name.to_lowercase().contains(&text));
    let rows = fields.filter_map(|named| {
        let field = sight.catalog.fields.get(&model::FieldId(named.id))?;
        let (kind, options) = match &field.kind {
            FieldKind::Text => ("text", None),
            FieldKind::Number { .. } => ("number", None),
            FieldKind::Percentage { .. } => ("percentage", None),
            FieldKind::Currency { .. } => ("currency", None),
            FieldKind::Date => ("date", None),
            FieldKind::Duration => ("duration", None),
            FieldKind::Checkbox => ("checkbox", None),
            FieldKind::Dropdown { options, .. } => ("one of the options", Some(options)),
            FieldKind::MultiSelect { options } => ("some of the options", Some(options)),
            FieldKind::Contacts => ("people", None),
            FieldKind::Other => ("calculated or unknown", None),
        };
        let options = options.map(|options| options.iter().map(|o| &o.value).collect::<Vec<_>>());
        let other = matches!(field.kind, FieldKind::Dropdown { allow_other: true, .. });
        let is_fixed = field.read_only || field.kind == FieldKind::Other;
        let currency = match &field.kind {
            FieldKind::Currency { code, .. } => Some(code),
            _ => None,
        };
        Some(compact(json!({
            "id": field.id.0,
            "name": field.title,
            "kind": kind,
            "currency": currency,
            "options": options,
            "accepts_other_text": other.then_some(true),
            "read_only": is_fixed.then_some(true),
        })))
    });
    let (rows, left) = fit(rows.collect());
    let left = Some(left).filter(|left| *left > 0);
    Ok(compact(json!({ "fields": rows, "left_out": left })))
}

/// How texts are written that have a format.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Format {
    Text,
    Html,
}

impl Format {
    fn write(self, markup: &str) -> String {
        let document = Document::parse(markup);
        match self {
            Self::Text => document.plain_text(),
            Self::Html => document.to_html(),
        }
    }
}

pub(super) async fn get_tasks(sight: &Sight, mut args: Args) -> Said<Value> {
    let ids = args.needed_ids("ids", TASKS)?;
    let format = match args.text("format")?.as_deref() {
        None | Some("text") => Format::Text,
        Some("html") => Format::Html,
        Some(_) => return Err("format has to be text or html.".to_owned()),
    };
    let parts = args.texts("parts")?;
    if let Some(wrong) = parts.iter().find(|part| !PARTS.contains(&part.as_str())) {
        return Err(format!("There is no part “{wrong}”. There are {}.", PARTS.join(", ")));
    }
    let comments = args.count("comments", COMMENTS, 500)?;
    args.done()?;
    let wants = |part: &str| parts.is_empty() || parts.iter().any(|wanted| wanted == part);

    let mut writer = Writer::new(sight);
    let (mut rows, mut missing) = (Vec::new(), Vec::new());
    let unread = sight.unread(&ids.iter().copied().map(TaskId).collect::<Vec<_>>()).await?;
    for id in ids {
        match sight.detail(TaskId(id)).await {
            Ok(detail) => {
                let shape = (format, unread.contains(&detail.task.id));
                rows.push(whole_task(sight, &mut writer, &detail, shape, comments, &wants));
            }
            Err(_) => missing.push(id),
        }
    }
    let all = rows.len();
    let (rows, left) = fit(rows);
    let note = (left > 0).then(|| {
        format!("Only {} of {all} tasks fit into one answer. Ask for the others.", rows.len())
    });
    Ok(compact(json!({
        "tasks": rows,
        "not_found": missing,
        "note": note,
        "folders": writer.folders(),
    })))
}

fn whole_task(
    sight: &Sight,
    writer: &mut Writer<'_>,
    detail: &TaskDetail,
    (format, is_unread): (Format, bool),
    most_comments: usize,
    wants: &impl Fn(&str) -> bool,
) -> Value {
    let access = sight.access();
    let mut columns = every_column();
    columns.retain(|column| !matches!(column, Column::Links | Column::Parents));
    let mut row = writer.task(&detail.task, &columns, &[]);
    let few = |task: &model::Task| json!({ "id": task.id.0, "title": task.title });
    row["parents"] = json!(detail.parents.iter().map(few).collect::<Vec<_>>());
    // Descriptions come last after signing in. Until then, an empty one means nothing.
    let is_unread = is_unread && access.descriptions;
    if wants("description") && access.descriptions {
        let text = format.write(&detail.description);
        if text.len() > LONGEST {
            row["description"] = json!(&text[..text.floor_char_boundary(LONGEST)]);
            row["description_is_cut"] = json!(true);
        } else {
            row["description"] = json!(text);
            // Whoever has read only the text would delete links, pictures and tables unseen.
            let version =
                (format == Format::Html && !is_unread).then(|| book::version(&detail.description));
            row["description_version"] = json!(version);
        }
    }
    if wants("subtasks") {
        let subtasks = detail.subtasks.iter();
        row["subtasks"] =
            json!(subtasks.map(|task| writer.task(task, &USUAL_COLUMNS, &[])).collect::<Vec<_>>());
    }
    if wants("links") {
        let links = detail.links.iter().map(|(link, other)| {
            let is_before = link.successor == detail.task.id;
            compact(json!({
                "link": link.id.0,
                "this_task": if is_before { "waits for" } else { "holds up" },
                "task": other.id.0,
                "title": other.title,
                "kind": word(&LINK_KINDS, link.kind),
                "lag": Some(link.lag).filter(|lag| *lag != 0).map(format_duration),
            }))
        });
        row["links"] = json!(links.collect::<Vec<_>>());
    }
    if wants("followers") {
        let followers = detail.followers.iter().map(|id| writer.person(*id));
        row["followers"] = json!(followers.collect::<Vec<_>>());
    }
    if wants("comments") && access.comments {
        let earlier = detail.comments.len().saturating_sub(most_comments);
        row["earlier_comments"] = json!(Some(earlier).filter(|earlier| *earlier > 0));
        let comments = detail.comments.iter().skip(earlier);
        row["comments"] =
            json!(comments.map(|one| comment(sight, writer, one, format)).collect::<Vec<_>>());
    } else if let Value::Object(row) = &mut row {
        // This is the number from here on, and the list would have had them.
        row.retain(|key, _| key != "comments" || access.comments);
    }
    if wants("files") && access.files {
        let files = detail.attachments.iter().map(|one| file(writer, one));
        row["files"] = json!(files.collect::<Vec<_>>());
    }
    if wants("approvals") {
        let approvals = detail.approvals.iter().map(|one| approval(writer, one));
        row["approvals"] = json!(approvals.collect::<Vec<_>>());
    }
    let sees_all = !detail.complete && (access.comments || access.files);
    let is_incomplete = sees_all && (wants("comments") || wants("files") || wants("approvals"));
    if is_unread && wants("description") {
        row["description_is_missing"] = json!(
            "Shrike has not read the description from Wrike yet. That does not mean that there is \
             none."
        );
    }
    if is_incomplete {
        row["incomplete"] = json!(
            "Nobody has opened this task in Shrike yet, so older comments, files and approvals may \
             be missing here. If they matter, ask the user to open it."
        );
    }
    compact(row)
}

fn comment(sight: &Sight, writer: &Writer<'_>, comment: &Comment, format: Format) -> Value {
    let is_mine = comment.author.is_some() && comment.author == sight.catalog.me;
    compact(json!({
        "id": comment.id.0,
        "by": comment.author.map(|id| writer.person(id)),
        "is_of_the_user": is_mine.then_some(true),
        "at": writer.time(comment.created),
        "text": format.write(&comment.markup),
        "answers": comment.reply_to.map(|id| id.0),
        "was_changed": comment.edited.then_some(true),
        "not_sent_yet": (comment.sync != model::SyncState::Synced).then_some(true),
    }))
}

fn file(writer: &Writer<'_>, file: &Attachment) -> Value {
    compact(json!({
        "id": file.id.0,
        "name": file.name,
        "type": file.content_type,
        "bytes": file.size,
        "by": file.author.map(|id| writer.person(id)),
        "at": writer.time(file.created),
        "version": Some(file.version).filter(|version| *version > 1),
    }))
}

fn approval(writer: &Writer<'_>, approval: &Approval) -> Value {
    let status = |status: ApprovalStatus| match status {
        ApprovalStatus::Draft => "draft",
        ApprovalStatus::Pending => "pending",
        ApprovalStatus::Approved => "approved",
        ApprovalStatus::Rejected => "rejected",
        ApprovalStatus::Canceled => "canceled",
    };
    let decisions = approval.decisions.iter();
    let decisions = decisions.map(|(who, what)| (writer.person(*who), json!(status(*what))));
    compact(json!({
        "title": approval.title,
        "status": status(approval.status),
        "due": approval.due.map(|day| day.to_string()),
        "decisions": Value::Object(decisions.collect()),
    }))
}

pub(super) async fn search(sight: &Sight, mut args: Args) -> Said<Value> {
    let text = args.needed_text("text")?;
    let limit = args.count("limit", 30, 200)?;
    args.done()?;
    let access = sight.access().clone();
    // What is hidden must not push out what is not.
    let sees_all = !sight.is_limited() && access.descriptions && access.comments && access.files;
    let most = if sees_all { MOST_HITS } else { usize::MAX };
    let ask = |full_text| {
        let query = SearchQuery { text: text.clone(), limit: most, full_text };
        sight.backend().search(query)
    };
    let mut hits = ask(false).await.map_err(|error| sorry(&error))?;
    if access.descriptions || access.comments || access.files {
        let by_title: std::collections::HashSet<SearchTarget> =
            hits.iter().map(|hit| hit.target).collect();
        let more = ask(true).await.map_err(|error| sorry(&error))?;
        // That something was found in a text that is hidden would tell what is in it.
        hits.extend(more.into_iter().filter(|hit| match hit.target {
            SearchTarget::Task(_) => access.descriptions && !by_title.contains(&hit.target),
            SearchTarget::Comment(..) => access.comments,
            SearchTarget::Attachment(..) => access.files,
            SearchTarget::Folder(_) => false,
        }));
    }
    let ids: Vec<TaskId> = hits.iter().filter_map(|hit| task_of(hit.target)).collect();
    let tasks = sight.listed(&ids).await?;
    let mut writer = Writer::new(sight);
    let mut rows = Vec::new();
    for hit in hits {
        let SearchHit { target, title, excerpt, .. } = hit;
        let row = match target {
            SearchTarget::Folder(id) if sight.sees_folder(id) => {
                json!({ "folder": id.0, "path": sight.path(id) })
            }
            SearchTarget::Folder(_) => continue,
            SearchTarget::Task(id)
            | SearchTarget::Comment(id, _)
            | SearchTarget::Attachment(id, _) => {
                let Some(task) = tasks.get(&id) else { continue };
                let mut row = json!({
                    "task": id.0,
                    "title": task.title,
                    "status": writer.status(task.status),
                    "folders": writer.in_folders(&task.folders),
                });
                if !matches!(target, SearchTarget::Attachment(..)) {
                    row["excerpt"] = json!(excerpt);
                }
                match target {
                    SearchTarget::Comment(_, comment) => row["comment"] = json!(comment.0),
                    SearchTarget::Attachment(_, file) => {
                        row["file"] = json!(file.0);
                        // Some backends tell the name with the text that was found.
                        row["file_name"] = json!(excerpt.as_ref().unwrap_or(&title));
                    }
                    _ => {}
                }
                row
            }
        };
        rows.push(compact(row));
    }
    let total = rows.len();
    let (rows, _) = fit(rows.into_iter().take(limit).collect());
    let more = (total >= most).then_some("There is more than this. Use more words.");
    Ok(compact(json!({ "total": total, "note": more, "found": rows, "folders": writer.folders() })))
}

fn task_of(target: SearchTarget) -> Option<TaskId> {
    match target {
        SearchTarget::Task(id) | SearchTarget::Comment(id, _) | SearchTarget::Attachment(id, _) => {
            Some(id)
        }
        SearchTarget::Folder(_) => None,
    }
}

pub(super) async fn get_file(sight: &Sight, mut args: Args) -> Said<Value> {
    let task = TaskId(args.needed_id("task")?);
    let file = AttachmentId(args.needed_id("file")?);
    args.done()?;
    if !sight.access().files {
        return Err(hidden("files"));
    }
    let detail = sight.detail(task).await?;
    let known = detail.attachments.iter().find(|one| one.id == file);
    let known = known.ok_or_else(|| format!("Task {} has no file {}.", task.0, file.0))?;
    let path = sight.backend().attachment_file(file).await.map_err(|error| sorry(&error))?;
    Ok(compact(json!({
        "name": known.name,
        "type": known.content_type,
        "path": path,
        "note": "This is a copy. Read it soon, and do not change it: it is deleted when nobody \
                 needs it, and changes do not reach Wrike.",
    })))
}
