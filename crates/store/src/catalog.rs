//! Reference data: folders, people, workflows, fields.

use std::collections::{HashMap, HashSet};

use api::{Id, wire};
use model::{
    Catalog, Color, ContactId, FieldId, Folder, FolderId, FolderKind, ItemType, ItemTypeId, Status,
    StatusId, WorkCalendar, Workflow, WorkflowId,
};
use rusqlite::{Connection, params};

use crate::error::Result;
use crate::record::{collect, column, group_code, group_from, run, value};
use crate::tx::{Known, Tx};
use crate::view::{meta, set_meta};
use crate::wire as convert;

/// Places folders that only their own parent list mentions after the ordered ones.
const LAST: i64 = 1_000_000;

type Edges = HashMap<i64, Vec<i64>>;

impl Tx<'_> {
    /// Takes in the account: its virtual folders and working days.
    pub fn apply_account(&mut self, account: &wire::Account) -> Result<()> {
        self.step(|tx| {
            if let Some(root) = convert::given(&account.root_folder_id) {
                let old: Option<String> = meta(tx.conn, "root_folder")?;
                if old.as_deref() != Some(root.as_str()) {
                    set_meta(tx.conn, "root_folder", root.as_str())?;
                    // Tasks leave this folder out.
                    for id in old.iter().map(String::as_str).chain([root.as_str()]) {
                        let find = "SELECT lid FROM task_base WHERE instr(json, ?1)";
                        tx.work.tasks.extend(column::<i64>(tx.conn, find, [id])?);
                    }
                }
            }
            if let Some(days) = &account.work_days {
                let mut calendar = calendar(tx.conn)?;
                calendar.workdays = workdays(days);
                tx.set_calendar(&calendar)?;
            }
            Ok(())
        })
    }

    pub fn set_calendar(&mut self, calendar: &WorkCalendar) -> Result<()> {
        self.set_catalog_meta("calendar", &serde_json::to_string(calendar)?)
    }

    fn set_catalog_meta(&mut self, key: &str, new: &str) -> Result<()> {
        if meta::<String>(self.conn, key)?.as_deref() != Some(new) {
            set_meta(self.conn, key, new)?;
            self.catalog_changed()?;
        }
        Ok(())
    }

    /// Takes in the names of colors. Without them statuses are gray.
    pub fn apply_colors(&mut self, colors: &[wire::Color]) -> Result<()> {
        let colors: std::collections::BTreeMap<&str, &str> =
            colors.iter().filter_map(|c| Some((c.name.as_str(), c.hex.as_deref()?))).collect();
        self.set_catalog_meta("colors", &serde_json::to_string(&colors)?)
    }

    /// Takes in the complete list of spaces, in display order.
    pub fn apply_spaces(&mut self, spaces: &[wire::Space]) -> Result<()> {
        self.step(|tx| {
            let mut kept = Vec::new();
            for space in spaces.iter().filter(|s| s.archived != Some(true)) {
                tx.lid(Known::Folder, &space.id)?;
                kept.push(wire::Space {
                    id: space.id.clone(),
                    title: space.title.clone(),
                    default_task_workflow_id: space.default_task_workflow_id.clone(),
                    ..Default::default()
                });
            }
            tx.set_catalog_meta("spaces", &serde_json::to_string(&kept)?)?;
            tx.touch_without_status()
        })
    }

    /// Chooses the spaces that are kept in sync.
    pub fn set_synced(&mut self, spaces: &[FolderId]) -> Result<()> {
        let spaces = serde_json::to_string(spaces)?;
        // If one comes back later, what happened there meanwhile is no news.
        run(
            self.conn,
            "DELETE FROM watched WHERE space != 0 AND space NOT IN (SELECT value FROM json_each(?1))",
            [&spaces],
        )?;
        self.set_catalog_meta("synced", &spaces)
    }

    /// Takes in folders and projects. With `complete`, folders that are not listed are gone.
    pub fn apply_folders(&mut self, folders: &[wire::Folder], complete: bool) -> Result<()> {
        self.step(|tx| {
            let mut listed = HashSet::new();
            let real = |f: &&wire::Folder| {
                !matches!(f.scope, Some(wire::ItemScope::WsRoot | wire::ItemScope::RbRoot))
            };
            for folder in folders.iter().filter(real) {
                let lid = tx.lid(Known::Folder, &folder.id)?;
                listed.insert(lid);
                if folder.scope.as_ref().is_some_and(wire::ItemScope::is_deleted) {
                    tx.forget_folder(lid)?;
                    continue;
                }
                let old: Option<String> =
                    value(tx.conn, "SELECT json FROM folder WHERE lid = ?1", [lid])?.flatten();
                let json = convert::merge_folder(old.as_deref(), folder)?;
                if old.as_deref() != Some(&json) {
                    run(tx.conn, "UPDATE folder SET json = ?2 WHERE lid = ?1", params![lid, json])?;
                    tx.catalog_changed()?;
                }
            }
            tx.apply_edges(folders)?;
            if complete {
                for lid in
                    column::<i64>(tx.conn, "SELECT lid FROM folder WHERE json IS NOT NULL", [])?
                {
                    if !listed.contains(&lid) {
                        tx.forget_folder(lid)?;
                    }
                }
            }
            tx.touch_without_status()
        })
    }

    fn forget_folder(&mut self, lid: i64) -> Result<()> {
        let sql = "UPDATE folder SET json = NULL WHERE lid = ?1 AND json IS NOT NULL";
        let known = run(self.conn, sql, [lid])? > 0;
        let edges =
            run(self.conn, "DELETE FROM folder_edge WHERE parent = ?1 OR child = ?1", [lid])? > 0;
        if known || edges {
            self.work.tree = true;
            self.catalog_changed()?;
        }
        Ok(())
    }

    /// A folder's own list of parents decides where it is. The parent's list of children gives
    /// the order, and decides only for children that did not tell their parents.
    fn apply_edges(&mut self, folders: &[wire::Folder]) -> Result<()> {
        let mut told = HashSet::new();
        let mut changed = false;
        let live = |f: &&wire::Folder| !f.scope.as_ref().is_some_and(wire::ItemScope::is_deleted);
        for folder in folders.iter().filter(live) {
            let Some(parents) = &folder.parent_ids else { continue };
            let child = self.lid(Known::Folder, &folder.id)?;
            told.insert(child);
            let new = self.lids(Known::Folder, parents)?;
            let old = column::<i64>(
                self.conn,
                "SELECT parent FROM folder_edge WHERE child = ?1",
                [child],
            )?;
            for parent in old.iter().filter(|p| !new.contains(p)) {
                self.cut(*parent, child)?;
                changed = true;
            }
            for parent in new.iter().filter(|p| !old.contains(p)) {
                self.join(*parent, child, LAST)?;
                changed = true;
            }
        }
        for folder in folders.iter().filter(live) {
            let Some(children) = &folder.child_ids else { continue };
            let parent = self.lid(Known::Folder, &folder.id)?;
            let new = self.lids(Known::Folder, children)?;
            let old: HashMap<i64, i64> = collect(
                self.conn,
                "SELECT child, pos FROM folder_edge WHERE parent = ?1",
                [parent],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?
            .into_iter()
            .collect();
            for (child, pos) in new.iter().zip(0..) {
                let is_known = old.contains_key(child);
                if old.get(child) != Some(&pos) && (is_known || !told.contains(child)) {
                    self.join(parent, *child, pos)?;
                    changed = true;
                }
            }
            for child in old.keys().filter(|c| !new.contains(c) && !told.contains(c)) {
                self.cut(parent, *child)?;
                changed = true;
            }
        }
        if changed {
            self.work.tree = true;
            self.catalog_changed()?;
        }
        Ok(())
    }

    fn cut(&self, parent: i64, child: i64) -> Result<()> {
        run(
            self.conn,
            "DELETE FROM folder_edge WHERE parent = ?1 AND child = ?2",
            [parent, child],
        )?;
        Ok(())
    }

    fn join(&self, parent: i64, child: i64, pos: i64) -> Result<()> {
        run(
            self.conn,
            "INSERT INTO folder_edge VALUES (?1, ?2, ?3)
             ON CONFLICT(parent, child) DO UPDATE SET pos = ?3",
            [parent, child, pos],
        )?;
        Ok(())
    }

    /// Takes in people and groups. Never removes any: old tasks still name them.
    pub fn apply_contacts(&mut self, contacts: &[wire::Contact]) -> Result<()> {
        self.step(|tx| {
            for contact in contacts {
                let (lid, _) = tx.store_known(Known::Contact, "contact", &contact.id, contact)?;
                if contact.me == Some(true) && meta::<i64>(tx.conn, "me")? != Some(lid) {
                    set_meta(tx.conn, "me", lid)?;
                    tx.catalog_changed()?;
                    // "My work" is now about someone else.
                    tx.work.reset = true;
                    tx.forget_news()?;
                    tx.touch_unsettled()?;
                }
            }
            Ok(())
        })
    }

    /// Takes in item types. Never removes any.
    pub fn apply_item_types(&mut self, types: &[wire::CustomItemType]) -> Result<()> {
        self.step(|tx| {
            for kind in types {
                tx.store_known(Known::ItemType, "item_type", &kind.id, kind)?;
            }
            Ok(())
        })
    }

    /// Takes in field definitions. Never removes any. Values that could not be read without
    /// their definition are read again.
    pub fn apply_fields(&mut self, fields: &[wire::CustomField]) -> Result<()> {
        self.step(|tx| {
            let before = tx.catalog()?;
            let mut changed: HashMap<i64, &Id> = HashMap::new();
            for field in fields {
                let (lid, new) = tx.store_known(Known::Field, "field", &field.id, field)?;
                if new {
                    changed.insert(lid, &field.id);
                }
            }
            let after = tx.catalog()?;
            let shape = |catalog: &Catalog, lid: i64| {
                catalog.fields.get(&FieldId(lid)).map(|f| std::mem::discriminant(&f.kind))
            };
            changed.retain(|lid, _| shape(&before, *lid) != shape(&after, *lid));
            if changed.is_empty() {
                return Ok(());
            }
            let find = "SELECT lid FROM task_base WHERE instr(json, ?1)";
            if changed.len() > 4 {
                tx.work.tasks.extend(column::<i64>(tx.conn, find, ["\"customFields\""])?);
            } else {
                for remote in changed.values() {
                    tx.work.tasks.extend(column::<i64>(tx.conn, find, [remote.as_str()])?);
                }
            }
            Ok(())
        })
    }

    /// Takes in workflows with their statuses. Never removes any; Wrike cannot delete them.
    pub fn apply_workflows(&mut self, workflows: &[wire::Workflow]) -> Result<()> {
        self.step(|tx| {
            for workflow in workflows {
                tx.store_known(Known::Workflow, "workflow", &workflow.id, workflow)?;
                for status in workflow.custom_statuses.iter().flatten() {
                    let group = convert::group(status.group.as_ref());
                    let lid = tx.status_lid(Some(&status.id), group)?;
                    let old: Option<i64> =
                        value(tx.conn, "SELECT grp FROM status WHERE lid = ?1", [lid])?;
                    if status.group.is_some() && old != Some(group_code(group)) {
                        run(
                            tx.conn,
                            "UPDATE status SET grp = ?2 WHERE lid = ?1",
                            [lid, group_code(group)],
                        )?;
                        tx.catalog_changed()?;
                        // Which tasks count as active is now different.
                        tx.work.reset = true;
                        tx.touch_unsettled()?;
                    }
                }
            }
            tx.touch_without_status()
        })
    }

    /// Stores one item and tells its local id and whether anything about it is new.
    fn store_known(
        &mut self,
        known: Known,
        table: &str,
        id: &Id,
        item: &impl serde::Serialize,
    ) -> Result<(i64, bool)> {
        let lid = self.lid(known, id)?;
        let sql = format!("SELECT json FROM {table} WHERE lid = ?1");
        let old: Option<String> = value(self.conn, &sql, [lid])?.flatten();
        let json = convert::merge_other(old.as_deref(), item)?;
        let is_new = old.as_deref() != Some(&json);
        if is_new {
            let sql = format!("UPDATE {table} SET json = ?2 WHERE lid = ?1");
            run(self.conn, &sql, params![lid, json])?;
            self.catalog_changed()?;
        }
        Ok((lid, is_new))
    }

    /// A task that was created before its workflow was known gets its status from the catalog.
    fn touch_without_status(&mut self) -> Result<()> {
        if self.work.catalog {
            self.work.tasks.extend(column::<i64>(
                self.conn,
                "SELECT entity FROM outbox
                 WHERE state <= 4 AND entity_kind = 0 AND slot = 'exists' AND status IS NULL",
                [],
            )?);
        }
        Ok(())
    }

    /// Replaying an edit looks at status groups and at who "me" is.
    fn touch_unsettled(&mut self) -> Result<()> {
        self.work.tasks.extend(column::<i64>(
            self.conn,
            "SELECT x.lid FROM outbox o JOIN outbox_target x ON x.seq = o.seq
             WHERE o.state <= 4 AND x.kind = 0 AND x.own = 1",
            [],
        )?);
        for (kind, work) in [(2, &mut self.work.comments), (3, &mut self.work.attachments)] {
            let sql = "SELECT entity FROM outbox WHERE state <= 4 AND entity_kind = ?1";
            work.extend(column::<i64>(self.conn, sql, [kind])?);
        }
        Ok(())
    }
}

