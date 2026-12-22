//! Fixed ids of the data set, and where to find each awkward case.
//!
//! Ids never change between runs, so tests and scenes can open an item directly. Every task id
//! listed here says why it is interesting; the tests check that the claim stays true.

/// People and groups. The signed-in user is [`RAVI`](people::RAVI).
pub mod people {
    use model::ContactId;

    pub const MARA: ContactId = ContactId(1);
    pub const THEO: ContactId = ContactId(2);
    pub const INES: ContactId = ContactId(3);
    pub const RAVI: ContactId = ContactId(4);
    pub const ODALYS: ContactId = ContactId(5);
    pub const BRAM: ContactId = ContactId(6);
    pub const YUNA: ContactId = ContactId(7);
    pub const PELL: ContactId = ContactId(8);
    pub const NOOR: ContactId = ContactId(9);
    /// A name too long for any column.
    pub const LONG_NAME: ContactId = ContactId(10);
    /// A name written from right to left.
    pub const RIGHT_TO_LEFT_NAME: ContactId = ContactId(11);
    /// A name without spaces, in a script without capital letters.
    pub const CJK_NAME: ContactId = ContactId(12);
    /// A single name, and so a single initial.
    pub const ONE_NAME: ContactId = ContactId(13);
    pub const LOTTE: ContactId = ContactId(14);
    pub const COSMO: ContactId = ContactId(15);
    /// Left the company: still on old tasks, cannot be assigned.
    pub const FORMER: ContactId = ContactId(40);
    pub const CREW_GROUP: ContactId = ContactId(50);
    pub const PILOTS_GROUP: ContactId = ContactId(51);
}

/// Spaces, folders and projects.
pub mod folders {
    use model::FolderId;

    /// A space, like the next three.
    pub const FIELD_ROBOTICS: FolderId = FolderId(1);
    pub const PLATFORM: FolderId = FolderId(2);
    pub const OPERATIONS: FolderId = FolderId(3);
    pub const PERSONAL: FolderId = FolderId(4);

    pub const PROGRAMS: FolderId = FolderId(10);
    /// The project of the mockups, task for task. Keep it free of awkward data.
    pub const HARBOR_DRONE: FolderId = FolderId(11);
    /// A larger, busier project with most of the awkward tasks.
    pub const ESTUARY_MAPPER: FolderId = FolderId(12);
    pub const ARCHIVE: FolderId = FolderId(13);
    /// In two places: under Field Robotics and under Platform.
    pub const SENSORS_BACKLOG: FolderId = FolderId(14);
    /// A finished project.
    pub const TIDEPOOL_ROVER: FolderId = FolderId(15);
    /// Has no tasks and no subfolders.
    pub const EMPTY: FolderId = FolderId(16);
    pub const TELEMETRY: FolderId = FolderId(20);
    /// Contains [`RELEASE_ENGINEERING`], which contains it again: a cycle.
    pub const SHARED_TOOLING: FolderId = FolderId(21);
    pub const RELEASE_ENGINEERING: FolderId = FolderId(22);
    pub const Q1_HIRING: FolderId = FolderId(30);
    pub const WORKSHOP_MOVE: FolderId = FolderId(31);
    /// Has a title too long for the sidebar.
    pub const LONG_TITLE: FolderId = FolderId(32);
    /// Has an emoji in its title.
    pub const SITE_DAYS: FolderId = FolderId(33);
    pub const ERRANDS: FolderId = FolderId(40);
    /// Holds the tasks made by [`DataSet::with_generated`](crate::DataSet::with_generated).
    pub const GENERATED: FolderId = FolderId(90);
}

/// Workflow statuses.
pub mod statuses {
    use model::{StatusId, WorkflowId};

