//! Finding tasks, folders, comments and files by words.

use std::collections::HashSet;

use model::search::Pattern;
use model::{
    AttachmentId, Catalog, CommentId, FolderId, SearchHit, SearchQuery, SearchTarget, TaskId,
};
use rusqlite::params;

use crate::error::Result;
use crate::record::{collect, ids_from_text, value};
use crate::view::View;

/// More words than anybody types. A pasted text is searched by its beginning.
const MOST_WORDS: usize = 60;

/// Marks where text was left out of an excerpt.
const CUT: &str = "…";

impl View<'_> {
    /// Titles first, ranked by [`Pattern`] like in every other picker, open tasks before finished
    /// ones. Then descriptions, comments and file names. Every word must occur.
    pub fn search(&self, query: &SearchQuery) -> Result<Vec<SearchHit>> {
        let mut pattern = Pattern::new(&query.text);
        if pattern.is_empty() || query.limit == 0 {
            return Ok(Vec::new());
        }
        let catalog = self.catalog()?;

        let mut found = Vec::new();
        for folder in catalog.folders.values() {
            if let Some(rank) = pattern.find(&folder.title) {
                found.push((rank, false, folder.title.clone(), SearchTarget::Folder(folder.id)));
            }
        }
        // Looking at every title takes a few milliseconds for a large account, and unlike the
        // index it finds parts of words and initials.
        let mut statement =
            self.conn.prepare_cached("SELECT lid, closed, title FROM task_title")?;
        let mut rows = statement.query([])?;
        while let Some(row) = rows.next()? {
            let title = row.get_ref(2)?.as_str().map_err(rusqlite::Error::from)?;
            if let Some(rank) = pattern.find(title) {
                let target = SearchTarget::Task(TaskId(row.get(0)?));
                found.push((rank, row.get(1)?, title.to_owned(), target));
            }
        }
        found.sort_unstable_by(|a, b| {
            (a.0, a.1, &a.2, place_of(a.3)).cmp(&(b.0, b.1, &b.2, place_of(b.3)))
        });
        found.truncate(query.limit);

        let mut out = Vec::new();
        for (.., title, target) in found {
            let location = match target {
                SearchTarget::Folder(id) => {
                    let parent = catalog.folders.get(&id).and_then(|f| f.parents.first());
                    parent.map(|p| catalog.location(*p)).unwrap_or_default()
                }
                SearchTarget::Task(id)
                | SearchTarget::Comment(id, _)
                | SearchTarget::Attachment(id, _) => self.location(&catalog, id.0)?,
            };
            out.push(SearchHit { target, title, location, excerpt: None });
        }
        if query.full_text {
            self.search_text(query, &catalog, &mut out)?;
        }
        Ok(out)
    }

    fn search_text(
        &self,
        query: &SearchQuery,
        catalog: &Catalog,
        out: &mut Vec<SearchHit>,
    ) -> Result<()> {
        let limit = query.limit;
        let text = query.text.to_lowercase();
        // SQLite ends a text at a null character, and refuses conditions with hundreds of parts.
        let words = text.split(|c: char| c.is_whitespace() || c == '\0').filter(|w| !w.is_empty());
        let words: Vec<&str> = words.take(MOST_WORDS).collect();
        let seen: HashSet<SearchTarget> = out.iter().map(|hit| hit.target).collect();
        let most = i64::try_from(limit.saturating_add(seen.len())).unwrap_or(i64::MAX);
        if let Some(query) = match_query(&words) {
            // Words can be spread over title and description.
            let bodies = collect(
                self.conn,
                "SELECT rowid, title, snippet(search_task, 1, '', '', ?3, 16)
                 FROM search_task WHERE search_task MATCH ?1 ORDER BY rank LIMIT ?2",
                params![query, most, CUT],
                |row| Ok((row.get::<_, i64>(0)?, row.get(1)?, row.get(2)?)),
            )?;
            for (task, title, excerpt) in bodies {
                if out.len() >= limit {
                    return Ok(());
                }
                let target = SearchTarget::Task(TaskId(task));
                if !seen.contains(&target) {
                    out.push(SearchHit {
                        target,
                        title,
                        location: self.location(catalog, task)?,
                        excerpt: Some(excerpt),
                    });
                }
            }
            let comments = collect(
                self.conn,
                "SELECT c.lid, c.task, t.title, snippet(search_comment, 0, '', '', ?3, 16)
                 FROM search_comment s JOIN comment c ON c.lid = s.rowid
                 JOIN task t ON t.lid = c.task
                 WHERE search_comment MATCH ?1 ORDER BY s.rank LIMIT ?2",
                params![query, most, CUT],
                |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?, row.get(2)?, row.get(3)?)),
            )?;
            for (comment, task, title, excerpt) in comments {
                if out.len() >= limit {
                    return Ok(());
                }
                out.push(SearchHit {
                    target: SearchTarget::Comment(TaskId(task), CommentId(comment)),
                    title,
                    location: self.location(catalog, task)?,
                    excerpt: Some(excerpt),
                });
            }
        }
        let sql = format!(
            "SELECT a.lid, a.name, a.task FROM attachment a JOIN task t ON t.lid = a.task
             WHERE 1 {} ORDER BY a.created DESC, a.lid LIMIT ?1",
            contains("a.name_key", words.len())
        );
        let most = i64::try_from(limit.saturating_sub(out.len())).unwrap_or(i64::MAX);
        let mut values: Vec<&dyn rusqlite::ToSql> = vec![&most];
        values.extend(words.iter().map(|word| word as &dyn rusqlite::ToSql));
        let files = collect(self.conn, &sql, &values[..], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?, row.get::<_, i64>(2)?))
        })?;
        for (file, name, task) in files {
            out.push(SearchHit {
                target: SearchTarget::Attachment(TaskId(task), AttachmentId(file)),
                title: name,
                location: self.location(catalog, task)?,
                excerpt: None,
            });
        }
        Ok(())
    }

    /// The path of a task's first folder. For a subtask that is in none, that of its parents.
    fn location(&self, catalog: &Catalog, task: i64) -> Result<String> {
        let first: Option<String> =
            value(self.conn, "SELECT folders FROM task WHERE lid = ?1", [task])?;
        let first = ids_from_text(first.as_deref().unwrap_or_default(), FolderId)?;
        let folder = match first.first() {
            Some(folder) => Some(*folder),
            None => value(
                self.conn,
                "SELECT folder FROM task_home WHERE task = ?1 ORDER BY folder LIMIT 1",
                [task],
            )?
            .map(FolderId),
        };
        Ok(folder.map(|f| catalog.location(f)).unwrap_or_default())
    }
}