fn workdays(days: &[wire::WeekDay]) -> [bool; 7] {
    use wire::WeekDay::{Friday, Monday, Saturday, Sunday, Thursday, Tuesday, Wednesday};
    [Monday, Tuesday, Wednesday, Thursday, Friday, Saturday, Sunday].map(|day| days.contains(&day))
}

fn calendar(conn: &Connection) -> Result<WorkCalendar> {
    Ok(match meta::<String>(conn, "calendar")? {
        Some(json) => serde_json::from_str(&json)?,
        None => WorkCalendar::default(),
    })
}

/// The local ids of a table by Wrike's, and what Wrike told about those that were loaded.
type Rows<T> = (HashMap<String, i64>, Vec<(i64, T)>);

fn known<T: serde::de::DeserializeOwned>(conn: &Connection, table: &str) -> Result<Rows<T>> {
    let sql = format!("SELECT lid, remote_id, json FROM {table} ORDER BY lid");
    let mut ids = HashMap::new();
    let mut items = Vec::new();
    let rows = collect(conn, &sql, [], |row| {
        Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?, row.get::<_, Option<String>>(2)?))
    })?;
    for (lid, remote, json) in rows {
        ids.insert(remote, lid);
        if let Some(json) = json {
            items.push((lid, serde_json::from_str(&json)?));
        }
    }
    Ok((ids, items))
}

