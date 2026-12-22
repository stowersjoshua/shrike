use std::collections::BTreeMap;
use std::time::Duration;

use api::request::{
    CommentQuery, ContactField, FolderQuery, FolderScope, Item, SortOrder, SpaceField, SpaceQuery,
    TaskQuery, TaskScope, TaskSort, TimelogField, TimelogQuery, TimelogScope,
};
use api::wire::{self, ItemScope};
use api::{DateOrTime, DateRange, ErrorCode, Id, InstantRange, LocalRange, NetError};
use api::{Page, Reply, Request};
use jiff::Timestamp;
use jiff::civil::DateTime;

use crate::build::COLORS;
use crate::table::{Row, Table};
use crate::world::{Access, FolderRow, Kind, TaskRow, World, add, forbidden, gone, invalid};
use crate::world::{not_allowed, refuse};
use crate::{Quirks, Rng, text};

/// Older versions of tasks that lists still show, with the time until which they do.
/// `None` stands for "did not exist yet".
pub(crate) type Hidden = BTreeMap<Id, Vec<(Timestamp, Option<TaskRow>)>>;

/// Answers the requests that change nothing.
pub(crate) struct Reader<'a> {
    pub world: &'a World,
    pub quirks: &'a Quirks,
    pub hidden: &'a Hidden,
    pub now: Timestamp,
    pub rng: Rng,
    /// Other users see everything, so that tests can use them freely.
    pub sees_all: bool,
}

/// A good answer, and the bytes to save for a download.
pub(crate) type Answered = Result<(Reply, Option<Vec<u8>>), NetError>;