/// Conditions that a column contains the parameters from ?2 on.
fn contains(column: &str, words: usize) -> String {
    (0..words).map(|i| format!(" AND instr({column}, ?{}) > 0", i + 2)).collect()
}

/// Only to have the same order every time.
fn place_of(target: SearchTarget) -> i64 {
    match target {
        SearchTarget::Folder(id) => id.0,
        SearchTarget::Task(id) | SearchTarget::Comment(id, _) | SearchTarget::Attachment(id, _) => {
            id.0
        }
    }
}

/// A query for words that begin with the given ones. The index splits "HD-1042" into two words,
/// so it is searched as a phrase. `None` if there is nothing to look up.
fn match_query(words: &[&str]) -> Option<String> {
    let phrases: Vec<String> = words
        .iter()
        .filter(|word| word.chars().any(char::is_alphanumeric))
        .map(|word| format!("\"{}\"*", word.replace('"', " ")))
        .collect();
    (!phrases.is_empty()).then(|| phrases.join(" AND "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queries_cannot_break_the_syntax() {
        assert_eq!(match_query(&["oak", "hd-1042"]).unwrap(), "\"oak\"* AND \"hd-1042\"*");
        assert_eq!(match_query(&["a\"b", "--"]).unwrap(), "\"a b\"*");
        assert_eq!(match_query(&["*", "()"]), None);
    }
}