/// Builds the reference data as views use it.
pub(crate) fn load(conn: &Connection) -> Result<Catalog> {
    let mut catalog = Catalog {
        calendar: calendar(conn)?,
        me: meta(conn, "me")?.map(ContactId),
        ..Catalog::default()
    };
    if let Some(json) = meta::<String>(conn, "synced")? {
        catalog.synced = serde_json::from_str(&json)?;
    }
    let colors: HashMap<String, String> = match meta::<String>(conn, "colors")? {
        Some(json) => serde_json::from_str(&json)?,
        None => HashMap::new(),
    };
    let color = |name: &str| colors.get(name).and_then(|hex| convert::color(hex));

    let (contact_ids, contacts) = known::<wire::Contact>(conn, "contact")?;
    catalog.contacts = contacts
        .iter()
        .map(|(lid, contact)| (ContactId(*lid), convert::contact(ContactId(*lid), contact)))
        .collect();
    let (field_ids, fields) = known::<wire::CustomField>(conn, "field")?;
    catalog.fields = fields
        .iter()
        .map(|(lid, field)| (FieldId(*lid), convert::field(FieldId(*lid), field, color)))
        .collect();
    let (_, item_types) = known::<wire::CustomItemType>(conn, "item_type")?;
    for (lid, kind) in item_types {
        let id = ItemTypeId(lid);
        let title = kind.title.unwrap_or_default();
        let for_projects = kind.related_type == Some(wire::RelatedType::Project);
        catalog.item_types.insert(id, ItemType { id, title, for_projects });
    }

    let (workflow_ids, workflows) = known::<wire::Workflow>(conn, "workflow")?;
    let status_ids = load_statuses(conn, &mut catalog, workflows, color)?;

    let (folder_ids, folders) = known::<wire::Folder>(conn, "folder")?;
    let folder_lid = |id: &Id| folder_ids.get(id.as_str()).copied();
    let real: HashSet<i64> = folders.iter().map(|(lid, _)| *lid).collect();
    let (mut parents, mut children) = (Edges::new(), Edges::new());
    let edges = collect(
        conn,
        "SELECT parent, child FROM folder_edge ORDER BY parent, pos, child",
        [],
        |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
    )?;
    let spaces: Vec<wire::Space> = match meta::<String>(conn, "spaces")? {
        Some(json) => serde_json::from_str(&json)?,
        None => Vec::new(),
    };
    let space_lids: HashSet<i64> = spaces.iter().filter_map(|s| folder_lid(&s.id)).collect();
    for (parent, child) in edges {
        let known = |lid: &i64| real.contains(lid) || space_lids.contains(lid);
        if known(&parent) && known(&child) {
            parents.entry(child).or_default().push(parent);
            children.entry(parent).or_default().push(child);
        }
    }
    let workflow = |id: &Option<Id>| {
        convert::given(id).and_then(|id| workflow_ids.get(id.as_str())).copied().map(WorkflowId)
    };
    let ids = |map: &mut Edges, lid| {
        map.remove(&lid).unwrap_or_default().into_iter().map(FolderId).collect::<Vec<_>>()
    };
    for (lid, folder) in folders {
        let kind = match &folder.project {
            _ if space_lids.contains(&lid) => FolderKind::Space,
            Some(project) => FolderKind::Project {
                status: convert::given(&project.custom_status_id)
                    .and_then(|id| status_ids.get(id.as_str()))
                    .copied()
                    .map(StatusId),
                start: project.start_date,
                end: project.end_date,
                owners: project
                    .owner_ids
                    .iter()
                    .flatten()
                    .filter_map(|id| contact_ids.get(id.as_str()))
                    .copied()
                    .map(ContactId)
                    .collect(),
            },
            None => FolderKind::Folder,
        };
        let columns = folder.custom_column_ids.iter().flatten();
        let id = FolderId(lid);
        let new = Folder {
            id,
            title: folder.title.clone().unwrap_or_default(),
            kind,
            parents: ids(&mut parents, lid),
            children: ids(&mut children, lid),
            workflow: workflow(&folder.workflow_id),
            columns: columns
                .filter_map(|id| field_ids.get(id.as_str()))
                .copied()
                .map(FieldId)
                .collect(),
            permalink: folder.permalink,
        };
        catalog.folders.insert(id, new);
    }
    for space in spaces {
        let Some(lid) = folder_lid(&space.id) else { continue };
        let id = FolderId(lid);
        let folder = catalog.folders.entry(id).or_insert_with(|| Folder {
            id,
            title: String::new(),
            kind: FolderKind::Space,
            parents: Vec::new(),
            children: ids(&mut children, lid),
            workflow: None,
            columns: Vec::new(),
            permalink: None,
        });
        if let Some(title) = space.title {
            folder.title = title;
        }
        folder.workflow = folder.workflow.or_else(|| workflow(&space.default_task_workflow_id));
        catalog.spaces.push(id);
    }
    Ok(catalog)
}

