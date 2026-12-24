//! Does what an agent wants, after asking the user if that is the rule.

use std::time::Duration;

use jiff::Timestamp;
use model::{BackendError, Edit, EditBatch, FolderId, Receipt, Schedule, TakenBy, TaskId};
use serde_json::{Map, Value, json};
use tokio::sync::{OwnedMutexGuard, oneshot};

use super::args::Args;
use super::draft::Known;
use super::gate::{Action, Shown, Verdict, judge};
use super::show::{USUAL_COLUMNS, Writer, compact};
use super::sight::{Sight, sorry};
use super::{Said, plan};
use crate::access::Rule;
use crate::book::{Change, ChangeId, Client, ClientId};
use crate::host::{Host, Question};
use crate::wire::Answer;

/// After this an agent gets a number to ask again. Many give up after a minute, and would then
/// try the same once more.
const HELD: Duration = Duration::from_secs(45);
/// A question that nobody has answered by then is a no: later the user would not know any more
/// what it was about.
const EXPIRES: Duration = Duration::from_mins(10);
/// Questions of one agent that are open at the same time.
const QUESTIONS: usize = 5;
/// In seconds. Before the first change of an agent on a day, a snapshot is taken.
const DAY: i64 = 24 * 3600;
/// Tasks that are shown as they are after the change.
const SHOWN: usize = 20;

/// What came of an attempt.
enum Outcome {
    Done(String),
    /// The user has to be asked about this.
    Ask(Agreed),
}

/// What the user says yes to.
#[derive(PartialEq)]
struct Agreed {
    action: Action,
    shown: Shown,
}

const CALLED_OFF: &str = "This was called off.";
const GONE: &str = "The user has taken away your access to Shrike, or Shrike is closing.";

/// Does it, or asks first. `canceled` is when nobody waits for the answer any more.
pub(super) async fn act(
    host: &Host,
    client: Client,
    tool: &'static str,
    args: Map<String, Value>,
    mut canceled: oneshot::Receiver<()>,
) -> Answer {
    // Whatever still waits for its turn can be called off. What has begun runs to its end.
    let turn = tokio::select! {
        biased;
        _ = &mut canceled => return Answer::error(CALLED_OFF),
        turn = host.writing() => turn,
    };
    let agreed = match attempt(host, turn, client.id, tool, args.clone(), None).await {
        Ok(Outcome::Done(text)) => return Answer { text, is_error: false },
        Ok(Outcome::Ask(agreed)) => agreed,
        Err(why) => return Answer::error(why),
    };
    if host.open_requests(client.id) >= QUESTIONS {
        return Answer::error(format!(
            "The user has to answer {QUESTIONS} questions of yours first. Wait for that, or tell \
             them. Nothing was changed."
        ));
    }
    let request = host.add_request(&client);
    let (withdraw, withdrawn) = oneshot::channel();
    let mut asking = tokio::spawn(ask(
        host.clone(),
        client,
        request,
        agreed.shown.clone(),
        withdrawn,
        move |host: Host, id: ClientId| async move {
            let turn = host.writing().await;
            attempt(&host, turn, id, tool, args, Some(agreed)).await
        },
    ));
    let outcome = tokio::select! {
        outcome = &mut asking => outcome.unwrap_or_else(|_| Err(broken())),
        _ = canceled => {
            // It has no effect if the user has already said yes.
            let _told = withdraw.send(());
            Err(CALLED_OFF.to_owned())
        }
        () = tokio::time::sleep(HELD) => {
            // From now on the question lives without this call.
            return Answer { text: still_open(request), is_error: false };
        }
    };
    match outcome {
        Ok(text) => Answer { text, is_error: false },
        Err(why) => Answer::error(why),
    }
}

pub(super) fn still_open(request: u64) -> String {
    json!({
        "request": request,
        "state": "The user has not answered yet, so nothing has changed so far. Do not try the \
                  same again. Tell the user that Shrike has a question for them, and ask with \
                  get_request later.",
    })
    .to_string()
}

fn broken() -> String {
    "Something went wrong in Shrike, and it is not known whether this was done. Look at the tasks \
     before you try again."
        .to_owned()
}

