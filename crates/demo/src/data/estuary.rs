//! Estuary Mapper: 64 tasks, among them most of the awkward ones.

use model::{
    ApprovalStatus, CommentId, ContactId, FieldId, FieldValue, Importance, LinkKind, TaskId,
};

use super::{mention, texts};
use crate::builder::{Builder, Row, point, span, undated};
use crate::known::people::{
    BRAM, CJK_NAME, COSMO, CREW_GROUP, FORMER, INES, LONG_NAME, LOTTE, MARA, NOOR, ODALYS,
    ONE_NAME, PELL, PILOTS_GROUP, RAVI, RIGHT_TO_LEFT_NAME, THEO, YUNA,
};
use crate::known::statuses::{
    BACKLOG, BLOCKED, CANCELED, DONE, IN_PROGRESS, IN_REVIEW, ON_HOLD, READY,
};
use crate::known::{fields, folders, item_types, tasks};

const FIRST: i64 = 201;

const ROWS: &[Row] = &[
    span(0, "Survey planning", IN_PROGRESS, &[INES], -49, 68),
    span(1, "Survey plan for the spring campaign", IN_PROGRESS, &[INES, RAVI], -21, 33),
    span(1, "Tide windows for the season", DONE, &[YUNA], -42, 12),
    span(1, "Agree survey lines with the river authority", IN_REVIEW, &[INES], -10, 12),
    span(1, "Permit for the nature reserve", BLOCKED, &[NOOR], -28, 40),
    span(2, "Drawings for the permit", DONE, &[LOTTE], -28, 11),
    span(2, "Bird nesting statement", IN_PROGRESS, &[NOOR], -14, 19),
    point(1, "Survey plan approved", READY, &[INES], 18),
    span(0, "Hull refit", IN_PROGRESS, &[THEO], -35, 61),
    span(1, "Haul out and pressure wash", DONE, &[THEO, BRAM], -35, 3),
    span(1, "Inspect the keel cooler", DONE, &[BRAM], -32, 4),
    span(1, "Replace the thruster seals", IN_PROGRESS, &[BRAM, THEO], -6, 10),
    span(1, "Anode replacement", READY, &[BRAM], 4, 5),
    span(1, texts::LONG_TITLE, READY, &[LONG_NAME], 1, 9),
    span(1, "Paint and cure", BACKLOG, &[THEO], 9, 15),
    span(2, "Primer coat", BACKLOG, &[THEO], 9, 4),
    span(2, "Top coat", BACKLOG, &[THEO], 17, 5),
    point(1, "Back in the water", BACKLOG, &[THEO], 25),
    span(0, "Sonar stack", IN_PROGRESS, &[YUNA], -20, 70),
    span(1, "Mount for the second transducer", IN_PROGRESS, &[PELL], -12, 16),
    span(1, "Cable run through the deck gland", READY, &[PELL], 4, 4),
    span(
        1,
        "estuary_mapper_multibeam_frontend_firmware_v0.14.0-rc3+build.0112.release-candidate.signed.bin",
        IN_REVIEW,
        &[YUNA],
        -3,
        6,
    ),
    span(1, "Fix <b>\"depth & speed\"</b> labels when units = 'ft'", READY, &[RAVI], 2, 3),
    span(1, "Drift logger battery swap", READY, &[PELL], 7, 2),
    span(2, "Order battery packs", DONE, &[PELL], -13, 5),
    span(1, "Shared calibration target", IN_PROGRESS, &[COSMO], -6, 12),
    span(1, "Patch test over the old ferry berth", BACKLOG, &[YUNA, INES], 28, 4),
    span(2, "Roll", BACKLOG, &[YUNA], 28, 1),
    span(2, "Pitch and yaw", BACKLOG, &[YUNA], 29, 2),
    span(1, "Sound velocity profiles", IN_PROGRESS, &[ODALYS], -9, 14),
    span(1, "Decide between one and two transducers", IN_REVIEW, &[YUNA], -20, 23),
    span(1, "Release sonar firmware to the boat", READY, &[YUNA], 21, 4),
    span(0, "Mapping software", IN_PROGRESS, &[RAVI], -25, 80),
    span(1, "Tile store on disk", DONE, &[RAVI], -25, 15),
    span(1, "Gridding with uncertainty", IN_PROGRESS, &[RAVI, ODALYS], -11, 36),
    span(2, "Outlier filter", IN_PROGRESS, &[RAVI], -11, 12),
    span(2, "Edge blending between lines", READY, &[ODALYS], 2, 10),
    span(2, "Compare with last year's grid", BACKLOG, &[ODALYS], 14, 9),
    span(1, "Contour export", READY, &[RIGHT_TO_LEFT_NAME], 22, 10),
    span(1, "Chart symbols for wrecks", BACKLOG, &[CJK_NAME], 24, 8),
    span(1, "Color ramp that stays readable in sunlight", IN_REVIEW, &[ONE_NAME], -4, 9),
    span(0, "Field season", BACKLOG, &[INES], 35, 47),
    span(1, "Load the van", BACKLOG, &[CREW_GROUP], 35, 1),
    span(1, "Weekend survey at spring tide", BACKLOG, &[INES, PILOTS_GROUP], 39, 5),
    span(1, "Lines 1 to 12, upstream", BACKLOG, &[INES, THEO], 42, 10),
    span(1, "Lines 13 to 20, river mouth", BACKLOG, &[INES, THEO], 51, 11),
    span(1, "Repeat lines with poor overlap", BACKLOG, &[INES], 63, 5),
    span(1, "Recover the tide gauge", BACKLOG, &[BRAM], 77, 2),
    span(1, "Weekly battery check", READY, &[PELL], 0, 1),
    undated(1, "Spare propeller on board", BACKLOG, &[THEO]),
    span(0, "Data products", BACKLOG, &[ODALYS], 56, 60),
    span(1, "Depth grid, first draft", BACKLOG, &[ODALYS], 56, 12),
    span(1, "Depth grid, final", BACKLOG, &[ODALYS], 72, 15),
    span(1, "Report for the river authority", BACKLOG, &[INES], 77, 26),
    span(2, "Figures", BACKLOG, &[ODALYS], 77, 12),
    span(2, "Method chapter", BACKLOG, &[INES], 84, 12),
    span(1, "Public map tiles", BACKLOG, &[RAVI], 91, 12),
    span(1, "Archive the raw data", BACKLOG, &[], 105, 11),
    point(0, "Season review", BACKLOG, &[INES], 109),
    span(0, "Old mooring paperwork", CANCELED, &[FORMER], -60, 20),
    span(0, "Side-scan trial", ON_HOLD, &[YUNA], 10, 12),
    span(0, "Keep the tide gauge running", IN_PROGRESS, &[BRAM], -180, 547),
    undated(0, "Borrow the shore station", BACKLOG, &[]),
    point(0, "Handover to operations", BACKLOG, &[MARA, NOOR], 116),
];

