//! Creating the database and bringing older ones up to date.

use rusqlite::{Connection, TransactionBehavior};

use crate::error::{Result, StoreError};

/// Steps from an empty database to the current one, in order. Never change a step that was
/// released; add a new one. The position in this list is SQLite's `user_version`.
pub(crate) const MIGRATIONS: &[&str] = &[
    include_str!("schema/0001_server_state_and_outbox.sql"),
    include_str!("schema/0002_news.sql"),
    include_str!("schema/0003_what_the_user_knew.sql"),
    include_str!("schema/0004_folders_of_our_own.sql"),
    include_str!("schema/0005_links_come_back.sql"),
];

const DERIVED: &str = include_str!("schema/derived.sql");

/// Increase it when the derived tables, or the way they are computed, change.
pub(crate) const DERIVED_VERSION: i64 = 4;

const DERIVED_TABLES: &[&str] = &[
    "task",
    "task_text",
    "task_title",
    "task_home",
    "task_parent",
    "task_assignee",
    "folder_closure",
    "link",
    "comment",
    "attachment",
    "search_task",
    "search_comment",
];

pub(crate) fn version(conn: &Connection) -> Result<i64> {
    Ok(conn.query_row("PRAGMA user_version", [], |row| row.get(0))?)
}

/// Runs the missing steps, each in its own transaction, so that an interrupted update continues
/// where it stopped. Returns whether there were any.
pub(crate) fn migrate(conn: &mut Connection, steps: &[&str]) -> Result<bool> {
    let found = version(conn)?;
    let known = i64::try_from(steps.len()).unwrap_or(i64::MAX);
    if found > known {
        return Err(StoreError::TooNew { found, known });
    }
    for (step, number) in steps.iter().zip(1..).filter(|(_, number)| *number > found) {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute_batch(step)?;
        tx.pragma_update(None, "user_version", number)?;
        tx.commit()?;
    }
    Ok(found < known)
}

/// Replaces the derived tables by empty ones. The caller fills them in the same transaction.
pub(crate) fn recreate_derived(conn: &Connection) -> Result<()> {
    for table in DERIVED_TABLES {
        conn.execute_batch(&format!("DROP TABLE IF EXISTS {table}"))?;
    }
    conn.execute_batch(DERIVED)?;
    Ok(())
}

/// The same without touching the schema, after which SQLite would have to plan every query again.
pub(crate) fn clear_derived(conn: &Connection) -> Result<()> {
    for table in DERIVED_TABLES {
        conn.execute_batch(&format!("DELETE FROM {table}"))?;
    }
    Ok(())
}