impl Reader<'_> {
    pub fn answer(&mut self, request: &Request) -> Answered {
        let reply = match request {
            Request::DownloadAttachment { id, .. } => return self.download(id, false),
            Request::DownloadPreview { id, .. } => return self.download(id, true),
            _ => self.reply(request)?,
        };
        Ok((reply, None))
    }

    fn reply(&mut self, request: &Request) -> Result<Reply, NetError> {
        let world = self.world;
        Ok(match request {
            Request::GetAccount { fields } => Reply::Account(Box::new(self.account(fields))),
            Request::ListContacts(query) => {
                let deleted = |contact: &wire::Contact| contact.deleted == Some(true);
                let wanted = |contact: &&wire::Contact| {
                    if query.me {
                        return contact.id == world.me;
                    }
                    match query.deleted {
                        Some(wanted) => deleted(contact) == wanted,
                        None => self.quirks.contacts_include_deleted || !deleted(contact),
                    }
                };
                let contacts = world.contacts.iter().filter(wanted);
                Reply::Contacts(contacts.map(|row| contact(row, &query.fields)).collect())
            }
            Request::GetContacts { ids, fields } => {
                let rows = self.by_id(Kind::Contact, ids, &world.contacts)?;
                Reply::Contacts(rows.into_iter().map(|row| contact(row, fields)).collect())
            }
            Request::ListWorkflows { space } => {
                self.check_space(space.as_ref())?;
                let rows = world.workflows.iter().filter(|row| row.space == *space);
                Reply::Workflows(rows.map(|row| row.wire.clone()).collect())
            }
            Request::ListCustomFields { space } => {
                self.check_space(space.as_ref())?;
                let wanted = |row: &&wire::CustomField| match space {
                    Some(space) => {
                        row.space_id.as_ref() == Some(space)
                            || row.added_to_spaces.iter().flatten().any(|id| id == space)
                    }
                    None => true,
                };
                Reply::CustomFields(world.custom_fields.iter().filter(wanted).cloned().collect())
            }
            Request::ListCustomItemTypes { space, with_deleted } => {
                self.check_space(space.as_ref())?;
                let types = world.item_types.iter().filter(|row| {
                    row.space_id == *space && (*with_deleted || row.is_deleted != Some(true))
                });
                Reply::CustomItemTypes(types.cloned().collect())
            }
            Request::ListColors => Reply::Colors(
                COLORS
                    .iter()
                    .map(|(name, hex)| wire::Color {
                        name: (*name).into(),
                        hex: Some((*hex).into()),
                    })
                    .collect(),
            ),
            Request::ListSpaces(query) => Reply::Spaces(self.spaces(query)),
            Request::ListFolders { scope, query } => self.folders(scope, query)?,
            Request::GetFolders { ids, fields } => {
                let rows = self.by_id(Kind::Folder, ids, &world.folders)?;
                for row in &rows {
                    self.readable_folder(row)?;
                }
                let folders = rows.into_iter().map(|row| world.full_folder(row, fields));
                Reply::Folders(Page::whole(folders.collect()))
            }
            Request::ListTasks { scope, query } => Reply::Tasks(self.tasks(scope, query)?),
            Request::GetTasks { ids, fields } => {
                let rows = self.by_id(Kind::Task, ids, &world.tasks)?;
                for row in &rows {
                    self.readable_task(row)?;
                }
                let tasks = rows.into_iter().map(|row| world.full_task(row, fields)).collect();
                Reply::Tasks(Page::whole(tasks))
            }
            Request::ListDependencies { of } => {
                self.check_item(of)?;
                if let Item::Folder(id) = of
                    && world.folders.get(id).is_none_or(|row| row.project.is_none())
                {
                    return Err(refuse(400, ErrorCode::InvalidRequest, "A project is expected"));
                }
                let (Item::Task(id) | Item::Folder(id)) = of;
                let touches = |row: &&wire::Dependency| {
                    row.predecessor_id.as_ref() == Some(id) || row.successor_id.as_ref() == Some(id)
                };
                Reply::Dependencies(world.dependencies.iter().filter(touches).cloned().collect())
            }
            Request::GetDependencies { ids } => {
                Reply::Dependencies(self.copies(Kind::Dependency, ids, &world.dependencies)?)
            }
            Request::ListRecentComments(query) => {
                let day = Duration::from_secs(86_400);
                let range = query.created_date.unwrap_or_else(|| InstantRange {
                    start: self.now.checked_sub(day * 7).ok(),
                    end: None,
                });
                self.check_window(range, 7 * 86_400)?;
                let mut rows: Vec<_> = world
                    .comments
                    .iter()
                    .filter(|row| within(row.created_date, range))
                    .filter(|row| self.sees_item(row.task_id.as_ref(), row.folder_id.as_ref()))
                    .filter(|row| is_wanted(row, &query.types))
                    .collect();
                // The newest are kept, so a client that ignores the limit loses old ones.
                rows.sort_by_key(|row| std::cmp::Reverse(row.created_date));
                rows.truncate(query.limit.unwrap_or(1000) as usize);
                let show_type = !query.fields.is_empty();
                let plain_text = query.plain_text == Some(true);
                let rows = rows.into_iter().map(|row| comment(row, show_type, plain_text));
                Reply::Comments(rows.collect())
            }
            Request::ListComments { of, query } => {
                self.check_item(of)?;
                let wanted = |row: &&wire::Comment| {
                    belongs(row.task_id.as_ref(), row.folder_id.as_ref(), of)
                        && is_wanted(row, &query.types)
                        && (self.quirks.replies_in_item_comments || row.root_comment_id.is_none())
                };
                let rows = world.comments.iter().filter(wanted).collect();
                Reply::Comments(self.shuffled_comments(rows, query))
            }
            Request::ListReplies { comment } => {
                self.by_id(Kind::Comment, std::slice::from_ref(comment), &world.comments)?;
                let is_reply = |row: &&wire::Comment| row.root_comment_id.as_ref() == Some(comment);
                let rows = world.comments.iter().filter(is_reply).collect();
                Reply::Comments(self.shuffled_comments(rows, &CommentQuery::default()))
            }
            Request::GetComments { ids, query } => {
                let rows = self.by_id(Kind::Comment, ids, &world.comments)?;
                for row in &rows {
                    if !self.sees_item(row.task_id.as_ref(), row.folder_id.as_ref()) {
                        return Err(self.no_access(Kind::Comment));
                    }
                }
                Reply::Comments(self.shuffled_comments(rows, query))
            }
            Request::ListRecentAttachments { created, versions } => {
                self.check_window(*created, 31 * 86_400 - 1)?;
                let rows = world.attachments.iter().map(|row| &row.wire).filter(|row| {
                    within(row.created_date, *created)
                        && (*versions || row.current_attachment_id.is_none())
                        && self.sees_item(row.task_id.as_ref(), row.folder_id.as_ref())
                });
                Reply::Attachments(rows.cloned().collect())
            }
            Request::ListAttachments { of, versions } => {
                self.check_item(of)?;
                let rows = world.attachments.iter().map(|row| &row.wire).filter(|row| {
                    belongs(row.task_id.as_ref(), row.folder_id.as_ref(), of)
                        && (*versions || row.current_attachment_id.is_none())
                });
                Reply::Attachments(rows.cloned().collect())
            }
            Request::GetAttachments { ids, versions } => {
                let rows = self.by_id(Kind::Attachment, ids, &world.attachments)?;
                let mut files: Vec<wire::Attachment> = Vec::new();
                for row in rows {
                    self.readable_attachment(&row.wire)?;
                    let same_file = |other: &&wire::Attachment| {
                        other.id == row.wire.id
                            || (*versions && other.origin_version_id == row.wire.origin_version_id)
                    };
                    for file in world.attachments.iter().map(|row| &row.wire).filter(same_file) {
                        if !files.iter().any(|known| known.id == file.id) {
                            files.push(file.clone());
                        }
                    }
                }
                Reply::Attachments(files)
            }
            Request::GetAttachmentUrl { id } => {
                self.attachment(id)?;
                Reply::AttachmentUrls(vec![wire::AttachmentUrl {
                    url: format!("https://storage.wrike.example/attachments/{id}"),
                    playlist_url: None,
                }])
            }
            Request::ListRecentApprovals(query) => {
                let decided = |row: &wire::Approval, id: &Id, pending: bool| {
                    row.decisions.iter().flatten().any(|decision| {
                        decision.approver_id.as_ref() == Some(id)
                            && (!pending || decision.status == Some(wire::ApprovalStatus::Pending))
                    })
                };
                let wanted = |row: &&wire::Approval| {
                    let statuses = &query.statuses;
                    (statuses.is_empty()
                        || row.status.as_ref().is_some_and(|status| statuses.contains(status)))
                        && query.updated_date.is_none_or(|range| within(row.updated_date, range))
                        && any(&query.approvers, |id| decided(row, id, false))
                        && any(&query.pending_approvers, |id| decided(row, id, true))
                        && self.sees_item(row.task_id.as_ref(), row.folder_id.as_ref())
                };
                let rows = world.approvals.iter().filter(wanted).collect();
                let page = self.page(rows, query.page_size, query.next_page_token.as_deref())?;
                Reply::Approvals(copied(page))
            }
            Request::ListApprovals { of } => {
                self.check_item(of)?;
                let rows = world
                    .approvals
                    .iter()
                    .filter(|row| belongs(row.task_id.as_ref(), row.folder_id.as_ref(), of));
                Reply::Approvals(Page::whole(rows.cloned().collect()))
            }
            Request::GetApprovals { ids } => {
                Reply::Approvals(Page::whole(self.copies(Kind::Approval, ids, &world.approvals)?))
            }
            Request::ListTimelogs { scope, query } => Reply::Timelogs(self.timelogs(scope, query)?),
            Request::GetTimelogs { ids, plain_text } => {
                let rows = self.by_id(Kind::Timelog, ids, &world.timelogs)?;
                for row in &rows {
                    if !self.sees_item(row.task_id.as_ref(), None) {
                        return Err(self.no_access(Kind::Timelog));
                    }
                }
                let rows = rows.into_iter().map(|row| timelog(row, &[], *plain_text));
                Reply::Timelogs(Page::whole(rows.collect()))
            }
            Request::ListTimelogCategories => {
                Reply::TimelogCategories(world.categories.iter().cloned().collect())
            }
            Request::ListWorkSchedules { with_users } => {
                self.check_schedules()?;
                let rows = world.schedules.iter().cloned().map(|mut row| {
                    row.user_ids = row.user_ids.filter(|_| *with_users);
                    row
                });
                Reply::WorkSchedules(rows.collect())
            }
            Request::ListScheduleExclusions { schedule, range } => {
                self.check_schedules()?;
                world.check(Kind::Schedule, schedule, self.quirks)?;
                let rows = world.exclusions.iter().filter(|row| {
                    row.schedule == *schedule
                        && overlaps(row.wire.from_date, row.wire.to_date, *range)
                });
                Reply::ScheduleExclusions(rows.map(|row| row.wire.clone()).collect())
            }
            Request::ListUserExclusions(query) => {
                self.check_schedules()?;
                for id in &query.user_ids {
                    world.check(Kind::Contact, id, self.quirks)?;
                }
                let rows = world.user_exclusions.iter().filter(|row| {
                    any(&query.user_ids, |id| row.user_id.as_ref() == Some(id))
                        && query
                            .date_range
                            .is_none_or(|range| overlaps(row.from_date, row.to_date, range))
                });
                Reply::UserExclusions(rows.cloned().collect())
            }
            // `Sim` sends every other request to the writer.
            _ => return Err(refuse(404, ErrorCode::MethodNotFound, "Method not found")),
        })
    }

    fn account(&self, fields: &[api::request::AccountField]) -> wire::Account {
        use api::request::AccountField as F;
        let mut account = self.world.account.clone();
        for field in fields {
            match field {
                F::Metadata => account.metadata = Some(vec![]),
                F::CustomFields => account.custom_fields = Some(vec![]),
                F::Subscription => {
                    account.subscription = Some(wire::Subscription {
                        kind: Some("Business".into()),
                        paid: Some(true),
                        suspended: Some(false),
                        user_limit: Some(50),
                    });
                }
            }
        }
        account
    }

    fn spaces(&self, query: &SpaceQuery) -> Vec<wire::Space> {
        let world = self.world;
        let is_member = |space: &wire::Space| {
            space.members.iter().flatten().any(|member| member.id == world.me)
        };
        world
            .spaces
            .iter()
            .filter(|space| query.with_archived == Some(true) || space.archived != Some(true))
            .filter(|space| query.user_is_member.is_none_or(|wanted| is_member(space) == wanted))
            .filter(|space| self.sees_folder(&space.id))
            .filter(|space| world.folders.get(&space.id).is_some_and(|row| !row.is_deleted()))
            .cloned()
            .map(|mut space| {
                if !query.fields.contains(&SpaceField::Members) {
                    space.members = None;
                }
                if !query.fields.contains(&SpaceField::WorkScheduleId) {
                    space.work_schedule_id = None;
                }
                space
            })
            .collect()
    }

    fn folders(&self, scope: &FolderScope, query: &FolderQuery) -> Result<Reply, NetError> {
        let world = self.world;
        let base = match scope {
            FolderScope::Account => None,
            FolderScope::Space(id) => {
                self.check_space(Some(id))?;
                Some(id)
            }
            FolderScope::Folder(id) => {
                world.check(Kind::Folder, id, self.quirks)?;
                Some(id)
            }
        };
        let base = base.and_then(|id| world.folders.get(id));
        if let Some(base) = base {
            self.readable_folder(base)?;
            if matches!(scope, FolderScope::Folder(_)) && query.deleted.is_some() {
                return Err(invalid("Parameter 'deleted' is not allowed here"));
            }
        }
        let mut rows: Vec<&FolderRow> = match (base, query.descendants) {
            (Some(base), Some(false)) => {
                base.children.iter().filter_map(|id| world.folders.get(id)).collect()
            }
            (Some(base), _) => {
                let below = self.folders_below(base, true);
                world.folders.iter().filter(|row| self.is_marked(&below, &row.id)).collect()
            }
            (None, Some(false)) => {
                let root = world.folders.get(&world.root).into_iter();
                root.flat_map(|row| &row.children).filter_map(|id| world.folders.get(id)).collect()
            }
            (None, _) => world.folders.iter().collect(),
        };
        if !self.quirks.subtree_lists_itself {
            rows.retain(|row| base.is_none_or(|base| base.id != row.id));
        }
        rows.retain(|row| {
            query.deleted.is_none_or(|wanted| row.is_deleted() == wanted)
                && self.sees_folder(&row.id)
        });
        if query.is_tree() {
            return Ok(Reply::FolderTree(
                rows.into_iter().map(|row| world.folder_node(row)).collect(),
            ));
        }
        let title = query.title.as_deref().map(str::to_lowercase);
        rows.retain(|row| {
            !matches!(row.scope, ItemScope::WsRoot | ItemScope::RbRoot)
                && query.project.is_none_or(|wanted| row.project.is_some() == wanted)
                && query.updated_date.is_none_or(|range| within(Some(row.updated), range))
                && title.as_ref().is_none_or(|title| row.title.to_lowercase().contains(title))
                && query.permalink.as_ref().is_none_or(|link| is_link_to(link, row.number))
        });
        let page = self.page(rows, query.page_size, query.next_page_token.as_deref())?;
        let folder = |row| world.listed_folder(row, &query.fields, self.quirks);
        Ok(Reply::Folders(Page {
            items: page.items.into_iter().map(folder).collect(),
            next_page_token: page.next_page_token,
        }))
    }

    fn tasks(&self, scope: &TaskScope, query: &TaskQuery) -> Result<Page<wire::Task>, NetError> {
        let world = self.world;
        let base = match scope {
            TaskScope::Account => None,
            TaskScope::Space { id, descendants } => {
                self.check_space(Some(id))?;
                Some((id, *descendants))
            }
            TaskScope::Folder { id, descendants } => {
                world.check(Kind::Folder, id, self.quirks)?;
                Some((id, *descendants))
            }
        };
        let base = base.and_then(|(id, descendants)| Some((world.folders.get(id)?, descendants)));
        if let Some((base, _)) = base {
            self.readable_folder(base)?;
        }
        let below = base.map(|(base, descendants)| self.folders_below(base, descendants));
        let mut known = vec![None; world.tasks.places()];
        let title = query.title.as_deref().map(str::to_lowercase);
        let filter = |row: &TaskRow| {
            title.as_ref().is_none_or(|title| row.title.to_lowercase().contains(title))
                && query.permalink.as_ref().is_none_or(|link| is_link_to(link, row.number))
                && (query.status.is_empty() || query.status.contains(&row.group))
                && any(&query.custom_statuses, |id| row.status == *id)
                && any(&query.authors, |id| row.authors.contains(id))
                && any(&query.responsibles, |id| row.responsibles.contains(id))
                && query.metadata.as_ref().is_none_or(|wanted| {
                    row.metadata.iter().any(|entry| {
                        entry.key == wanted.key
                            && (wanted.value.is_none() || entry.value == wanted.value)
                    })
                })
                && query.start_date.is_none_or(|range| within_local(row.dates.start, range))
                && query.due_date.is_none_or(|range| within_local(row.dates.due, range))
                && query.created_date.is_none_or(|range| within(Some(row.created), range))
                && query.updated_date.is_none_or(|range| within(Some(row.updated), range))
                && query.completed_date.is_none_or(|range| within(row.completed, range))
        };
        let mut rows = Vec::new();
        for place in 0..world.tasks.places() {
            let Some(row) = self.listed_row(place) else { continue };
            // The cheap test for most delta queries comes first.
            if !filter(row) {
                continue;
            }
            let in_scope = match &below {
                Some(below) => self.is_in(row, below, query.sub_tasks, &mut known),
                None => row.bin.is_none() && (query.sub_tasks || row.supers.is_empty()),
            };
            if in_scope && self.sees_task(row) {
                rows.push(row);
            }
        }
        self.sort(&mut rows, query);
        let has_size = query.page_size.is_some() || query.next_page_token.is_some();
        let mut page = if has_size {
            self.page(rows, query.page_size, query.next_page_token.as_deref())?
        } else {
            self.page(rows, Some(1000), None)?
        };
        if !has_size && !self.quirks.token_without_page_size {
            page.next_page_token = None;
        }
        let plain_text = query.plain_text_custom_fields == Some(true);
        let task = |row| world.listed_task(row, &query.fields, plain_text);
        Ok(Page {
            items: page.items.into_iter().map(task).collect(),
            next_page_token: page.next_page_token,
        })
    }

    fn sort(&self, rows: &mut [&TaskRow], query: &TaskQuery) {
        use std::cmp::Reverse;
        let Some(field) = query.sort_field else {
            if self.quirks.unsorted_tasks_newest_first {
                rows.sort_by_key(|row| Reverse(row.updated));
            }
            return;
        };
        if query.sort_order == Some(SortOrder::Descending) {
            rows.reverse();
        }
        match field {
            TaskSort::CreatedDate => rows.sort_by_key(|row| row.created),
            TaskSort::UpdatedDate | TaskSort::LastAccessDate => {
                rows.sort_by_key(|row| row.updated);
            }
            TaskSort::CompletedDate => rows.sort_by_key(|row| row.completed),
            TaskSort::DueDate => rows.sort_by_key(|row| row.dates.due),
            TaskSort::Status => rows.sort_by(|a, b| a.group.as_str().cmp(b.group.as_str())),
            TaskSort::Importance => rows.sort_by_key(|row| match row.importance {
                wire::Importance::Low => 0,
                wire::Importance::High => 2,
                _ => 1,
            }),
            TaskSort::Title => rows.sort_by(|a, b| a.title.cmp(&b.title)),
        }
        // Reversed twice, items with the same value stay in order of creation.
        if query.sort_order == Some(SortOrder::Descending) {
            rows.reverse();
        }
    }

    /// The row that lists show, which can be older than the truth.
    fn listed_row(&self, place: usize) -> Option<&TaskRow> {
        let row = self.world.tasks.at(place)?;
        if self.hidden.is_empty() {
            return Some(row);
        }
        let old =
            self.hidden.get(&row.id).into_iter().flatten().find(|(until, _)| *until > self.now);
        old.map_or(Some(row), |(_, row)| row.as_ref())
    }

    /// Marks, by place, the folder and, if asked, all folders below it.
    fn folders_below(&self, base: &FolderRow, descendants: bool) -> Vec<bool> {
        let folders = &self.world.folders;
        let mut marked = vec![false; folders.places()];
        let mut open = vec![&base.id];
        while let Some(id) = open.pop() {
            let Some(place) = folders.place(id) else { continue };
            if !std::mem::replace(&mut marked[place], true) && descendants {
                open.extend(folders.at(place).into_iter().flat_map(|row| &row.children));
            }
        }
        marked
    }

    fn is_marked(&self, marked: &[bool], id: &Id) -> bool {
        self.world.folders.place(id).is_some_and(|place| marked[place])
    }

    /// Whether a task is directly in one of the marked folders or, if asked, below such a task.
    fn is_in(
        &self,
        row: &TaskRow,
        marked: &[bool],
        sub_tasks: bool,
        known: &mut Vec<Option<bool>>,
    ) -> bool {
        let direct = row.parents.iter().any(|id| self.is_marked(marked, id));
        if !sub_tasks {
            let is_subtask = !row.supers.is_empty();
            return direct && !(is_subtask && self.quirks.subtasks_in_folder_need_asking);
        }
        if direct {
            return true;
        }
        row.supers.iter().any(|id| {
            let Some(place) = self.world.tasks.place(id) else { return false };
            if let Some(answer) = known[place] {
                return answer;
            }
            let above = self.listed_row(place);
            let answer = above.is_some_and(|above| self.is_in(above, marked, true, known));
            known[place] = Some(answer);
            answer
        })
    }

    fn timelogs(
        &self,
        scope: &TimelogScope,
        query: &TimelogQuery,
    ) -> Result<Page<wire::Timelog>, NetError> {
        let world = self.world;
        let mut below = None;
        match scope {
            TimelogScope::Account => {}
            TimelogScope::Task(id) => self.check_item(&Item::Task(id.clone()))?,
            TimelogScope::Contact(id) => world.check(Kind::Contact, id, self.quirks)?,
            TimelogScope::Folder(id) => {
                self.check_item(&Item::Folder(id.clone()))?;
                let base = world.folders.get(id);
                let descendants = query.descendants != Some(false);
                below = base.map(|base| self.folders_below(base, descendants));
            }
        }
        let mut known = vec![None; world.tasks.places()];
        let mut rows: Vec<&wire::Timelog> = Vec::new();
        for row in world.timelogs.iter() {
            let task = row.task_id.as_ref().and_then(|id| world.tasks.get(id));
            let in_scope = match scope {
                TimelogScope::Account => true,
                TimelogScope::Task(id) => row.task_id.as_ref() == Some(id),
                TimelogScope::Contact(id) => row.user_id.as_ref() == Some(id),
                TimelogScope::Folder(_) => below
                    .as_ref()
                    .zip(task)
                    .is_some_and(|(below, task)| self.is_in(task, below, true, &mut known)),
            };
            if in_scope
                && (!query.me || row.user_id.as_ref() == Some(&world.me))
                && query.created_date.is_none_or(|range| within(row.created_date, range))
                && query.updated_date.is_none_or(|range| within(row.updated_date, range))
                && query.tracked_date.is_none_or(|range| {
                    within_local(row.tracked_date.map(|date| date.at(0, 0, 0, 0)), range)
                })
                && self.sees_item(row.task_id.as_ref(), None)
            {
                rows.push(row);
            }
        }
        let page = self.page(rows, query.page_size, query.next_page_token.as_deref())?;
        let plain_text = query.plain_text == Some(true);
        let rows = page.items.into_iter().map(|row| timelog(row, &query.fields, plain_text));
        Ok(Page { items: rows.collect(), next_page_token: page.next_page_token })
    }

    /// The rows after the token's offset, in the list as it is now.
    fn page<T>(
        &self,
        rows: Vec<T>,
        size: Option<u32>,
        token: Option<&str>,
    ) -> Result<Page<T>, NetError> {
        let token = token.map(Token::read).transpose()?;
        if let Some(token) = &token {
            let age = self.now.as_second() - token.issued;
            let life = i64::try_from(self.quirks.token_lifetime.as_secs()).unwrap_or(i64::MAX);
            if age >= life {
                return Err(invalid("nextPageToken is expired"));
            }
        }
        let size = size.map(|size| size as usize).or(token.as_ref().map(|token| token.size));
        let Some(size) = size else { return Ok(Page::whole(rows)) };
        if size == 0 || size > api::request::MAX_PAGE_SIZE as usize {
            return Err(invalid("pageSize must be between 1 and 1000"));
        }
        let offset = token.map_or(0, |token| token.offset);
        let next = offset.saturating_add(size);
        let more = rows.len() > next;
        Ok(Page {
            items: rows.into_iter().skip(offset).take(size).collect(),
            next_page_token: more
                .then(|| Token { offset: next, issued: self.now.as_second(), size }.write()),
        })
    }

    /// Finds rows by id. Fails as a whole, and answers in random order.
    fn by_id<'r, T: Row>(
        &mut self,
        kind: Kind,
        ids: &[Id],
        rows: &'r Table<T>,
    ) -> Result<Vec<&'r T>, NetError> {
        check_id_list(ids)?;
        if ids.len() > self.quirks.most_ids_per_read {
            return Err(NetError::Status {
                code: 400,
                error: None,
                description: "Bad request".into(),
                retry_after: None,
            });
        }
        let mut unique = Vec::with_capacity(ids.len());
        let mut seen = std::collections::HashSet::new();
        for id in ids {
            self.world.check(kind, id, self.quirks)?;
            if seen.insert(id) {
                unique.extend(rows.get(id));
            }
        }
        self.rng.shuffle(&mut unique);
        Ok(unique)
    }

    fn copies<T: Row + Clone>(
        &mut self,
        kind: Kind,
        ids: &[Id],
        rows: &Table<T>,
    ) -> Result<Vec<T>, NetError> {
        Ok(self.by_id(kind, ids, rows)?.into_iter().cloned().collect())
    }

    fn shuffled_comments(
        &mut self,
        mut rows: Vec<&wire::Comment>,
        query: &CommentQuery,
    ) -> Vec<wire::Comment> {
        self.rng.shuffle(&mut rows);
        let (show_type, plain_text) = (!query.fields.is_empty(), query.plain_text == Some(true));
        rows.into_iter().map(|row| comment(row, show_type, plain_text)).collect()
    }

    fn attachment(&self, id: &Id) -> Result<&crate::world::AttachmentRow, NetError> {
        check_id_list(std::slice::from_ref(id))?;
        self.world.check(Kind::Attachment, id, self.quirks)?;
        let row = self.world.attachments.get(id);
        let row = row.ok_or_else(|| gone(Kind::Attachment, self.quirks))?;
        self.readable_attachment(&row.wire)?;
        Ok(row)
    }

    fn download(&self, id: &Id, preview: bool) -> Answered {
        let row = self.attachment(id)?;
        let is_image =
            row.wire.content_type.as_deref().is_some_and(|kind| kind.starts_with("image/"));
        if preview && !is_image {
            return Err(refuse(404, ErrorCode::ResourceNotFound, "There is no preview"));
        }
        let bytes = row.bytes.clone();
        Ok((Reply::Saved { size: bytes.len() as u64 }, Some(bytes)))
    }

    fn check_window(&self, range: InstantRange, longest: i64) -> Result<(), NetError> {
        let end = range.end.unwrap_or(self.now).as_second();
        match range.start {
            Some(start) if end - start.as_second() <= longest => Ok(()),
            Some(_) => Err(invalid("The interval of createdDate is too long")),
            None => Err(invalid("createdDate needs a start")),
        }
    }

    fn check_schedules(&self) -> Result<(), NetError> {
        if self.quirks.schedules_readable {
            Ok(())
        } else {
            Err(not_allowed("The token has no access to work schedules"))
        }
    }

    fn check_space(&self, space: Option<&Id>) -> Result<(), NetError> {
        let Some(space) = space else { return Ok(()) };
        self.world.check(Kind::Folder, space, self.quirks)?;
        if !self.world.spaces.contains(space) {
            return Err(invalid("This folder is not a space"));
        }
        if self.sees_folder(space) { Ok(()) } else { Err(self.no_access(Kind::Folder)) }
    }

    fn check_item(&self, item: &Item) -> Result<(), NetError> {
        match item {
            Item::Task(id) => {
                self.world.check(Kind::Task, id, self.quirks)?;
                self.world.tasks.get(id).map_or(Ok(()), |row| self.readable_task(row))
            }
            Item::Folder(id) => {
                self.world.check(Kind::Folder, id, self.quirks)?;
                self.world.folders.get(id).map_or(Ok(()), |row| self.readable_folder(row))
            }
        }
    }

    fn readable_task(&self, row: &TaskRow) -> Result<(), NetError> {
        if self.sees_task(row) { Ok(()) } else { Err(self.no_access(Kind::Task)) }
    }

    fn readable_folder(&self, row: &FolderRow) -> Result<(), NetError> {
        if self.sees_folder(&row.id) { Ok(()) } else { Err(self.no_access(Kind::Folder)) }
    }

    fn readable_attachment(&self, row: &wire::Attachment) -> Result<(), NetError> {
        if self.sees_item(row.task_id.as_ref(), row.folder_id.as_ref()) {
            Ok(())
        } else {
            Err(self.no_access(Kind::Attachment))
        }
    }

    fn no_access(&self, kind: Kind) -> NetError {
        if self.quirks.no_access_looks_gone { gone(kind, self.quirks) } else { forbidden() }
    }

    fn sees_folder(&self, id: &Id) -> bool {
        self.sees_all || self.world.folder_access(id) > Access::None
    }

    fn sees_task(&self, row: &TaskRow) -> bool {
        self.sees_all || self.world.task_access(row) > Access::None
    }

    fn sees_item(&self, task: Option<&Id>, folder: Option<&Id>) -> bool {
        let task = task.and_then(|id| self.world.tasks.get(id));
        task.is_none_or(|row| self.sees_task(row)) && folder.is_none_or(|id| self.sees_folder(id))
    }
}