/// Waits for the user, and does it if they agree. Writes down the outcome.
async fn ask<F: Future<Output = Said<Outcome>>>(
    host: Host,
    client: Client,
    request: u64,
    shown: Shown,
    withdrawn: oneshot::Receiver<()>,
    go_on: impl FnOnce(Host, ClientId) -> F,
) -> Said<String> {
    let (question, answered) = Question::new(client.name, shown.label, shown.details);
    host.ask(question);
    let answer = tokio::select! {
        answer = answered.recv() => match answer {
            Ok(true) => Ok(()),
            // Closing the window is a no as well.
            _ => Err("The user said no. Do not try the same again, unless they ask for it."),
        },
        // Not if the sender is gone: then the call is over, and the question is still open.
        Ok(()) = withdrawn => Err(CALLED_OFF),
        () = tokio::time::sleep(EXPIRES) => {
            Err("The user did not answer in ten minutes. Nothing was changed.")
        }
    };
    // This takes the question away, if it is still shown.
    drop(answered);
    let outcome = match answer {
        Err(why) => Err(why.to_owned()),
        Ok(()) => match go_on(host.clone(), client.id).await {
            Ok(Outcome::Done(text)) => Ok(text),
            Ok(Outcome::Ask(..)) => Err(broken()),
            Err(why) => Err(why),
        },
    };
    host.finish_request(request, outcome.clone());
    outcome
}

/// Does it if the rules allow that, or if it is what the user has agreed to.
///
/// It runs to its end even if nobody waits for it any more, because a change that is stored has to
/// be written down as well.
async fn attempt(
    host: &Host,
    turn: OwnedMutexGuard<()>,
    client: ClientId,
    tool: &'static str,
    args: Map<String, Value>,
    agreed: Option<Agreed>,
) -> Said<Outcome> {
    let host = host.clone();
    let work = tokio::spawn(async move {
        let _turn = turn;
        let mut is_kept = false;
        loop {
            let sight = Sight::new(&host, host.client(client).ok_or(GONE)?);
            let plan = plan(&sight, tool, Args::new(args.clone())).await?;
            if plan.action == Action::Submit(Vec::new()) {
                return Ok(Outcome::Done(nothing(&plan.known)));
            }
            let verdict = judge(&sight, &plan).await?;
            let now = Agreed { action: plan.action, shown: verdict.shown.clone() };
            match &agreed {
                Some(agreed) if *agreed != now => {
                    return Err("Something has changed while the user was asked, so this was not \
                                done. Look again before you try again."
                        .to_owned());
                }
                None if verdict.rule != Rule::Allow => return Ok(Outcome::Ask(now)),
                _ => {}
            }
            if !is_kept && needs_snapshot(&sight).await? {
                keep(&sight).await?;
                // That takes a moment, in which others go on working. So decide anew.
                is_kept = true;
                continue;
            }
            // Planning takes a moment as well, and the user may have closed the door meanwhile.
            sight.host.client(client).ok_or(GONE)?;
            return carry_out(&sight, now.action, &plan.known, verdict).await.map(Outcome::Done);
        }
    });
    work.await.unwrap_or_else(|_| Err(broken()))
}

fn nothing(known: &Known) -> String {
    let text = "Nothing was changed, because everything is already like that.";
    if known.notes.is_empty() {
        return text.to_owned();
    }
    json!({ "done": "Nothing was changed.", "notes": known.notes }).to_string()
}

/// Whether to keep how things are now, before this agent changes something. It is enough to have
/// that once a day, whether or not something came of it: many would push out the ones from before.
/// There is nothing to keep before the first sync is over.
async fn needs_snapshot(sight: &Sight) -> Said<bool> {
    if !sight.was_synced().await? {
        return Ok(false);
    }
    let now = sight.now.timestamp();
    // One from the future was taken while the clock was wrong, and nobody knows when.
    let is_recent = |at: Timestamp| (0..DAY).contains(&(now.as_second() - at.as_second()));
    let client = sight.host.client(sight.client.id).ok_or(GONE)?;
    if !client.kept.is_some_and(is_recent) {
        return Ok(true);
    }
    let snapshots = sight.backend().snapshots().await.map_err(|error| sorry(&error))?;
    Ok(!snapshots.first().is_some_and(|snapshot| is_recent(snapshot.taken)))
}

async fn keep(sight: &Sight) -> Said<()> {
    let label = format!("Before a change by {}", sight.client.name);
    match sight.backend().take_snapshot(label, TakenBy::Itself).await {
        Ok(taken) => {
            let note = sight.host.change(sight.client.id, |client| client.kept = Some(taken.taken));
            if note.await.is_err() {
                tracing::warn!("when a snapshot was taken for an agent could not be saved");
            }
            Ok(())
        }
        Err(error) => Err(format!(
            "Shrike keeps a snapshot before an agent changes something, and that did not work now, \
             so nothing was changed. Tell the user: {error}"
        )),
    }
}

