//! What agents can do.
//!
//! [`TOOLS`](catalog::TOOLS) describes the tools. Those that look are answered at once. Those that
//! change something make a [`gate::Plan`], and [`act`] does it if the rules and the user agree.

mod act;
mod args;
mod both;
mod catalog;
mod deleted;
mod draft;
mod gate;
mod history;
mod others;
mod places;
mod put_back;
mod query;
mod read;
mod schemas;
mod show;
mod sight;
mod snapshots;
mod tasks;
mod text;
mod words;

use serde_json::{Map, Value};
use tokio::sync::oneshot;

use self::args::Args;
use self::draft::Draft;
use self::gate::Plan;
use self::sight::Sight;
use crate::book::{ChangeId, Client};
use crate::host::Host;
use crate::wire::Answer;

pub(crate) use self::catalog::{INSTRUCTIONS, all, list, only_looks};

/// The error is a sentence for the agent: what happened and what to do next.
type Said<T> = Result<T, String>;

/// Bytes of one answer. Agents cut longer ones off, or put them where nobody reads them.
const LONGEST: usize = 60_000;

/// Runs a tool. `canceled` is when nobody waits for the answer any more.
pub(crate) async fn call(
    host: &Host,
    client: Client,
    tool: &str,
    arguments: Map<String, Value>,
    canceled: oneshot::Receiver<()>,
) -> Answer {
    let Some(tool) = catalog::find(tool) else {
        // The program that passes this on can be newer than this one.
        return Answer::error("Shrike does not know this tool.");
    };
    if !tool.is_offered(&client.access) {
        return Answer::error(
            "The user does not allow this tool. Only they can change that, in the preferences of \
             Shrike, under Agents.",
        );
    }
    if let Err(why) = Args::check(&arguments) {
        return Answer::error(why);
    }
    if tool.changes_something() {
        return act::act(host, client, tool.name, arguments, canceled).await;
    }
    let sight = Sight::new(host, client);
    let look = look(&sight, tool.name, Args::new(arguments));
    let said = tokio::select! {
        said = look => said,
        _ = canceled => Err("This was called off.".to_owned()),
    };
    match said {
        Ok(text) => Answer { text, is_error: false },
        Err(why) => Answer::error(why),
    }
}

async fn look(sight: &Sight, tool: &str, mut args: Args) -> Said<String> {
    let past;
    let sight = match catalog::LOOK_BACK.contains(&tool).then(|| args.id("snapshot")) {
        Some(Ok(Some(id))) => {
            past = sight.past(id).await?;
            &past
        }
        Some(Err(why)) => return Err(why),
        _ => sight,
    };
    let value = match tool {
        "get_status" => read::get_status(sight, args).await,
        "list_folders" => read::list_folders(sight, args).await,
        "list_people" => read::list_people(sight, args),
        "list_workflows" => read::list_workflows(sight, args),
        "list_fields" => read::list_fields(sight, args),
        "query_tasks" => query::query_tasks(sight, args).await,
        "get_tasks" => read::get_tasks(sight, args).await,
        "search" => read::search(sight, args).await,
        "get_file" => read::get_file(sight, args).await,
        "list_snapshots" => snapshots::list_snapshots(sight, args).await,
        "take_snapshot" => snapshots::take_snapshot(sight, args).await,
        "compare_snapshot" => snapshots::compare_snapshot(sight, args).await,
        "list_changes" => history::list_changes(sight, args),
        "get_request" => return history::get_request(sight, args).await,
        "sync_now" => {
            args.done()?;
            sight.backend().sync_now();
            Ok(Value::from("Shrike asks Wrike for changes now. That takes a moment."))
        }
        _ => Err("Shrike does not know this tool.".to_owned()),
    };
    value.map(|value| value.to_string())
}

/// What a tool that changes something would do. Changes nothing yet.
async fn plan(sight: &Sight, tool: &str, mut args: Args) -> Said<Plan> {
    if tool == "undo_change" {
        let id = u64::try_from(args.needed_id("change")?).unwrap_or_default();
        args.done()?;
        return Ok(Plan::from(ChangeId(id)));
    }
    let mut draft = Draft::new(sight);
    let it = &mut draft;
    match tool {
        "create_tasks" => tasks::create(it, args).await,
        "update_tasks" => tasks::update(it, args).await,
        "delete_tasks" => others::delete_tasks(it, args).await,
        "restore_tasks" => others::restore_tasks(it, args),
        "change_links" => others::change_links(it, args).await,
        "add_comment" => others::add_comment(it, args).await,
        "change_comment" => others::change_comment(it, args).await,
        "delete_comment" => others::delete_comment(it, args).await,
        "attach_file" => others::attach_file(it, args).await,
        "create_folder" => others::create_folder(it, args),
        "rename_folder" => others::rename_folder(it, args),
        "delete_folder" => others::delete_folder(it, args),
        "restore_folder" => others::restore_folder(it, args),
        "put_back" => put_back::put_back(it, args).await,
        _ => Err("Shrike does not know this tool.".to_owned()),
    }?;
    Ok(Plan::from(draft))
}

/// As many rows as one answer takes, and how many are left out. At least one, so that whoever
/// reads page by page gets on.
fn fit(rows: Vec<Value>) -> (Vec<Value>, usize) {
    let mut left = LONGEST;
    let all = rows.len();
    let mut fits = Vec::new();
    for row in rows {
        let size = row.to_string().len() + 1;
        if size > left && !fits.is_empty() {
            break;
        }
        left = left.saturating_sub(size);
        fits.push(row);
    }
    let left_out = all - fits.len();
    (fits, left_out)
}
