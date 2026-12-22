//! Finds tasks, folders, comments and files by their words.

use std::collections::BTreeSet;

use model::{Catalog, FolderId, SearchHit, SearchQuery, SearchTarget, Task, TaskId};

use crate::plan::Plan;
use crate::world::World;

/// Titles first, best match on top; then descriptions, comments and file names.
pub(crate) fn run(world: &World, query: &SearchQuery) -> Vec<SearchHit> {
    let words: Vec<String> = query.text.split_whitespace().map(str::to_lowercase).collect();
    if words.is_empty() {
        return Vec::new();
    }
    let (catalog, plan) = (&*world.catalog, world.view());
    let tasks = plan.reachable();
    let records = || tasks.iter().filter_map(|id| plan.records.get(id));

    let mut ranked: Vec<(u8, bool, SearchHit)> = Vec::new();
    for folder in catalog.folders.values() {
        if let Some(rank) = title_rank(&folder.title, &words) {
            let above = folder.parents.first().map(|parent| catalog.location(*parent));
            let hit = SearchHit {
                target: SearchTarget::Folder(folder.id),
                title: folder.title.clone(),
                location: above.unwrap_or_default(),
                excerpt: None,
            };
            ranked.push((rank, false, hit));
        }
    }
    for record in records() {
        if let Some(rank) = title_rank(&record.task.title, &words) {
            let done = record.task.completed.is_some();
            let target = SearchTarget::Task(record.task.id);
            ranked.push((rank, done, hit(catalog, plan, &record.task, target, None)));
        }
    }
    // Open tasks before finished ones; the text makes the order the same on every run.
    ranked.sort_by(|(a, a_done, a_hit), (b, b_done, b_hit)| {
        (a, a_done, &a_hit.title, &a_hit.location).cmp(&(b, b_done, &b_hit.title, &b_hit.location))
    });
    let mut hits: Vec<SearchHit> = ranked.into_iter().map(|(_, _, hit)| hit).collect();

    if query.full_text {
        for record in records() {
            let task = &record.task;
            let mut add = |target, text: &str| {
                if let Some(excerpt) = excerpt(text, &words) {
                    hits.push(hit(catalog, plan, task, target, Some(excerpt)));
                }
            };
            add(SearchTarget::Task(task.id), &plain(&record.description));
            for comment in &record.comments {
                add(SearchTarget::Comment(task.id, comment.id), &plain(&comment.markup));
            }
            for file in &record.attachments {
                add(SearchTarget::Attachment(task.id, file.id), &file.name);
            }
        }
    }
    hits.truncate(query.limit);
    hits
}

/// Smaller is better: the start of the title, the start of a word, anywhere.
fn title_rank(title: &str, words: &[String]) -> Option<u8> {
    let title = title.to_lowercase();
    if !words.iter().all(|word| title.contains(word.as_str())) {
        return None;
    }
    let starts = |word: &String| {
        title.split(|c: char| !c.is_alphanumeric()).any(|part| part.starts_with(word.as_str()))
    };
    let first = words.first().is_some_and(|word| title.starts_with(word.as_str()));
    Some(if first {
        0
    } else if words.iter().all(starts) {
        1
    } else {
        2
    })
}

fn hit(
    catalog: &Catalog,
    plan: &Plan,
    task: &Task,
    target: SearchTarget,
    excerpt: Option<String>,
) -> SearchHit {
    let folder = nearest_folder(plan, task.id);
    SearchHit {
        target,
        title: task.title.clone(),
        location: folder.map(|folder| catalog.location(folder)).unwrap_or_default(),
        excerpt,
    }
}

/// A pure subtask is where its parent is.
fn nearest_folder(plan: &Plan, task: TaskId) -> Option<FolderId> {
    let mut seen = BTreeSet::new();
    let mut open = vec![task];
    while let Some(id) = open.pop() {
        let Some(task) = plan.task(id).filter(|_| seen.insert(id)) else { continue };
        if let Some(folder) = task.folders.first() {
            return Some(*folder);
        }
        open.extend(&task.parents);
    }
    None
}

/// Drops the tags, so that a search for "input" does not find every checklist.
fn plain(markup: &str) -> String {
    let mut text = String::with_capacity(markup.len());
    let mut inside = false;
    for c in markup.chars() {
        match c {
            '<' => inside = true,
            '>' if inside => {
                inside = false;
                text.push(' ');
            }
            _ if !inside => text.push(c),
            _ => {}
        }
    }
    let text = text.replace("&nbsp;", " ").replace("&lt;", "<").replace("&gt;", ">");
    text.replace("&amp;", "&").split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Some words around the first match, if all words occur.
fn excerpt(text: &str, words: &[String]) -> Option<String> {
    let lower = text.to_lowercase();
    if !words.iter().all(|word| lower.contains(word.as_str())) {
        return None;
    }
    let parts: Vec<&str> = text.split(' ').collect();
    let first = words.first()?;
    let at = parts.iter().position(|part| part.to_lowercase().contains(first.as_str()));
    let from = at.unwrap_or(0).saturating_sub(6);
    let to = (from + 16).min(parts.len());
    let start = if from > 0 { "… " } else { "" };
    let end = if to < parts.len() { " …" } else { "" };
    Some(format!("{start}{}{end}", parts[from..to].join(" ")))
}
