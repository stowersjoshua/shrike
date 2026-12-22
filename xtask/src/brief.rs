//! `brief`: what a fresh session needs to know, in at most 40 lines and without network.

use crate::caps;
use crate::claims::Board;
use crate::repo::{self, MAIN};
use crate::report::Res;
use crate::sh::git_maybe;

pub fn show() -> Res<()> {
    let mut lines = Vec::new();
    // The goal is one paragraph in AGENTS.md; that stays its only copy.
    let agents = repo::read("AGENTS.md")?;
    if let Some(goal) = agents.split("\n\n").find_map(|part| part.split_once("**Goal:**")) {
        lines.push(format!("Goal:{}", goal.1.replace('\n', " ")));
    }
    // In a checkout without the remote there is still something to say.
    let board = Board::known().ok();
    let slug = repo::current_task();
    let task = slug.as_ref().and_then(|slug| Some((slug, board.as_ref()?.tasks.get(slug)?)));
    if let Some((slug, task)) = task {
        lines.push(format!("Task {slug}: {}", task.goal));
        lines.push(format!("  you may change: {}", task.owns.join(", ")));
        if !task.out_of_scope.is_empty() {
            lines.push(format!("  not part of it: {}", task.out_of_scope.join("; ")));
        }
        if !task.context.is_empty() {
            lines.push(format!("  read: {}", task.context.join(", ")));
        }
        if !task.notes.is_empty() {
            lines.push(format!("  notes: {}", task.notes));
        }
        let (capabilities, _) = caps::load()?;
        let (proofs, _) = caps::proofs(&capabilities)?;
        for capability in task.capabilities.iter().filter_map(|id| capabilities.get(id)) {
            let missing = caps::unproven(capability, &proofs);
            lines.push(format!("  {} ({}):", capability.id, capability.outcome));
            let open = capability.criteria.iter().filter(|c| missing.contains(&c.id.as_str()));
            lines.extend(open.map(|c| {
                format!(
                    "    unproven {}: given {}, when {}, then {}",
                    c.id, c.given, c.when, c.then
                )
            }));
        }
    } else if let Some(board) = &board {
        let open: Vec<&str> = board
            .tasks
            .iter()
            .filter(|(slug, task)| board.obstacle(slug, task).is_none())
            .map(|(slug, _)| slug.as_str())
            .collect();
        lines.push(format!("No task claimed here. Ready: {}", open.join(", ")));
    }
    if let Some(log) = git_maybe(&["log", "-5", "--format=  %h %s", MAIN]) {
        lines.push(format!("Landed last:\n{log}"));
    }
    let text = lines.join("\n");
    for line in text.lines().take(39) {
        println!("{line}");
    }
    if text.lines().count() > 39 {
        println!("(more: cargo xtask caps, docs/tasks)");
    }
    Ok(())
}