const fn id(row: i64) -> TaskId {
    TaskId(FIRST + row)
}

pub(super) fn fill(b: &mut Builder) {
    b.rows(FIRST, folders::ESTUARY_MAPPER, ROWS);
    links(b);
    field_values(b);
    descriptions(b);
    attachments(b);
    discussion(b);
    approvals(b);

    for task in [tasks::RICH_DESCRIPTION, tasks::EVERY_FIELD, id(17), id(45)] {
        b.with(task, |record| record.task.importance = Importance::High);
    }
    for task in [tasks::MARKUP_IN_TITLE, id(39), id(57)] {
        b.with(task, |record| record.task.importance = Importance::Low);
    }
    // Needed by both the sonar and the mapping work.
    b.with(tasks::TWO_PARENTS, |record| record.task.parents = vec![id(18), id(32)]);
    b.with(tasks::RECURRING, |record| record.task.recurring = true);
    let weekend = b.planned(b.day(39), b.day(43), true);
    b.with(tasks::WEEKEND_WORK, |record| record.task.schedule = weekend);
    for task in [id(26), id(43)] {
        b.with(task, |record| record.task.item_type = Some(item_types::TEST_RUN));
    }
    b.with(tasks::LONG_TITLE, |record| record.task.item_type = Some(item_types::PURCHASE));
}

