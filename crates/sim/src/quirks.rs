use std::time::Duration;

use api::wire;

use crate::Rng;
use crate::world::FolderRow;

macro_rules! quirks {
    (
        switches { $($(#[$doc:meta])* $name:ident = $default:literal,)* }
        settings { $($(#[$other_doc:meta])* $other:ident: $type:ty = $value:expr,)* }
    ) => {
        /// What nobody has confirmed about Wrike yet, in one place.
        ///
        /// Everything marked UNVERIFIED in `docs/research/wrike-api.md` that a request can notice
        /// is a field here. "P7" and the like name the experiment in section 20 that would settle
        /// it. The defaults are the most likely behavior; [`Quirks::random`] draws the others too,
        /// because a client has to work either way.
        #[derive(Clone, Debug, PartialEq)]
        pub struct Quirks {
            $($(#[$doc])* pub $name: bool,)*
            $($(#[$other_doc])* pub $other: $type,)*
        }

        impl Default for Quirks {
            fn default() -> Self {
                Self { $($name: $default,)* $($other: $value,)* }
            }
        }

        impl Quirks {
            fn toss(&mut self, rng: &mut Rng) {
                $(self.$name = rng.chance(0.5);)*
            }
        }
    };
}

quirks! {
    switches {
        /// P6. When start, due and a duration that does not fit are all sent, the due date wins.
        /// Otherwise the duration does. Default: the due date.
        due_beats_duration = true,
        /// P5. With `workOnWeekends`, weekends count in the duration. Default: yes.
        weekend_work_counts = true,
        /// P5. A task with exactly one assignee follows that person's schedule and days off, unless
        /// the task has its own schedule. Default: no, only the default schedule was observed.
        assignee_schedule_applies = false,

        /// P7. A task list that was cut at 1000 because no page size was given has a token.
        /// Default: no.
        token_without_page_size = false,
        /// Without a sort field, tasks come newest change first. Otherwise in order of creation.
        /// Default: newest change first (seen by the community).
        unsorted_tasks_newest_first = true,
        /// A task that is both in the listed folder and a subtask is left out unless subtasks are
        /// asked for. Default: yes.
        subtasks_in_folder_need_asking = true,
        /// A folder list below a folder starts with that folder itself. Default: no.
        subtree_lists_itself = false,
        /// P11. Full folders have a color, not only those in the tree. Default: no.
        color_in_full_folders = false,
        /// P25. Listing contacts without saying `deleted` returns deleted people. Default: no.
        contacts_include_deleted = false,
        /// P26. The comments of a task or folder include replies. Default: yes.
        replies_in_item_comments = true,
        /// P20. The token may read work schedules and days off. Default: yes.
        schedules_readable = true,
        /// Something the user cannot see looks as if it did not exist, instead of 403. Default: no.
        no_access_looks_gone = false,

        /// P14. `follow=false` stops following. Default: yes.
        unfollow_works = true,
        /// P15. A status from another workflow is refused. Default: no, it is accepted.
        foreign_status_refused = false,
        /// P16. When one task of a bulk change cannot be changed, none is. Otherwise the others are
        /// changed and the answer is still an error. Default: none is.
        bulk_is_atomic = true,
        /// `parentIds` of a task that is only a subtask names the account's root folder.
        /// Default: no, it is empty.
        pure_subtask_lists_root = false,
        /// P18. Giving a task a new place also gives its neighbors new `priority` texts, without
        /// changing their `updatedDate`. Default: no, unless there is no room between them.
        reorder_renumbers = false,
        /// A change that changes nothing still moves `updatedDate`. Default: yes.
        unchanged_write_bumps = true,
        /// P30. Descriptions come back with other tags than were sent, and with punctuation written
        /// as numbers, such as `&#39;`. Default: no.
        rewrites_html = false,
        /// P24. A custom field value that does not fit the field's type is refused. Default: no
        /// (seen by the community).
        field_values_are_checked = false,

        /// P19. Deleting a task takes its subtasks along, unless they have another home. Otherwise
        /// they move to the root folder. Default: yes.
        delete_takes_subtasks = true,
        /// P19. What goes to the recycle bin with its parent gets a new `updatedDate` too.
        /// Default: yes.
        delete_bumps_descendants = true,
        /// P19. Restoring brings back parent tasks and links. Default: no, only the folders.
        restore_brings_relations = false,
        /// P19. Deleting something that is in the recycle bin is an error. Default: no, nothing
        /// happens.
        second_delete_refused = false,
        /// A task in the recycle bin can be changed without restoring it. Default: no.
        deleted_task_editable = false,

        /// P22. Creating a link, or changing its lag or type, moves the later task when its dates
        /// do not fit. Default: no.
        link_moves_successor = false,
        /// Deleting a link changes `updatedDate` of both tasks. Default: no, as for creating one.
        unlink_bumps_tasks = false,
        /// P22. Milestones move with the task before them. Default: no (seen by the community).
        milestones_follow = false,
        /// P22. Completed tasks move with the task before them. Default: yes, like any other.
        completed_tasks_follow = true,

        /// P26. A comment changes `updatedDate` of its task or folder. Default: no.
        comment_bumps_item = false,
        /// Adding or deleting a file changes `updatedDate` of its task or folder. Default: yes.
        attachment_bumps_item = true,
        /// Moving a folder changes `updatedDate` of the tasks in it. Default: no.
        folder_move_bumps_tasks = false,
        /// P32. A time entry may have an empty comment. Default: yes.
        empty_time_comment_allowed = true,
        /// P33. The last day of a schedule exception belongs to it. Default: yes.
        exclusion_end_included = true,
    }
    settings {
        /// The answer for an id that was erased or never existed. The code was not recorded when
        /// this was seen. Default: 404.
        gone: Gone = Gone::NotFound,
        /// P17. What happens to a task without parent tasks that leaves its last folder.
        last_parent: LastParent = LastParent::ToRoot,
        /// P7. Documented for folders only; used for every list. Default: one hour.
        token_lifetime: Duration = Duration::from_secs(3600),
        /// More ids than this in one read make the address too long, and a proxy answers with an
        /// HTML page. 500 worked and 1000 did not. Default: 500.
        most_ids_per_read: usize = 500,
        /// Lists of folders tell the metadata if it is asked for. Documented; for tasks it was seen.
        /// Default: yes.
        folder_lists_tell_metadata: bool = true,
        /// P35. How long after a write lists still show the old state. Default: no delay, as
        /// observed.
        list_delay: Duration = Duration::ZERO,
        /// P35. How long after a write reads by id still show the old state, or do not know a
        /// new task or folder yet. The answer to the write itself is always right. Default: no delay, as
        /// observed.
        read_delay: Duration = Duration::ZERO,
        /// P22. How long after a move Wrike moves the tasks that depend on it. Default: no delay.
        /// Not part of [`Quirks::random`].
        cascade_delay: Duration = Duration::ZERO,
        /// P2. Requests beyond this get 429. Default: 400 in 60 seconds, the documented limit.
        rate_limit: Option<RateLimit> = Some(RateLimit { requests: 400, per: Duration::from_secs(60) }),
        /// The normal value of [`Answer::took`](crate::Answer::took). Default: 0.35 s, as observed.
        answer_time: Duration = Duration::from_millis(350),
        /// Over HTTP, a download pauses for this long after every 64 KiB, like a slow line.
        /// Default: it does not. Not part of [`Quirks::random`].
        download_pause: Duration = Duration::ZERO,
    }
}

/// See [`Quirks::gone`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gone {
    /// 404 `resource_not_found`
    NotFound,
    /// 400 `invalid_request`
    InvalidRequest,
    /// 403 `access_forbidden`
    Forbidden,
}

/// See [`Quirks::last_parent`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LastParent {
    /// It moves to the account's root folder.
    ToRoot,
    /// The request is refused.
    Refused,
    /// It moves to the recycle bin.
    ToBin,
}

/// At most this many requests in any period of this length.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RateLimit {
    pub requests: usize,
    pub per: Duration,
}

impl Quirks {
    /// Any combination of the unconfirmed behaviors. The limits (token lifetime, ids per read,
    /// rate limit, answer time) keep their defaults.
    pub fn random(seed: u64) -> Self {
        let mut rng = Rng::stream(seed, 0x51);
        let mut quirks = Self::default();
        quirks.toss(&mut rng);
        quirks.gone = [Gone::NotFound, Gone::InvalidRequest, Gone::Forbidden][rng.below(3)];
        quirks.last_parent =
            [LastParent::ToRoot, LastParent::Refused, LastParent::ToBin][rng.below(3)];
        quirks.list_delay = Duration::from_secs([0, 0, 2, 10][rng.below(4)]);
        quirks.read_delay = Duration::from_secs([0, 0, 2, 10][rng.below(4)]);
        // New ones are drawn last, so that a seed keeps its meaning for the others.
        quirks.folder_lists_tell_metadata = rng.chance(0.75);
        quirks
    }

    pub(crate) fn listed_metadata(&self, row: &FolderRow) -> Option<Vec<wire::Metadata>> {
        self.folder_lists_tell_metadata.then(|| row.metadata.clone())
    }
}
