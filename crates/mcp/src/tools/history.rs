//! What an agent has done, and what became of its requests.

use std::time::Duration;

use serde_json::{Value, json};

use super::act::still_open;
use super::args::Args;
use super::show::{Writer, compact};
use super::sight::Sight;
use super::{Said, fit};

/// So that an agent need not ask again and again.
const WAIT: Duration = Duration::from_secs(40);
const LOOK_AGAIN: Duration = Duration::from_millis(500);

pub(super) fn list_changes(sight: &Sight, mut args: Args) -> Said<Value> {
    let limit = args.count("limit", 20, 500)?;
    args.done()?;
    let writer = Writer::new(sight);
    // With other limits than now, it can neither take them back nor know what they were about.
    let reach = sight.access().reach();
    let changes = sight.host.changes_of(sight.client.id).into_iter();
    let changes = changes.filter(|change| change.reach == reach).take(limit).map(|change| {
        compact(json!({
            "change": change.id.0,
            "at": writer.time(change.at),
            "what": change.label,
            "created": change.created.iter().map(|id| id.0).collect::<Vec<_>>(),
            "created_folders": change.folders.iter().map(|id| id.0).collect::<Vec<_>>(),
            "deleted": change.deleted.iter().map(|(id, _)| id.0).collect::<Vec<_>>(),
            "deleted_folders": change.deleted_folders.iter().map(|(id, _)| id.0).collect::<Vec<_>>(),
            "taken_back": change.is_taken_back.then_some(true),
        }))
    });
    let (rows, _) = fit(changes.collect());
    Ok(json!({ "changes": rows }))
}

/// Text and not JSON, because the outcome is what the first call would have said.
pub(super) async fn get_request(sight: &Sight, mut args: Args) -> Said<String> {
    let id = u64::try_from(args.needed_id("request")?).unwrap_or_default();
    args.done()?;
    let until = tokio::time::Instant::now() + WAIT;
    loop {
        let request = sight.host.request(id, sight.client.id).ok_or_else(|| {
            format!(
                "There is no request {id}. Shrike may have been closed since, and then it was not \
                 done."
            )
        })?;
        if request.reach != sight.access().reach() {
            return Err(
                "The user has changed what you may see since then. Look at the tasks again."
                    .to_owned(),
            );
        }
        match request.outcome {
            Some(outcome) => return outcome,
            None if tokio::time::Instant::now() >= until => return Ok(still_open(id)),
            None => tokio::time::sleep(LOOK_AGAIN).await,
        }
    }
}