impl FolderRow {
    pub fn is_deleted(&self) -> bool {
        self.scope.is_deleted()
    }
}

/// An offset, and what is needed to refuse the token later.
struct Token {
    offset: usize,
    issued: i64,
    size: usize,
}

impl Token {
    fn write(&self) -> String {
        format!("SIM{:X}G{:X}G{:X}", self.offset, self.issued, self.size)
    }

    fn read(text: &str) -> Result<Self, NetError> {
        let parts = || {
            let mut parts = text.strip_prefix("SIM")?.split('G');
            let token = Self {
                offset: usize::from_str_radix(parts.next()?, 16).ok()?,
                issued: i64::from_str_radix(parts.next()?, 16).ok()?,
                size: usize::from_str_radix(parts.next()?, 16).ok()?,
            };
            parts.next().is_none().then_some(token)
        };
        parts().ok_or_else(|| invalid("nextPageToken is invalid"))
    }
}

/// What a client can see for itself, so nothing is sent.
pub(crate) fn check_id_list(ids: &[Id]) -> Result<(), NetError> {
    let reason = if ids.is_empty() {
        "no id was given"
    } else if ids.iter().any(Id::is_empty) {
        "an id is empty"
    } else {
        return Ok(());
    };
    Err(NetError::Invalid { reason: reason.into() })
}