fn links(b: &mut Builder) {
    use LinkKind::{FinishToFinish, FinishToStart, StartToFinish, StartToStart};
    for (from, to) in [
        (2, 3),
        (3, 7),
        (5, 6),
        (9, 10),
        (10, 11),
        (11, 12),
        (12, 14),
        (16, 17),
        (19, 20),
        (20, 26),
        (17, 26),
        (30, 19),
        (26, 31),
        (33, 34),
        (35, 36),
        (36, 37),
        (42, 44),
        (51, 52),
        (52, 56),
        (53, 58),
    ] {
        b.link(id(from), id(to));
    }
    // Two days to cure.
    b.link_as(id(15), id(16), FinishToStart, 2);
    // The river mouth may start a day before the upstream lines are finished.
    b.link_as(id(44), id(45), FinishToStart, -1);
    b.link_as(id(21), id(24), StartToStart, 0);
    b.link_as(id(29), id(35), StartToStart, 3);
    b.link_as(id(52), id(53), FinishToFinish, 5);
    b.link_as(id(54), id(55), FinishToFinish, 0);
    // The gauge can stop once its recovery begins.
    b.link_as(id(47), id(61), StartToFinish, 0);
    b.link_as(id(43), id(42), StartToFinish, -2);
    // The successor starts long before its predecessor ends: a violated link.
    b.link(id(31), id(40));
    // One end lost its dates after the link was made.
    b.link(id(62), id(47));
    // The other end is in another project and another space.
    b.link(id(33), tasks::DUE_TODAY);
}

fn field_values(b: &mut Builder) {
    use fields as f;
    let text = |value: &str| FieldValue::Text(value.to_owned());
    let number = |value: &str| FieldValue::Number(value.to_owned());
    let choice = |value: &str| FieldValue::Choice(value.to_owned());
    let choices =
        |values: &[&str]| FieldValue::Choices(values.iter().map(|v| (*v).to_owned()).collect());

    for (rows, subsystem) in
        [(8..=17, "Hull"), (18..=31, "Sensors"), (32..=40, "Console"), (41..=48, "Propulsion")]
    {
        for row in rows {
            b.field(id(row), f::SUBSYSTEM, choice(subsystem));
        }
    }
    for (row, site) in [(26, "River mouth"), (43, "River mouth"), (44, "Inner harbor")] {
        b.field(id(row), f::TEST_SITE, choice(site));
    }
    for (row, budget) in [(9, "840"), (14, "2150.5"), (19, "1290"), (20, "86.4"), (24, "412.75")] {
        b.field(id(row), f::BUDGET, number(budget));
    }
    for (row, confidence) in [(3, "80"), (34, "55"), (35, "70"), (40, "95"), (51, "30")] {
        b.field(id(row), f::CONFIDENCE, number(confidence));
    }
    let expires = b.day(73);
    let every: [(FieldId, FieldValue); 13] = [
        (f::SUPPLIER_REF, text("Q-2211 / seal kit, 2 × 40 mm")),
        (f::MASS, number("12450")),
        (f::CONFIDENCE, number("65")),
        (f::BUDGET, number("1250.5")),
        (f::PERMIT_EXPIRES, FieldValue::Date(expires)),
        (f::BENCH_TIME, FieldValue::Duration(7 * 60 + 30)),
        (f::SAFETY_CRITICAL, FieldValue::Checkbox(true)),
        (f::TEST_SITE, choice("Test tank")),
        (f::PLATFORMS, choices(&["Estuary Mapper", "Harbor Drone", "Bench rig"])),
        (f::REVIEWERS, FieldValue::Contacts(vec![MARA, RIGHT_TO_LEFT_NAME, LONG_NAME])),
        (f::RISK_SCORE, FieldValue::Raw("12.5".to_owned())),
        (f::COST_CENTER, text("4410 Boats")),
        (f::HOURLY_RATE, number("9800")),
    ];
    for (field, value) in every {
        b.field(tasks::EVERY_FIELD, field, value);
    }
    let odd: [(FieldId, FieldValue); 11] = [
        // Both options were removed or renamed after somebody chose them.
        (f::SUBSYSTEM, choice("Keel & rudder (2025)")),
        (f::PLATFORMS, choices(&["Estuary Mapper", "Rowing boat"])),
        // Allowed here: this dropdown accepts other text.
        (f::TEST_SITE, choice("The pond behind the workshop")),
        (f::MASS, FieldValue::Raw("about 3 kg".to_owned())),
        (f::BUDGET, number("-1234567890.125")),
        (f::CONFIDENCE, number("140")),
        (f::PERMIT_EXPIRES, FieldValue::Raw("end of spring".to_owned())),
        (f::BENCH_TIME, FieldValue::Duration(528 * 60)),
        (f::SAFETY_CRITICAL, FieldValue::Checkbox(false)),
        (f::REVIEWERS, FieldValue::Contacts(vec![FORMER, ContactId(9_999)])),
        (f::RISK_SCORE, FieldValue::Raw("#ERROR".to_owned())),
    ];
    for (field, value) in odd {
        b.field(tasks::ODD_FIELD_VALUES, field, value);
    }
}