    pub const ENGINEERING: WorkflowId = WorkflowId(1);
    pub const BACKLOG: StatusId = StatusId(1);
    pub const READY: StatusId = StatusId(2);
    pub const IN_PROGRESS: StatusId = StatusId(3);
    pub const IN_REVIEW: StatusId = StatusId(4);
    pub const BLOCKED: StatusId = StatusId(5);
    pub const DONE: StatusId = StatusId(6);
    pub const ON_HOLD: StatusId = StatusId(7);
    pub const CANCELLED: StatusId = StatusId(8);
    /// Hidden and active: old tasks still have it.
    pub const HIDDEN_TRIAGE: StatusId = StatusId(9);
    /// Hidden and completed.
    pub const HIDDEN_SHIPPED: StatusId = StatusId(10);

    pub const OPERATIONS: WorkflowId = WorkflowId(2);
    pub const REQUESTED: StatusId = StatusId(20);
    pub const SCHEDULED: StatusId = StatusId(21);
    pub const UNDER_WAY: StatusId = StatusId(22);
    pub const WAITING: StatusId = StatusId(23);
    pub const CLOSED: StatusId = StatusId(24);
    pub const DROPPED: StatusId = StatusId(25);

    pub const HIRING: WorkflowId = WorkflowId(3);
    pub const SOURCING: StatusId = StatusId(30);
    pub const PHONE_CALL: StatusId = StatusId(31);
    pub const ON_SITE: StatusId = StatusId(32);
    pub const OFFER: StatusId = StatusId(33);
    pub const HIRED: StatusId = StatusId(34);
    pub const DECLINED: StatusId = StatusId(35);

    pub const PERSONAL: WorkflowId = WorkflowId(4);
    pub const TO_DO: StatusId = StatusId(40);
    pub const FINISHED: StatusId = StatusId(41);

    /// Used by one task but missing from the catalog, as happens with statuses of spaces the
    /// user cannot see.
    pub const UNKNOWN: StatusId = StatusId(999);
}

/// Custom fields: one of every kind.
pub mod fields {
    use model::FieldId;

    pub const SUBSYSTEM: FieldId = FieldId(1);
    pub const SUPPLIER_REF: FieldId = FieldId(2);
    pub const MASS: FieldId = FieldId(3);
    pub const CONFIDENCE: FieldId = FieldId(4);
    pub const BUDGET: FieldId = FieldId(5);
    pub const PERMIT_EXPIRES: FieldId = FieldId(6);
    pub const BENCH_TIME: FieldId = FieldId(7);
    pub const SAFETY_CRITICAL: FieldId = FieldId(8);
    /// A dropdown that accepts text outside its options.
    pub const TEST_SITE: FieldId = FieldId(9);
    pub const PLATFORMS: FieldId = FieldId(10);
    pub const REVIEWERS: FieldId = FieldId(11);
    /// Calculated, so read-only.
    pub const RISK_SCORE: FieldId = FieldId(12);
    /// An ordinary text field the user may not edit.
    pub const COST_CENTRE: FieldId = FieldId(13);
    pub const HOURLY_RATE: FieldId = FieldId(14);
}

/// Item types.
pub mod item_types {
    use model::ItemTypeId;

    pub const TEST_RUN: ItemTypeId = ItemTypeId(1);
    pub const PURCHASE: ItemTypeId = ItemTypeId(2);
    pub const CANDIDATE: ItemTypeId = ItemTypeId(3);
    pub const PROGRAM: ItemTypeId = ItemTypeId(4);
}

/// Tasks, by the case they show.
pub mod tasks {
    use model::TaskId;

    // Harbor Drone: the mockups. Ids follow the rows, starting at 101.

    /// Parent task with subtasks two levels deep below [`NAVIGATION`].
    pub const AIRFRAME: TaskId = TaskId(101);
    /// Completed.
    pub const HULL_TOLERANCES: TaskId = TaskId(102);
    pub const PROTOTYPE_FRAME: TaskId = TaskId(103);
    pub const WATER_INGRESS_TEST: TaskId = TaskId(104);
    /// A milestone.
    pub const SEAL_SUPPLIER: TaskId = TaskId(105);
    pub const NAVIGATION: TaskId = TaskId(106);
    pub const SONAR_DRIVER: TaskId = TaskId(107);
    /// A subtask of a subtask.
    pub const DEPTH_FILTER: TaskId = TaskId(108);
    /// The task open in the mockups: checklist, links both ways, a mention of the user.
    pub const SHORELINE_DRIFT: TaskId = TaskId(109);
    pub const REPLAY_HARNESS: TaskId = TaskId(110);
    pub const HARBOUR_TRIAL: TaskId = TaskId(111);
    pub const OPERATOR_CONSOLE: TaskId = TaskId(112);
    pub const TRACK_OVERLAY: TaskId = TaskId(113);
    /// Has an unsent edit.
    pub const CHART_PACKS: TaskId = TaskId(114);
    pub const PILOT_REVIEW: TaskId = TaskId(117);