fn load_statuses(
    conn: &Connection,
    catalog: &mut Catalog,
    workflows: Vec<(i64, wire::Workflow)>,
    color: impl Fn(&str) -> Option<Color>,
) -> Result<HashMap<String, i64>> {
    let rows = collect(conn, "SELECT remote_id, lid, grp FROM status ORDER BY lid", [], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?, row.get::<_, i64>(2)?))
    })?;
    // Statuses that no workflow names still tell whether a task is active or completed.
    for (_, lid, group) in &rows {
        let (id, group) = (StatusId(*lid), group_from(*group)?);
        let status = Status {
            id,
            workflow: WorkflowId(0),
            name: format!("{group:?}"),
            group,
            color: Color::NEUTRAL,
            hidden: true,
        };
        catalog.statuses.insert(id, status);
    }
    let ids: HashMap<String, i64> =
        rows.into_iter().map(|(remote, lid, _)| (remote, lid)).collect();
    for (lid, workflow) in workflows {
        let id = WorkflowId(lid);
        let mut statuses = Vec::new();
        for told in workflow.custom_statuses.iter().flatten() {
            let Some(status) = ids.get(told.id.as_str()).copied().map(StatusId) else { continue };
            statuses.push(status);
            let hidden = told.hidden == Some(true) || workflow.hidden == Some(true);
            catalog.statuses.insert(
                status,
                Status {
                    id: status,
                    workflow: id,
                    name: told.name.clone().unwrap_or_default(),
                    group: convert::group(told.group.as_ref()),
                    color: told.color.as_deref().and_then(&color).unwrap_or(Color::NEUTRAL),
                    hidden,
                },
            );
        }
        let name = workflow.name.unwrap_or_default();
        catalog.workflows.insert(id, Workflow { id, name, statuses });
    }
    Ok(ids)
}