fn descriptions(b: &mut Builder) {
    b.describe(tasks::RICH_DESCRIPTION, texts::RICH_DESCRIPTION);
    b.describe(id(35), &texts::long_description());
    b.describe(
        id(4),
        "The reserve needs three copies on paper. <b>No digital signatures.</b><br /><br />Waiting for the nesting statement before we can hand it in.",
    );
    b.describe(
        id(23),
        "The logger loses its clock when the battery is changed.<br /><ol><li>Note the drift against the shore station</li><li>Swap the pack within 30 s</li><li>Set the clock again</li></ol>",
    );
    b.describe(
        tasks::TWO_PARENTS,
        "A flat plate with three spheres. Sonar uses it for the patch test, mapping for the drift comparison. It has to be found again here:<br /><img src=\"https://example.com/attachments/target-place.png\" alt=\"Where the target lies\" /><br />Lower it at slack water, <b>never from the stern</b>.",
    );
}

fn attachments(b: &mut Builder) {
    let task = tasks::MANY_ATTACHMENTS;
    let long = "sound velocity profiles, all casts, corrected for the broken pressure sensor, second attempt, final, really final (copy).xlsx";
    let sheet = "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet";
    let files: [(&str, Option<&str>, Option<u64>); 9] = [
        ("cast-01.csv", Some("text/csv"), Some(18_204)),
        ("cast-02.csv", Some("text/csv"), Some(17_950)),
        ("profile-plot.png", Some("image/png"), Some(240_118)),
        ("winch.jpg", Some("image/jpeg"), Some(3_481_220)),
        ("notes.txt", Some("text/plain"), Some(612)),
        ("probe-manual.pdf", Some("application/pdf"), Some(9_730_004)),
        (long, Some(sheet), Some(88_410)),
        ("raw-casts.tar.zst", None, Some(1_932_735_283)),
        ("قياسات الأعماق.csv", Some("text/csv"), None),
    ];
    for (n, (name, content_type, size)) in (0_i8..).zip(files) {
        let created = b.past(-8 + i32::from(n) / 2, 9 + n, 5);
        b.attach(task, name, content_type, size, ODALYS, created);
    }
    b.with(task, |record| {
        if let Some(plot) = record.attachments.get_mut(2) {
            plot.version = 4;
        }
    });
    b.attach(
        tasks::RICH_DESCRIPTION,
        "overview.png",
        Some("image/png"),
        Some(512_300),
        INES,
        b.past(-20, 13, 10),
    );
    let files = [("target-place.png", "image/png", 512_300), ("target.txt", "text/plain", 1_204)];
    for (name, content_type, size) in files {
        let created = b.past(-6, 11, 45);
        b.attach(tasks::TWO_PARENTS, name, Some(content_type), Some(size), YUNA, created);
    }
}

