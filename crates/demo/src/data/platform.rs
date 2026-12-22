//! The Platform space, the Sensors backlog and the archive.

use model::{Edit, FieldValue, Problem, Schedule, TaskId};

use super::mention;
use crate::builder::{Builder, Row, point, span, undated};
use crate::dataset::Seed;
use crate::known::people::{
    BRAM, COSMO, FORMER, INES, LOTTE, MARA, ODALYS, ONE_NAME, PELL, RAVI, THEO, YUNA,
};
use crate::known::statuses::{
    BACKLOG, BLOCKED, CANCELLED, DONE, HIDDEN_SHIPPED, HIDDEN_TRIAGE, IN_PROGRESS, IN_REVIEW,
    READY, UNKNOWN, WAITING,
};
use crate::known::{fields, folders, tasks};

/// Ideas nobody has planned yet: a good test for views that live on dates.
const SENSORS: &[Row] = &[
    span(0, "Salt-proof connector for all sensors", READY, &[PELL], 9, 10),
    undated(0, "Find out why the leak sensor hates Mondays", BACKLOG, &[]),
    undated(0, "Cheaper temperature probe", BACKLOG, &[ODALYS]),
    undated(0, "Turbidity sensor from the old rover", HIDDEN_TRIAGE, &[FORMER]),
    span(0, "Calibration certificate for the depth sensor", WAITING, &[LOTTE], -9, 21),
    undated(0, "Current meter on loan", UNKNOWN, &[YUNA]),
    undated(0, "Shared time source for all sensors", BACKLOG, &[RAVI, PELL]),
    undated(0, "Hydrophone, just for fun", BACKLOG, &[ONE_NAME]),
];

const TELEMETRY: &[Row] = &[
    span(0, "Ingest", IN_PROGRESS, &[RAVI], -20, 45),
    span(1, "Drop duplicate packets at the gateway", IN_PROGRESS, &[RAVI], -19, 6),
    span(1, "Write down the packet format", IN_REVIEW, &[RAVI], -5, 6),
    span(1, "Compress positions before upload", READY, &[COSMO], 3, 8),
    span(0, "Alert when a boat stops reporting", IN_PROGRESS, &[RAVI], -4, 8),
    span(0, "Keep raw packets for ninety days", READY, &[RAVI], 1, 8),
    span(0, "Answer the harbour office about data access", IN_PROGRESS, &[RAVI], -2, 7),
    span(0, "Move the old dashboard to the new server", IN_PROGRESS, &[RAVI], -8, 12),
    undated(0, "Read the paper on tide prediction", BACKLOG, &[RAVI]),
    span(0, "Retry uploads after a lost connection", DONE, &[RAVI], -16, 5),
    point(0, "Telemetry ready for the season", BACKLOG, &[RAVI], 33),
    span(0, "Load test with twenty simulated boats", BACKLOG, &[COSMO, RAVI], 18, 6),
    span(0, "Dashboard for the control room", CANCELLED, &[RAVI], -30, 14),
];

const TOOLING: &[Row] = &[
    span(0, "One command to flash every board", IN_PROGRESS, &[COSMO], -8, 17),
    span(0, "Label printer driver", READY, &[ONE_NAME], 3, 3),
    span(1, "Labels that survive salt water", BACKLOG, &[ONE_NAME], 8, 5),
    undated(0, "Throw away the scripts nobody dares to touch", BACKLOG, &[]),
];

const RELEASES: &[Row] = &[
    span(0, "Nightly build for the bench rig", DONE, &[COSMO], -26, 9),
    span(0, "Sign firmware images", BLOCKED, &[COSMO, YUNA], -9, 13),
    point(0, "Release 0.14", READY, &[COSMO], 16),
    point(0, "Release 0.15", BACKLOG, &[COSMO], 44),
];

const ROVER: &[Row] = &[
    span(0, "Track assembly", HIDDEN_SHIPPED, &[FORMER], -300, 60),
    span(0, "Waterproof the battery box", HIDDEN_SHIPPED, &[FORMER, THEO], -250, 40),
    span(0, "First run on the beach", HIDDEN_SHIPPED, &[BRAM, FORMER], -190, 3),
    span(0, "Second run, with a spare fuse this time", HIDDEN_SHIPPED, &[BRAM], -180, 2),
    span(0, "Autonomous return", CANCELLED, &[FORMER], -170, 50),
    span(0, "Write down what we learned", DONE, &[INES], -110, 15),
];

pub(super) fn fill(b: &mut Builder) {
    b.rows(301, folders::SENSORS_BACKLOG, SENSORS);
    b.rows(321, folders::TELEMETRY, TELEMETRY);
    b.rows(341, folders::SHARED_TOOLING, TOOLING);
    b.rows(361, folders::RELEASE_ENGINEERING, RELEASES);
    b.rows(601, folders::TIDEPOOL_ROVER, ROVER);

    b.with(tasks::THREE_FOLDERS, |record| {
        record.task.folders =
            vec![folders::SENSORS_BACKLOG, folders::RELEASE_ENGINEERING, folders::WORKSHOP_MOVE];
    });
    b.with(tasks::BARE, |record| {
        record.task.author = None;
        record.followers.clear();
    });
    b.with(tasks::ESTIMATE_ONLY, |record| {
        record.task.schedule = Schedule::Backlog { duration: Some(3 * 480 + 240) };
    });
    b.with(tasks::DETAIL_NOT_LOADED, |record| {
        record.loaded = false;
        record.task.attachment_count = 2;
    });
    for (from, to) in [(343, 362), (362, 363), (363, 364), (324, 332), (332, 331), (601, 602)] {
        b.link(TaskId(from), TaskId(to));
    }
    for task in [341, 342, 361] {
        let value = FieldValue::Choices(vec!["Shore station".to_owned(), "Bench rig".to_owned()]);
        b.field(TaskId(task), fields::PLATFORMS, value);
    }
    b.describe(
        tasks::OVERDUE,
        "The gateway forwards some packets twice after a reconnect. Compare sequence numbers, keep the last 256.",
    );
    let nudge = format!("{} is this still happening?", mention(RAVI, "Ravi Venn"));
    b.comment(tasks::OVERDUE, COSMO, b.past(-4, 9, 50), &nudge, None);
    trouble(b);
}

/// Edits that need the user's decision, one of each kind.
fn trouble(b: &mut Builder) {
    let seed =
        |label: &str, edit, problem| Seed { label: label.to_owned(), edit, problem: Some(problem) };
    b.seed(seed(
        "Rename task",
        Edit::SetTitle(tasks::CONFLICT, "Alert when a boat stops reporting for 5 min".to_owned()),
        Problem::Conflict {
            mine: "Alert when a boat stops reporting for 5 min".to_owned(),
            theirs: "Alert when a boat stops reporting".to_owned(),
        },
    ));
    b.seed(seed(
        "Set status",
        Edit::SetStatus(tasks::REJECTED, DONE),
        Problem::Rejected {
            message: "Wrike did not accept the status “Done” because the field “Reviewers” is \
                      empty. Fill it in, then try again."
                .to_owned(),
        },
    ));
    b.seed(seed(
        "Add comment",
        Edit::AddComment {
            task: tasks::MAYBE_SENT,
            markup: format!(
                "Read-only access is fine. {} can you set it up?",
                mention(MARA, "Mara Okafor")
            ),
            reply_to: None,
        },
        Problem::MaybeSent,
    ));
    b.seed(seed(
        "Change importance",
        Edit::SetImportance(tasks::GONE, model::Importance::High),
        Problem::TaskGone,
    ));
    b.with(tasks::GONE, |record| record.deleted = true);
}
