//! Harbor Drone, as drawn in `docs/design/mockups`.

use model::{Edit, FieldValue, Importance, TaskId};

use super::mention;
use crate::builder::{Builder, Row, point, span};
use crate::dataset::Seed;
use crate::known::people::{INES, MARA, RAVI, THEO};
use crate::known::statuses::{BACKLOG, BLOCKED, DONE, IN_PROGRESS, IN_REVIEW, READY};
use crate::known::{fields, folders, tasks};

const ROWS: &[Row] = &[
    span(0, "Airframe", IN_PROGRESS, &[], -14, 33),
    span(1, "Finalise hull tolerances", DONE, &[MARA], -14, 5),
    span(1, "Machine prototype frame", IN_PROGRESS, &[THEO], -7, 11),
    span(1, "Water-ingress test", READY, &[THEO], 7, 4),
    point(1, "Seal supplier selected", READY, &[MARA], 11),
    span(0, "Navigation", IN_PROGRESS, &[], -11, 43),
    span(1, "Sonar driver port", IN_PROGRESS, &[INES], -11, 14),
    span(2, "Depth filter tuning", IN_PROGRESS, &[INES], -5, 8),
    span(1, "Shoreline drift model", IN_REVIEW, &[RAVI], -4, 15),
    span(1, "Replay harness for logs", READY, &[RAVI], 14, 9),
    span(1, "Harbour trial dry run", BACKLOG, &[INES], 24, 8),
    span(0, "Operator console", IN_PROGRESS, &[], -7, 38),
    span(1, "Live track overlay", IN_PROGRESS, &[MARA], -7, 12),
    span(1, "Offline chart packs", BLOCKED, &[RAVI], 0, 13),
    span(1, "Alarm acknowledgement flow", READY, &[MARA], 14, 7),
    span(1, "Accessibility pass", BACKLOG, &[MARA], 22, 6),
    point(0, "Pilot readiness review", READY, &[THEO], 32),
    span(0, "Certification paperwork", BACKLOG, &[THEO], 16, 15),
    span(1, "Draft hazard log", BACKLOG, &[THEO], 16, 8),
    span(1, "Insurance certificate", BACKLOG, &[THEO], 25, 6),
];

/// Predecessor and successor, as row numbers.
const LINKS: &[(i64, i64)] = &[
    (1, 2),
    (2, 3),
    (3, 4),
    (6, 8),
    (8, 9),
    (9, 10),
    (12, 14),
    (14, 15),
    (13, 14),
    (10, 16),
    (18, 19),
];

pub(super) fn fill(b: &mut Builder) {
    const FIRST: i64 = 101;
    b.rows(FIRST, folders::HARBOR_DRONE, ROWS);
    // In the mockups these end on a weekend, which imported plans really do.
    for (row, first, last) in [(13, 0, 12), (14, 14, 20), (15, 22, 27)] {
        let schedule = b.planned(b.day(first), b.day(last), false);
        b.with(TaskId(FIRST + row), |record| record.task.schedule = schedule);
    }
    for &(from, to) in LINKS {
        b.link(TaskId(FIRST + from), TaskId(FIRST + to));
    }
    for row in [2, 7, 12, 17] {
        b.with(TaskId(FIRST + row), |record| record.task.importance = Importance::High);
    }
    for (rows, subsystem) in [(0..=4, "Hull"), (5..=10, "Sensors"), (11..=15, "Console")] {
        for row in rows {
            let value = FieldValue::Choice(subsystem.to_owned());
            b.field(TaskId(FIRST + row), fields::SUBSYSTEM, value);
        }
    }
    shoreline_drift(b);
    others(b);
}

fn shoreline_drift(b: &mut Builder) {
    let task = tasks::SHORELINE_DRIFT;
    b.with(task, |record| {
        record.task.folders = vec![folders::HARBOR_DRONE, folders::SENSORS_BACKLOG];
        record.followers = vec![RAVI, INES, MARA];
    });
    b.describe(
        task,
        r#"Fit drift coefficients from the three autumn surveys, then compare against the tide-gauge baseline.<br /><br /><ul><li><label><input type="checkbox" checked="checked" />Import survey logs</label></li><li><label><input type="checkbox" checked="checked" />Fit coefficients</label></li><li><label><input type="checkbox" />Compare with tide gauges</label></li></ul>"#,
    );
    let first = b.comment(
        task,
        MARA,
        b.past(-4, 11, 20),
        "The pilots want this before the dry run, so please keep the first version simple.",
        None,
    );
    let reply = "Two coefficients per survey, nothing clever. Draft is up for review.";
    b.comment(task, RAVI, b.past(-3, 16, 5), reply, Some(first));
    let question = format!(
        "Residuals look good below 2 m. {} can you check the harbour mouth?",
        mention(RAVI, "Ravi Venn")
    );
    b.comment(task, INES, b.past(-1, 15, 42), &question, None);
}

fn others(b: &mut Builder) {
    b.describe(
        tasks::SONAR_DRIVER,
        "Port the driver from the bench rig to the boat controller. Keep the old packet format until the drift logger is replaced.",
    );
    b.describe(
        tasks::HARBOUR_TRIAL,
        "Full dry run alongside the quay: launch, one survey line, recovery. No divers in the water.",
    );
    b.comment(
        tasks::CHART_PACKS,
        MARA,
        b.past(-3, 10, 12),
        "The chart supplier has not answered since last week. Marking this as blocked.",
        None,
    );
    b.attach(
        tasks::HULL_TOLERANCES,
        "hull-tolerances-r4.pdf",
        Some("application/pdf"),
        Some(482_113),
        MARA,
        b.past(-10, 14, 30),
    );
    // The two edits the mockups show as pending.
    b.seed(Seed {
        label: "Set status".to_owned(),
        edit: Edit::SetStatus(tasks::CHART_PACKS, BLOCKED),
        problem: None,
    });
    b.with(tasks::CHART_PACKS, |record| record.task.status = IN_PROGRESS);
    b.seed(Seed {
        label: "Add comment".to_owned(),
        edit: Edit::AddComment {
            task: tasks::CHART_PACKS,
            markup: "Asked them again, and found a second supplier in case they stay silent."
                .to_owned(),
            reply_to: None,
        },
        problem: None,
    });
}