async fn carry_out(sight: &Sight, action: Action, known: &Known, verdict: Verdict) -> Said<String> {
    let edits = match action {
        Action::TakeBack(id) => {
            sight.host.revert(id).await.map_err(|error| match error {
                // The reason can have numbers of what is hidden.
                BackendError::Invalid(_) if sight.is_limited() => {
                    "This cannot be taken back now. A folder that it made may not be empty any \
                     more. Ask the user to look at it in Shrike."
                        .to_owned()
                }
                error => sorry(&error),
            })?;
            return Ok(json!({ "taken_back": id.0 }).to_string());
        }
        Action::Submit(edits) => edits,
    };
    let label = format!("{} ({})", verdict.shown.label, sight.client.name);
    let batch = EditBatch { label, edits: edits.clone() };
    let receipt = sight.backend().submit(batch).await;
    let mut receipt = receipt.map_err(|error| refused(sight, &error, &edits))?;
    // In the order in which the agent has asked for them.
    let mut created: Vec<_> = receipt.created.into_iter().enumerate().collect();
    created.sort_by_key(|(nth, _)| known.asked(*nth));
    receipt.created = created.into_iter().map(|(_, id)| id).collect();
    let change = note(sight, &edits, known, &receipt, &verdict).await;
    tracing::info!(edits = edits.len(), "an agent has changed something");
    Ok(report(sight, &edits, &receipt, &verdict, change.ok(), &known.notes).await)
}

fn refused(sight: &Sight, error: &BackendError, edits: &[Edit]) -> String {
    let has = |test: fn(&Edit) -> bool| edits.iter().any(test);
    match error {
        // The reason has numbers of what is in it, and some of that may be hidden.
        BackendError::Invalid(_) if has(|edit| matches!(edit, Edit::DeleteFolder(_))) => {
            "This folder cannot be deleted. It is a space, or it is not empty.".to_owned()
        }
        // The circle can go through tasks that are hidden.
        BackendError::Invalid(_)
            if sight.is_limited()
                && has(|edit| matches!(edit, Edit::AddLink { .. } | Edit::AddParent(..))) =>
        {
            "Shrike cannot do this. Tasks may already be linked, need dates for this kind of link, \
             or would wait for each other or be below each other in a circle. Ask the user to look \
             at it."
                .to_owned()
        }
        error => sorry(error),
    }
}

/// It is done by now, so a list that cannot be saved is no reason to say that it failed.
async fn note(
    sight: &Sight,
    edits: &[Edit],
    known: &Known,
    receipt: &Receipt,
    verdict: &Verdict,
) -> Result<ChangeId, BackendError> {
    let mut deleted: Vec<(TaskId, String)> = Vec::new();
    let mut deleted_folders: Vec<(FolderId, String)> = Vec::new();
    let (mut restored, mut restored_folders, mut moved) = (Vec::new(), Vec::new(), Vec::new());
    let mut renamed_folders = Vec::new();
    let folder_title = |id: &FolderId| {
        sight.catalog.folders.get(id).map(|folder| folder.title.clone()).unwrap_or_default()
    };
    for edit in edits {
        match edit {
            Edit::DeleteTask(id) => {
                let title = known.tasks.get(id).map(|task| task.title.clone());
                deleted.push((*id, title.unwrap_or_default()));
            }
            Edit::RestoreTask(id) => restored.push(*id),
            Edit::RestoreFolder(id) => restored_folders.push(*id),
            Edit::SetSchedule(id, _) => {
                let before = known.tasks.get(id).map(|task| task.schedule);
                if !matches!(before, Some(Schedule::Backlog { .. })) {
                    moved.push(*id);
                }
            }
            Edit::DeleteFolder(id) => deleted_folders.push((*id, folder_title(id))),
            Edit::RenameFolder(id, _) => renamed_folders.push((*id, folder_title(id))),
            _ => {}
        }
    }
    let noted = sight.host.note(Change {
        id: ChangeId(0),
        client: sight.client.id,
        by: sight.client.name.clone(),
        at: sight.now.timestamp(),
        label: verdict.shown.label.clone(),
        back: verdict.back.clone(),
        size: verdict.size,
        undo: receipt.undo,
        created: receipt.created.clone(),
        folders: receipt.folders.clone(),
        tasks: verdict.tasks.clone(),
        into: verdict.folders.clone(),
        restored,
        restored_folders,
        renamed_folders,
        moved,
        deleted,
        deleted_folders,
        went_along: verdict.along.clone(),
        reach: sight.access().reach(),
        is_taken_back: false,
    });
    let noted = noted.await;
    if noted.is_err() {
        tracing::warn!("the list of what agents have changed could not be saved");
    }
    noted
}