    // Estuary Mapper and others.

    /// A description with every tag Wrike is known to send, and some it is not.
    pub const RICH_DESCRIPTION: TaskId = TaskId(202);
    /// Every custom field has a value.
    pub const EVERY_FIELD: TaskId = TaskId(212);
    /// Field values that are not among the options, or cannot be parsed.
    pub const ODD_FIELD_VALUES: TaskId = TaskId(213);
    /// Over 400 characters.
    pub const LONG_TITLE: TaskId = TaskId(214);
    /// One word that cannot be wrapped at a space.
    pub const UNBREAKABLE_TITLE: TaskId = TaskId(222);
    /// Characters that break markup when they are not escaped.
    pub const MARKUP_IN_TITLE: TaskId = TaskId(223);
    /// Subtask of two parents.
    pub const TWO_PARENTS: TaskId = TaskId(226);
    /// Attachments of many types, one with a very long name and one of unknown size.
    pub const MANY_ATTACHMENTS: TaskId = TaskId(230);
    /// Threads, replies, mentions, an edited comment, one by a former colleague.
    pub const LONG_DISCUSSION: TaskId = TaskId(231);
    /// Approvals in every state.
    pub const EVERY_APPROVAL: TaskId = TaskId(232);
    /// Works through weekends.
    pub const WEEKEND_WORK: TaskId = TaskId(244);
    pub const RECURRING: TaskId = TaskId(249);
    /// Eighteen months long.
    pub const VERY_LONG_SPAN: TaskId = TaskId(262);

    /// Title in Arabic.
    pub const RIGHT_TO_LEFT_TITLE: TaskId = TaskId(401);
    /// Hebrew and Latin text and numbers in one title.
    pub const MIXED_DIRECTION_TITLE: TaskId = TaskId(402);
    /// Emoji made of several code points.
    pub const EMOJI_TITLE: TaskId = TaskId(403);
    /// Thirty assignees.
    pub const THIRTY_ASSIGNEES: TaskId = TaskId(404);
    pub const CJK_TITLE: TaskId = TaskId(405);

    /// Directly in three folders of three spaces.
    pub const THREE_FOLDERS: TaskId = TaskId(301);
    /// Nobody assigned, no dates, no description, no comments.
    pub const BARE: TaskId = TaskId(302);
    /// No dates, but an estimate.
    pub const ESTIMATE_ONLY: TaskId = TaskId(303);
    /// Hidden status.
    pub const HIDDEN_STATUS: TaskId = TaskId(304);
    /// Status of another workflow than its folder's.
    pub const FOREIGN_STATUS: TaskId = TaskId(305);
    /// A status that is not in the catalog.
    pub const UNKNOWN_STATUS: TaskId = TaskId(306);
    /// Comments and attachments have never been loaded.
    pub const DETAIL_NOT_LOADED: TaskId = TaskId(307);

    /// Assigned to the user and two weeks overdue.
    pub const OVERDUE: TaskId = TaskId(322);
    /// Assigned to the user and due today.
    pub const DUE_TODAY: TaskId = TaskId(323);

    /// An edit conflicts with a change in Wrike.
    pub const CONFLICT: TaskId = TaskId(325);
    /// Wrike refused an edit.
    pub const REJECTED: TaskId = TaskId(326);
    /// A comment may or may not have been sent.
    pub const MAYBE_SENT: TaskId = TaskId(327);
    /// Deleted in Wrike while the user had an edit for it. Not in any view, only in the
    /// attention list.
    pub const GONE: TaskId = TaskId(328);
}