/// An empty filter lets everything pass.
fn any(filter: &[Id], matches: impl Fn(&Id) -> bool) -> bool {
    filter.is_empty() || filter.iter().any(matches)
}

/// The start is included, the end is not. Both are compared in whole seconds, as they are sent.
fn within(at: Option<Timestamp>, range: InstantRange) -> bool {
    let Some(at) = at else { return range.start.is_none() && range.end.is_none() };
    let up = |end: Timestamp| end.as_second() + i64::from(end.subsec_nanosecond() > 0);
    range.start.is_none_or(|start| at.as_second() >= start.as_second())
        && range.end.is_none_or(|end| at.as_second() < up(end))
}

fn within_local(at: Option<DateTime>, range: LocalRange) -> bool {
    let Some(at) = at else {
        return range.start.is_none() && range.end.is_none() && range.equal.is_none();
    };
    let moment = |value: DateOrTime| match value {
        DateOrTime::Date(date) => date.at(0, 0, 0, 0),
        DateOrTime::Time(time) => time,
    };
    let is_equal = |value: DateOrTime| match value {
        DateOrTime::Date(date) => at.date() == date,
        DateOrTime::Time(time) => at == time,
    };
    range.start.is_none_or(|start| at >= moment(start))
        && range.end.is_none_or(|end| at < moment(end))
        && range.equal.is_none_or(is_equal)
}