fn discussion(b: &mut Builder) {
    let mut say = |(day, hour, minute), author, markup: &str, reply_to: Option<CommentId>| {
        let created = b.past(day, hour, minute);
        b.comment(tasks::LONG_DISCUSSION, author, created, markup, reply_to)
    };
    let ravi = mention(RAVI, "Ravi Venn");
    let first = say(
        (-19, 9, 30),
        YUNA,
        "One transducer is cheaper, two give us overlap on every line. Opinions?",
        None,
    );
    say((-19, 10, 4), PELL, "Two. We lose a day per week to repeated lines.", Some(first));
    say(
        (-19, 13, 51),
        FORMER,
        "The mount for two is already drawn, see <a href=\"https://example.com/drawings/88\" rel=\"nofollow\">drawing 88</a>.",
        Some(first),
    );
    let numbers = say(
        (-18, 8, 45),
        ODALYS,
        "Some numbers from last year:<br />1. 14 % of the lines repeated<br />2. 6 of those because of overlap &lt; 20 %<br />3. The rest was weather",
        None,
    );
    let question = format!("{ravi} does the gridding cope with two heads at different angles?");
    say((-12, 17, 20), YUNA, &question, Some(numbers));
    let answer = say(
        (-6, 11, 11),
        RAVI,
        "Yes, as long as the angles are in the file header. I tested it with made-up data.",
        Some(numbers),
    );
    let followers =
        r#"<a class="stream-user-id avatar quasi-contact" rel="@followers">@followers</a>"#;
    let vote = format!("{followers} last call. I will order on Friday if nobody objects.");
    say((-5, 9, 2), YUNA, &vote, None);
    say((-5, 9, 40), RIGHT_TO_LEFT_NAME, "أوافق على خيارين 👍", None);
    let quote = "<blockquote data-entrytype=\"comment\" data-user=\"7\">I will order on Friday if nobody objects.</blockquote>No objection, but the deck gland only has room for one more cable. ";
    say((-3, 14, 0), PELL, quote, None);
    say(
        (0, 8, 25),
        THEO,
        "Then we drill a second hole while the boat is out of the water. It has to happen before the primer goes on, because afterward nobody will let me near the hull with a drill, and I would rather not explain a third haul-out to the finance people. I can do it on Wednesday if somebody else takes the seals that day, and I need the gland size by tomorrow evening.",
        None,
    );
    let last = format!("{ravi} please confirm the header format, then this can go to Done.");
    say((0, 9, 12), YUNA, &last, None);
    b.with(tasks::LONG_DISCUSSION, |record| {
        record.followers = vec![YUNA, PELL, FORMER, ODALYS, RAVI, THEO];
        for comment in &mut record.comments {
            comment.edited = comment.id == answer;
        }
        // Accounts can be erased completely; then a comment has no author.
        if let Some(comment) = record.comments.get_mut(3) {
            comment.author = None;
        }
    });
}

fn approvals(b: &mut Builder) {
    use ApprovalStatus::{Approved, Canceled, Draft, Pending, Rejected};
    let task = tasks::EVERY_APPROVAL;
    let (soon, late, past) = (b.day(3), b.day(-4), b.day(-12));
    b.approval(task, "Release notes", Approved, Some(past), &[(RAVI, Approved), (MARA, Approved)]);
    b.approval(
        task,
        "Noise limits near the reserve",
        Rejected,
        Some(late),
        &[(NOOR, Rejected), (INES, Approved), (THEO, Pending)],
    );
    // Overdue, and waiting for the user.
    b.approval(task, "Firmware image", Pending, Some(late), &[(RAVI, Pending), (PELL, Approved)]);
    b.approval(task, "Installation plan", Pending, Some(soon), &[(THEO, Pending)]);
    b.approval(task, "Second firmware image", Draft, None, &[]);
    b.approval(task, "Trial on the bench rig", Canceled, None, &[(BRAM, Canceled)]);
    b.approval(id(3), "Survey lines", Pending, Some(soon), &[(RAVI, Pending), (INES, Approved)]);
}