/// Every derived row as text, to compare two computations of them.
pub(crate) fn dump_derived(conn: &Connection) -> Result<std::collections::BTreeSet<String>> {
    let mut out = std::collections::BTreeSet::new();
    for table in DERIVED_TABLES {
        let mut statement = match table.starts_with("search") {
            true => conn.prepare(&format!("SELECT rowid, * FROM {table}"))?,
            false => conn.prepare(&format!("SELECT * FROM {table}"))?,
        };
        let width = statement.column_count();
        let mut rows = statement.query([])?;
        while let Some(row) = rows.next()? {
            let mut line = (*table).to_owned();
            for column in 0..width {
                line.push_str(&format!(" | {:?}", row.get::<_, rusqlite::types::Value>(column)?));
            }
            out.insert(line);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use jiff::Timestamp;
    use model::{Edit, EditBatch, FolderId, NewFolder, TaskId};
    use serde_json::json;

    use super::*;
    use crate::{Entity, Store, view};

    /// The steps of a later version that also changes a table with data.
    fn later() -> Vec<&'static str> {
        let mut steps = MIGRATIONS.to_vec();
        steps.push(
            "ALTER TABLE local_value ADD COLUMN changed INTEGER NOT NULL DEFAULT 7;
             UPDATE local_value SET value = value || '!';",
        );
        steps
    }

    /// A database of the current version with a task, an edit and a local value.
    fn fill(dir: &Path) -> TaskId {
        let mut store = Store::open(dir).unwrap();
        let told = serde_json::from_value(json!({
            "id": "T1", "title": "Oak", "description": "leaf", "createdDate": "2026-03-01T10:00:00Z",
            "updatedDate": "2026-03-02T10:00:00Z", "parentIds": [], "status": "Active",
        }));
        let asked = store.next_request();
        store.write(|tx| tx.apply_task(&told.unwrap(), asked)).unwrap();
        store.write(|tx| tx.save_local("stars", "1")).unwrap();
        let id = store.view().task_by_remote(&"T1".into()).unwrap().unwrap();
        let edit = Edit::SetTitle(id, "Elm".into());
        store.submit(&EditBatch::one("Rename", edit), Timestamp::UNIX_EPOCH).unwrap();
        id
    }

    #[test]
    fn an_older_database_is_brought_up_to_date() {
        let dir = tempfile::tempdir().unwrap();
        let id = fill(dir.path());
        let mut store = Store::open_with(dir.path(), &later()).unwrap();
        assert_eq!(version(&store.conn).unwrap(), 6);
        assert_eq!(store.view().load_local("stars").unwrap().as_deref(), Some("1!"));
        assert_eq!(store.view().task(id).unwrap().unwrap().title, "Elm");
        assert_eq!(store.view().unsettled().unwrap().len(), 1);
        assert_eq!(store.verify().unwrap(), Vec::<String>::new());
        drop(store);
        // And only once.
        let store = Store::open_with(dir.path(), &later()).unwrap();
        assert_eq!(store.view().load_local("stars").unwrap().as_deref(), Some("1!"));
    }

    /// The database as a version of the application left it that had only so many steps.
    fn old_version(steps: usize, content: &str) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let mut conn = Connection::open(&Store::files(dir.path())[0]).unwrap();
        migrate(&mut conn, &MIGRATIONS[..steps]).unwrap();
        conn.execute_batch(content).unwrap();
        dir
    }

    /// Version 0.1.0 had these steps. Its edits did not say which folders they need, and folders
    /// always had an id of Wrike's.
    #[test]
    fn folders_and_waiting_edits_survive_the_update_from_the_first_version() {
        let dir = old_version(
            3,
            r#"INSERT INTO meta VALUES ('spaces', '[{"id":"HOME","title":"Home"}]');
               INSERT INTO folder(lid, remote_id, json) VALUES
                 (1, 'HOME', '{"id":"HOME","title":"Home"}'),
                 (2, 'YARD', '{"id":"YARD","title":"Yard"}'),
                 (3, 'SHED', '{"id":"SHED","title":"Shed"}'), (7, 'HIDDEN', NULL);
               UPDATE sqlite_sequence SET seq = 11 WHERE name = 'folder';
               INSERT INTO folder_edge VALUES (1, 2, 0), (2, 3, 0);
               INSERT INTO task_base(lid, remote_id, state, json) VALUES
                 (1, 'T1', 1, '{"id":"T1","title":"Oak","parentIds":["YARD"]}'), (2, NULL, 0, NULL);
               INSERT INTO batch(id, label, created) VALUES (1, 'Move', 9), (2, 'New', 9);
               INSERT INTO outbox(seq, batch, entity_kind, entity, slot, edit, seen, expected,
                   state, created) VALUES
                 (1, 1, 0, 1, 'folder:3', '{"AddFolder":[1,3]}', '{"Member":false}',
                  '{"Member":false}', 0, 9),
                 (2, 1, 0, 1, 'folder:2', '{"RemoveFolder":[1,2]}', '{"Member":true}',
                  '{"Member":true}', 0, 9),
                 (3, 2, 0, 2, 'exists', '{"CreateTask":{"title":"Elm","folder":2,"parent":null,
                    "status":null,"schedule":{"Backlog":{"duration":null}},"assignees":[],
                    "importance":"Normal","description":""}}', '{"Exists":false}',
                  '{"Exists":false}', 2, 9);
               INSERT INTO outbox_target(kind, lid, seq, own) VALUES
                 (0, 1, 1, 1), (0, 1, 2, 1), (0, 2, 3, 1);"#,
        );
        let mut store = Store::open(dir.path()).unwrap();
        assert_eq!(store.verify().unwrap(), Vec::<String>::new());
        let (yard, shed) = (FolderId(2), FolderId(3));
        let catalog = store.view().catalog().unwrap();
        let mut names: Vec<_> = catalog.folders.values().map(|f| f.title.as_str()).collect();
        names.sort_unstable();
        assert_eq!(names, ["Home", "Shed", "Yard"], "a folder that was only named stays hidden");
        assert_eq!(catalog.folders[&shed].parents, [yard]);
        assert_eq!(store.view().task(TaskId(1)).unwrap().unwrap().folders, [shed]);

        let waits = store.view().unsettled().unwrap();
        let needs = |at: usize| waits[at].names.clone();
        assert_eq!(waits.len(), 3);
        assert!(needs(0).contains(&Entity::Folder(shed)), "{:?}", needs(0));
        assert!(needs(1).contains(&Entity::Folder(yard)), "{:?}", needs(1));
        assert!(needs(2).contains(&Entity::Folder(yard)), "{:?}", needs(2));
        // It waits for the answer that the old version did not get, and has not changed its mark.
        assert_eq!(waits[2].state, crate::IntentState::Uncertain);
        assert!(waits[2].mark.ends_with("-3-9"));

        // The move can still be taken back, and no number of a folder is used twice.
        store.undo(model::UndoToken(1), Timestamp::UNIX_EPOCH).unwrap();
        assert_eq!(store.view().task(TaskId(1)).unwrap().unwrap().folders, [yard]);
        let new = Edit::CreateFolder(NewFolder { title: "Loft".into(), parent: yard });
        let made = store.submit(&EditBatch::one("New", new), Timestamp::UNIX_EPOCH).unwrap().0;
        assert_eq!(made.folders, [FolderId(12)]);
        assert_eq!(store.verify().unwrap(), Vec::<String>::new());
    }

    /// The user had deleted three tasks. One deletion still waits, one is on its way, and one has
    /// arrived, whose link is not known any more. The links of the first two come back with an undo.
    #[test]
    fn links_of_deletions_on_their_way_survive_the_update() {
        let dir = old_version(
            4,
            r#"INSERT INTO task_base(lid, remote_id, state, json) VALUES
                 (1, 'T1', 1, '{"id":"T1","title":"Oak"}'), (2, 'T2', 1, '{"id":"T2","title":"Elm"}'),
                 (3, 'T3', 1, '{"id":"T3","title":"Fir"}'), (4, 'T4', 2, '{"id":"T4","title":"Ash"}');
               INSERT INTO link_base(lid, remote_id, state, predecessor, successor, kind, lag) VALUES
                 (1, 'L1', 1, 1, 3, 0, 0), (2, 'L2', 1, 2, 3, 0, 480), (3, 'L3', 3, 4, 3, 0, 0);
               INSERT INTO batch(id, label, created) VALUES (1, 'A', 9), (2, 'B', 9), (3, 'C', 9);
               INSERT INTO outbox(seq, batch, entity_kind, entity, slot, edit, seen, expected,
                   state, attempts, created) VALUES
                 (1, 1, 0, 1, 'exists', '{"DeleteTask":1}', '{"Exists":true}', '{"Exists":true}', 0, 0, 9),
                 (2, 2, 0, 2, 'exists', '{"DeleteTask":2}', '{"Exists":true}', '{"Exists":true}', 2, 1, 9),
                 (3, 3, 0, 4, 'exists', '{"DeleteTask":4}', '{"Exists":true}', '{"Exists":true}', 5, 1, 9);
               INSERT INTO outbox_target(kind, lid, seq, own) VALUES
                 (0, 1, 1, 1), (0, 2, 2, 1), (0, 4, 3, 1);"#,
        );
        let mut store = Store::open(dir.path()).unwrap();
        assert_eq!(store.verify().unwrap(), Vec::<String>::new());
        for action in 1..=3 {
            store.undo(model::UndoToken(action), Timestamp::UNIX_EPOCH).unwrap();
        }
        let links = store.view().detail(TaskId(3)).unwrap().unwrap().links;
        let mut from: Vec<_> =
            links.iter().map(|(link, _)| (link.predecessor.0, link.lag)).collect();
        from.sort_unstable();
        assert_eq!(from, [(1, 0), (2, 480)]);
        let edits = store.view().unsettled().unwrap();
        let made = edits.iter().find(|edit| edit.comes_back).unwrap();
        let known = store.view().comeback(made.id, Timestamp::UNIX_EPOCH).unwrap();
        assert_eq!(known, crate::Comeback::Ask, "nobody has looked right before it left");
        assert_eq!(store.verify().unwrap(), Vec::<String>::new());
    }

    /// The deletion is on its way when the application is updated. A list from right after it no longer
    /// names the link at the other task, and nobody has asked for the link itself yet.
    #[test]
    fn a_link_in_doubt_of_a_deletion_on_its_way_survives_the_update() {
        for (state, refetch) in [(1, 0), (3, 1)] {
            let dir = old_version(
                4,
                &format!(
                    r#"INSERT INTO task_base(lid, remote_id, state, json) VALUES
                 (2, 'T2', 1, '{{"id":"T2","title":"Elm"}}'), (3, 'T3', 1, '{{"id":"T3","title":"Fir"}}');
               INSERT INTO link_base(lid, remote_id, state, refetch, predecessor, successor, kind, lag)
                 VALUES (2, 'L2', {state}, {refetch}, 2, 3, 0, 480);
               INSERT INTO batch(id, label, created) VALUES (2, 'B', 9);
               INSERT INTO outbox(seq, batch, entity_kind, entity, slot, edit, seen, expected,
                   state, attempts, sent_upto, created) VALUES
                 (2, 2, 0, 2, 'exists', '{{"DeleteTask":2}}', '{{"Exists":true}}', '{{"Exists":true}}', 2, 1, 2, 9);
               INSERT INTO outbox_target(kind, lid, seq, own) VALUES (0, 2, 2, 1);"#
                ),
            );
            let mut store = Store::open(dir.path()).unwrap();
            assert_eq!(store.verify().unwrap(), Vec::<String>::new());
            store.undo(model::UndoToken(2), Timestamp::UNIX_EPOCH).unwrap();
            let links = store.view().detail(TaskId(3)).unwrap().unwrap().links;
            assert_eq!(links.len(), 1, "state {state}, refetch {refetch}");
        }
    }

    /// A deletion waits when the application is updated, and a colleague was faster with it. One that
    /// was made with the new version gives a question about the link then. So does the old one.
    #[test]
    fn a_deletion_that_waited_during_the_update_behaves_like_a_new_one() {
        for is_new in [true, false] {
            let dir = old_version(
                4,
                r#"INSERT INTO task_base(lid, remote_id, state, updated, json) VALUES
                     (2, 'T2', 1, 5, '{"id":"T2","title":"Elm"}'), (3, 'T3', 1, 5, '{"id":"T3","title":"Fir"}');
                   INSERT INTO link_base(lid, remote_id, state, predecessor, successor, kind, lag)
                     VALUES (2, 'L2', 1, 2, 3, 0, 480);"#,
            );
            if !is_new {
                let conn = Connection::open(&Store::files(dir.path())[0]).unwrap();
                conn.execute_batch(
                    r#"INSERT INTO batch(id, label, created) VALUES (1, 'B', 9);
                       INSERT INTO outbox(seq, batch, entity_kind, entity, slot, edit, seen, expected,
                           state, attempts, created) VALUES
                         (1, 1, 0, 2, 'exists', '{"DeleteTask":2}', '{"Exists":true}', '{"Exists":true}', 0, 0, 9);
                       INSERT INTO outbox_target(kind, lid, seq, own) VALUES (0, 2, 1, 1);"#,
                )
                .unwrap();
            }
            let mut store = Store::open(dir.path()).unwrap();
            if is_new {
                let batch = EditBatch::one("Delete", Edit::DeleteTask(TaskId(2)));
                store.submit(&batch, Timestamp::UNIX_EPOCH).unwrap();
            }
            let [waits] = store.view().unsettled().unwrap().try_into().unwrap();
            let told = serde_json::from_value(json!({
                "id": "T2", "title": "Elm", "scope": "RbTask", "dependencyIds": [],
                "updatedDate": "2026-03-02T10:00:00Z",
            }));
            let asked = store.next_request();
            store.write(|tx| tx.apply_task(&told.unwrap(), asked)).unwrap();
            store.write(|tx| tx.acknowledge(&[waits.id], &crate::Confirmed::Seen, None)).unwrap();
            store.undo(model::UndoToken(1), Timestamp::UNIX_EPOCH).unwrap();
            assert_eq!(store.verify().unwrap(), Vec::<String>::new());
            assert!(store.view().task(TaskId(2)).unwrap().is_some(), "the task is back");
            let links = store.view().detail(TaskId(3)).unwrap().unwrap().links;
            assert_eq!(links.len(), 1, "made with the new version: {is_new}");
        }
    }

    /// These tables cannot be computed again, so a fault in them would stay.
    #[test]
    fn a_fault_in_what_belongs_to_cut_links_is_found() {
        for (fault, text) in [
            ("INSERT INTO subtask VALUES (1, 'T9')", "the parent tasks of 1 are wrong"),
            ("INSERT INTO cut_link VALUES (9, 1, 0, NULL)", "cut_link refers to no link_base"),
            (
                "INSERT INTO task_base(lid, remote_id, state, json)
                   VALUES (2, 'T2', 1, '{\"id\":\"T2\",\"title\":\"Elm\"}');
                 INSERT INTO link_base(lid, remote_id, state, predecessor, successor, kind, lag)
                   VALUES (1, 'L1', 3, 1, 2, 0, 0);
                 INSERT INTO cut_link VALUES (1, 1, 0, 1)",
                "nothing makes",
            ),
        ] {
            let dir = tempfile::tempdir().unwrap();
            fill(dir.path());
            let conn = Connection::open(&Store::files(dir.path())[0]).unwrap();
            conn.pragma_update(None, "foreign_keys", false).unwrap();
            conn.execute_batch(fault).unwrap();
            view::set_meta(&conn, "derived_version", 0).unwrap();
            drop(conn);
            let wrong = Store::open(dir.path()).unwrap().verify().unwrap();
            assert!(wrong.len() == 1 && wrong[0].contains(text), "{wrong:?}");
        }
    }

    /// Otherwise every task that the user already had would be news when it changes next.
    #[test]
    fn an_older_database_knows_which_tasks_the_user_already_had() {
        let dir = old_version(
            1,
            r#"INSERT INTO contact(lid, remote_id) VALUES (4, 'ME');
               INSERT INTO meta VALUES ('me', 4);
               INSERT INTO task_base(remote_id, state, json) VALUES
                 ('T1', 1, '{"id":"T1","title":"A","responsibleIds":["YOU","ME"]}'),
                 ('T2', 1, '{"id":"T2","title":"B","responsibleIds":[]}'),
                 ('T3', 1, '{"id":"T3","title":"C"}'), ('T4', 0, NULL);"#,
        );
        let store = Store::open(dir.path()).unwrap();
        let mine: Vec<Option<bool>> =
            crate::record::column(&store.conn, "SELECT mine FROM task_base ORDER BY lid", [])
                .unwrap();
        assert_eq!(mine, [Some(true), Some(false), None, None]);
    }

    #[test]
    fn a_failed_update_changes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let id = fill(dir.path());
        let mut broken = later();
        broken.push("UPDATE local_value SET value = 'lost'; CREATE TABLE meta(x);");
        assert!(Store::open_with(dir.path(), &broken).is_err());
        // The first of the two steps was finished, so a version with only that one can go on.
        let store = Store::open_with(dir.path(), &later()).unwrap();
        assert_eq!(version(&store.conn).unwrap(), 6);
        assert_eq!(store.view().load_local("stars").unwrap().as_deref(), Some("1!"));
        assert_eq!(store.view().task(id).unwrap().unwrap().title, "Elm");
    }

    #[test]
    fn a_newer_database_is_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        fill(dir.path());
        drop(Store::open_with(dir.path(), &later()).unwrap());
        let error = Store::open(dir.path()).unwrap_err();
        assert!(matches!(error, StoreError::TooNew { found: 6, known: 5 }), "{error}");
        assert!(Store::open_with(dir.path(), &later()).is_ok());
    }

    #[test]
    fn derived_tables_of_another_version_are_computed_again() {
        let dir = tempfile::tempdir().unwrap();
        let id = fill(dir.path());
        let store = Store::open(dir.path()).unwrap();
        let before = store.view().generation().unwrap();
        store.conn.execute_batch("DROP TABLE task; CREATE TABLE task(old)").unwrap();
        view::set_meta(&store.conn, "derived_version", 0).unwrap();
        drop(store);
        let mut store = Store::open(dir.path()).unwrap();
        assert_eq!(store.view().task(id).unwrap().unwrap().title, "Elm");
        assert!(store.view().generation().unwrap() > before);
        assert_eq!(store.verify().unwrap(), Vec::<String>::new());
    }
}
