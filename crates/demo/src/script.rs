//! Things that happen without the user, for testing how views react.

use std::time::Duration;

use model::{ContactId, Edit, Importance, Side, SyncPhase};

use crate::data::mention;
use crate::known::{people, statuses, tasks};

/// A list of events with waits between them.
///
/// Start one with [`DemoBackend::play`](crate::DemoBackend::play), or run all of it at once with
/// [`DemoBackend::play_now`](crate::DemoBackend::play_now).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Script(pub(crate) Vec<(Duration, Step)>);

#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    /// Somebody changes something in Wrike and the next sync brings it here.
    Colleague(ContactId, Edit),
    /// The connection changes. Edits wait while it is anything but idle or syncing.
    Phase(SyncPhase),
    /// Wrike will refuse the next edit it receives, with this explanation.
    RefuseNext(String),
}

impl Script {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a step that happens `wait` after the one before it.
    pub fn then(mut self, wait: Duration, step: Step) -> Self {
        self.0.push((wait, step));
        self
    }

    /// Half a minute with busy colleagues: status and date changes, an assignment and a mention
    /// for the user, a reordered list and a deleted task. Needs the standard data set.
    pub fn busy_morning() -> Self {
        let mention = mention(people::RAVI, "Ravi Venn");
        let comment = |task, markup: String| Edit::AddComment { task, markup, reply_to: None };
        let edits = [
            (people::MARA, Edit::SetStatus(tasks::TRACK_OVERLAY, statuses::IN_REVIEW)),
            (
                people::INES,
                comment(
                    tasks::SHORELINE_DRIFT,
                    format!("{mention} the harbor mouth looks right now. Thank you!"),
                ),
            ),
            (people::MARA, Edit::AddAssignee(tasks::WATER_INGRESS_TEST, people::RAVI)),
            (people::THEO, Edit::SetStatus(tasks::PROTOTYPE_FRAME, statuses::BLOCKED)),
            (people::THEO, Edit::SetImportance(tasks::WATER_INGRESS_TEST, Importance::High)),
            (
                people::MARA,
                Edit::MoveNextTo {
                    task: tasks::PILOT_REVIEW,
                    anchor: tasks::AIRFRAME,
                    side: Side::Above,
                },
            ),
            (people::INES, Edit::DeleteTask(tasks::HARBOR_TRIAL)),
        ];
        edits.into_iter().fold(Self::new(), |script, (who, edit)| {
            script.then(Duration::from_secs(4), Step::Colleague(who, edit))
        })
    }

    /// Up to three things that concern the user, each after its wait: a mention and two
    /// assignments. Needs the standard data set.
    pub fn news(waits: &[Duration]) -> Self {
        let mention = mention(people::RAVI, "Ravi Venn");
        let markup = format!("{mention} is <b>drift</b> &lt; 2 m &amp; falling?");
        let edits = [
            (
                people::INES,
                Edit::AddComment { task: tasks::SHORELINE_DRIFT, markup, reply_to: None },
            ),
            (people::MARA, Edit::AddAssignee(tasks::WATER_INGRESS_TEST, people::RAVI)),
            (people::THEO, Edit::AddAssignee(tasks::NAVIGATION, people::RAVI)),
        ];
        waits.iter().zip(edits).fold(Self::new(), |script, (wait, (who, edit))| {
            script.then(*wait, Step::Colleague(who, edit))
        })
    }

    /// The connection drops for ten seconds and comes back.
    pub fn short_outage() -> Self {
        Self::new()
            .then(Duration::ZERO, Step::Phase(SyncPhase::Offline))
            .then(Duration::from_secs(10), Step::Phase(SyncPhase::Idle))
    }
}