/// What an agent needs to go on: the new ids, and how the tasks look now.
async fn report(
    sight: &Sight,
    edits: &[Edit],
    receipt: &Receipt,
    verdict: &Verdict,
    change: Option<ChangeId>,
    notes: &[String],
) -> String {
    let mut ids = receipt.created.clone();
    for id in edits.iter().filter_map(Edit::task) {
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    ids.truncate(SHOWN);
    // New folders are only in a new catalog.
    let sight = Sight::new(&sight.host, sight.client.clone());
    let tasks = sight.some(&ids).await.unwrap_or_default();
    let mut writer = Writer::new(&sight);
    let rows: Vec<Value> = ids
        .iter()
        .filter_map(|id| tasks.get(id))
        .map(|task| writer.task(task, &USUAL_COLUMNS, &[]))
        .collect();
    compact(json!({
        "done": verdict.shown.label,
        "change": change.map(|id| id.0),
        "created": receipt.created.iter().map(|id| id.0).collect::<Vec<_>>(),
        "created_folders": receipt.folders.iter().map(|id| id.0).collect::<Vec<_>>(),
        "tasks_now": rows,
        "notes": notes,
        "folders": writer.folders(),
    }))
    .to_string()
}

#[cfg(test)]
#[expect(non_snake_case, reason = "capability tests are named cap_<capability>__<criterion>")]
mod tests {
    use std::sync::Arc;

    use demo::DemoBackend;
    use demo::known::tasks::BARE;
    use jiff::civil::Weekday;
    use model::Backend;

    use super::*;
    use crate::access::Access;
    use crate::host::Surroundings;
    use crate::tools::call;

    async fn asking() -> (DemoBackend, Host, Client) {
        let backend = DemoBackend::new();
        let clock = backend.clock().clone();
        let around = Surroundings {
            now: Arc::new(move || clock.now()),
            first_weekday: Weekday::Monday,
            fixed_key: None,
        };
        let host = Host::new(Arc::new(backend.clone()), around);
        host.load().await.unwrap();
        host.add("Agent", Access::asking()).await.unwrap();
        let client = host.clients().remove(0);
        (backend, host, client)
    }

    fn arguments(value: Value) -> Map<String, Value> {
        let Value::Object(arguments) = value else { panic!("no object") };
        arguments
    }

    /// Time jumps ahead here when nothing else happens.
    #[tokio::test(start_paused = true)]
    async fn cap_agents__ask_a_call_that_waits_long_gets_a_number() {
        let (backend, host, client) = asking().await;
        let delete = arguments(json!({ "ids": [BARE.0] }));
        let (_cancel, canceled) = oneshot::channel();
        let answer = call(&host, client.clone(), "delete_tasks", delete, canceled).await;
        let answer: Value = serde_json::from_str(&answer.text).unwrap();
        let request = answer["request"].clone();
        assert!(answer["state"].as_str().unwrap().contains("has not answered yet"));
        assert!(backend.detail(BARE).await.is_ok());

        let ask = async || {
            let (_cancel, canceled) = oneshot::channel();
            let about = arguments(json!({ "request": request }));
            call(&host, client.clone(), "get_request", about, canceled).await
        };
        assert!(ask().await.text.contains("has not answered yet"));
        host.questions().recv().await.unwrap().answer(true);
        let answer = ask().await;
        assert!(answer.text.contains("Delete"), "{}", answer.text);
        assert!(backend.detail(BARE).await.is_err());
        assert_eq!(host.changes().len(), 1);
    }

    #[tokio::test]
    async fn a_change_that_is_called_off_before_its_turn_is_not_made() {
        let (backend, host, client) = asking().await;
        host.change(client.id, |client| {
            client.access.rules.insert(crate::access::Kind::Delete, Rule::Allow);
        })
        .await
        .unwrap();
        let turn = host.writing().await;
        let (cancel, canceled) = oneshot::channel();
        cancel.send(()).unwrap();
        let delete = arguments(json!({ "ids": [BARE.0] }));
        let answer = call(&host, client, "delete_tasks", delete, canceled).await;
        assert_eq!(answer, Answer::error(CALLED_OFF));
        drop(turn);
        assert!(backend.detail(BARE).await.is_ok());
    }

    #[tokio::test(start_paused = true)]
    async fn cap_agents__ask_a_question_that_nobody_answers_becomes_a_no() {
        let (backend, host, client) = asking().await;
        let delete = arguments(json!({ "ids": [BARE.0] }));
        let (_cancel, canceled) = oneshot::channel();
        call(&host, client, "delete_tasks", delete, canceled).await;
        let question = host.questions().recv().await.unwrap();
        question.over().await;
        question.answer(true);
        tokio::time::sleep(EXPIRES).await;
        assert!(backend.detail(BARE).await.is_ok());
        assert!(host.changes().is_empty());
    }
}