fn overlaps(
    from: Option<jiff::civil::Date>,
    to: Option<jiff::civil::Date>,
    range: DateRange,
) -> bool {
    let (start, end) = (range.start.or(range.equal), range.end.or(range.equal));
    start.is_none_or(|start| to.is_none_or(|to| to >= start))
        && end.is_none_or(|end| from.is_none_or(|from| from <= end))
}

fn belongs(task: Option<&Id>, folder: Option<&Id>, item: &Item) -> bool {
    match item {
        Item::Task(id) => task == Some(id),
        Item::Folder(id) => folder == Some(id),
    }
}

/// The host does not matter, because clients know only the one they asked.
fn is_link_to(link: &str, number: u32) -> bool {
    link.rsplit_once("open.htm?id=").is_some_and(|(_, id)| id.parse() == Ok(number))
}

fn is_wanted(row: &wire::Comment, types: &[wire::CommentType]) -> bool {
    let kind = row.kind.as_ref().unwrap_or(&wire::CommentType::Regular);
    if types.is_empty() { *kind == wire::CommentType::Regular } else { types.contains(kind) }
}

fn comment(row: &wire::Comment, show_type: bool, plain_text: bool) -> wire::Comment {
    let mut row = row.clone();
    if !show_type {
        row.kind = None;
    }
    if plain_text {
        row.text = row.text.as_deref().map(text::without_tags);
    }
    row
}

