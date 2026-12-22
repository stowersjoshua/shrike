//! The Operations and Personal spaces.

use model::{ContactId, FieldValue, TaskId};

use crate::builder::{Builder, Row, point, span, undated};
use crate::known::people::{BRAM, CJK_NAME, CREW_GROUP, INES, LOTTE, MARA, NOOR, RAVI, THEO};
use crate::known::statuses::{
    CLOSED, DECLINED, FINISHED, HIRED, OFFER, ON_SITE, PHONE_CALL, REQUESTED, SCHEDULED, SOURCING,
    TO_DO, UNDER_WAY, WAITING,
};
use crate::known::{fields, folders, item_types, tasks};

const SITE_DAYS: &[Row] = &[
    span(0, "اختبار أجهزة الاستشعار في الميناء القديم", SCHEDULED, &[INES], 15, 3),
    span(0, "סיור ברציף 7 עם Harbour Office (בשעה 14:30)", REQUESTED, &[NOOR], 22, 1),
    span(0, "🚢 Demo day for the harbour authority 🎉👩🏽‍🔧🏴‍☠️", SCHEDULED, &[MARA, RAVI], 30, 1),
    span(0, "Yearly safety briefing for everybody on site", SCHEDULED, &[], 10, 1),
    span(0, "港口水深测量现场说明会", REQUESTED, &[CJK_NAME], 36, 2),
    span(0, "First-aid course", CLOSED, &[NOOR], -12, 2),
];

const HIRING: &[Row] = &[
    span(0, "Embedded developer", UNDER_WAY, &[NOOR], -14, 60),
    span(1, "Candidate A", ON_SITE, &[THEO, RAVI], 2, 1),
    span(1, "Candidate B", PHONE_CALL, &[RAVI], 0, 1),
    span(1, "Candidate C", DECLINED, &[NOOR], -10, 4),
    span(0, "Boat technician", UNDER_WAY, &[NOOR], -14, 40),
    span(1, "Candidate D", OFFER, &[BRAM], -3, 8),
    span(1, "Candidate E", HIRED, &[BRAM], -12, 9),
    undated(0, "Summer intern", SOURCING, &[]),
];

const MOVE: &[Row] = &[
    span(0, "Pack the electronics bench", UNDER_WAY, &[LOTTE], -5, 8),
    span(0, "Movers for the milling machine", WAITING, &[LOTTE], 3, 2),
    point(0, "Hand back the old keys", SCHEDULED, &[LOTTE], 11),
    span(0, "Label every single box", UNDER_WAY, &[CREW_GROUP], -4, 7),
    undated(0, "Decide who gets the window seat", REQUESTED, &[]),
];

const PAPERS: &[Row] = &[
    span(0, "Renew the harbour launch permit", WAITING, &[NOOR], -20, 24),
    span(0, "Boat insurance for the season", REQUESTED, &[NOOR], 6, 12),
];

const ERRANDS: &[Row] = &[
    span(0, "Book the train to the coast", TO_DO, &[RAVI], 3, 1),
    span(0, "Expenses for December", TO_DO, &[RAVI], -5, 3),
    undated(0, "New rain jacket", TO_DO, &[RAVI]),
    span(0, "Return the borrowed drysuit", FINISHED, &[RAVI], -7, 3),
];

pub(super) fn fill(b: &mut Builder) {
    b.rows(401, folders::SITE_DAYS, SITE_DAYS);
    b.rows(421, folders::Q1_HIRING, HIRING);
    b.rows(441, folders::WORKSHOP_MOVE, MOVE);
    b.rows(461, folders::LONG_TITLE, PAPERS);
    b.rows(501, folders::ERRANDS, ERRANDS);

    b.with(tasks::THIRTY_ASSIGNEES, |record| {
        record.task.assignees = (1..=30).map(ContactId).collect();
    });
    for task in [422, 423, 424, 426, 427] {
        b.with(TaskId(task), |record| record.task.item_type = Some(item_types::CANDIDATE));
    }
    for (task, budget) in [(441, "300"), (442, "4800"), (404, "0")] {
        b.field(TaskId(task), fields::BUDGET, FieldValue::Number(budget.to_owned()));
    }
    for (task, day) in [(461, 12), (462, 43)] {
        let expires = FieldValue::Date(b.day(day));
        b.field(TaskId(task), fields::PERMIT_EXPIRES, expires);
    }
    b.link(TaskId(441), TaskId(442));
    b.link(TaskId(442), TaskId(443));
    b.describe(
        tasks::RIGHT_TO_LEFT_TITLE,
        "<b>المعدات:</b><ul><li>جهاز السونار الاحتياطي</li><li>بطاريتان</li><li>Laptop مع خرائط الميناء</li></ul>",
    );
}