fn timelog(row: &wire::Timelog, fields: &[TimelogField], plain_text: bool) -> wire::Timelog {
    let mut row = row.clone();
    let asked = |field| fields.contains(&field);
    row.approval_status = row.approval_status.filter(|_| asked(TimelogField::ApprovalStatus));
    row.lock_status = row.lock_status.filter(|_| asked(TimelogField::LockStatus));
    row.export_status = row.export_status.filter(|_| asked(TimelogField::ExportStatus));
    row.billing_type = row.billing_type.filter(|_| asked(TimelogField::BillingType));
    row.finance = row.finance.filter(|_| asked(TimelogField::Finance));
    if plain_text {
        row.comment = row.comment.as_deref().map(text::without_tags);
    }
    row
}

fn contact(row: &wire::Contact, fields: &[ContactField]) -> wire::Contact {
    let mut row = row.clone();
    let asked = |field| fields.contains(&field);
    row.metadata = row.metadata.filter(|_| asked(ContactField::Metadata));
    row.custom_fields = row.custom_fields.filter(|_| asked(ContactField::CustomFields));
    row.job_role_id = row.job_role_id.filter(|_| asked(ContactField::JobRoleId));
    row.work_schedule_id = row.work_schedule_id.filter(|_| asked(ContactField::WorkScheduleId));
    row
}

fn copied<T: Clone>(page: Page<&T>) -> Page<T> {
    Page { items: page.items.into_iter().cloned().collect(), next_page_token: page.next_page_token }
}

/// Every task below these, without the given ones.
pub(crate) fn subtasks_of(world: &World, id: &Id) -> Vec<Id> {
    let mut found: Vec<Id> = Vec::new();
    let mut open = vec![id.clone()];
    while let Some(id) = open.pop() {
        for sub in world.tasks.get(&id).into_iter().flat_map(|row| &row.subs) {
            if !found.contains(sub) {
                add(&mut found, sub);
                open.push(sub.clone());
            }
        }
    }
    found
}
