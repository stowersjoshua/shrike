//! The user and a colleague change things at random while requests fail at random, Wrike behaves in
//! any way that is not ruled out, parts of it fail for hours, the clock is set, and the application
//! crashes, also in the middle of a step. Afterward nothing may be lost, sent twice or different,
//! without a user who helps by signing in or asking for a full check.
//!
//! A run follows from its seed. The normal test run tries a few seeds; for a long simulation set
//! how many: `PROPTEST_CASES=5000 ./dev/run cargo test --release -p sync --test simulation`. To
//! share the work between processes, give each of them a range: `PROPTEST_CASES=1000..2000`.
//! A failure names its seeds. To run only some of them, list them: `PROPTEST_CASES=7,42`. To keep
//! one, add it to a regression test below.

#![expect(clippy::unwrap_used, reason = "a failed unwrap is a failed test")]
#![allow(non_snake_case, clippy::allow_attributes, reason = "the names of capability tests")]

#[path = "../common/mod.rs"]
mod common;
mod deletions;
mod folders;
mod judge;
mod judged;
mod linked;
mod record;
mod returning;
mod scenario;
mod trouble;

use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use scenario::Scenario;

/// How many seeds are tried if nobody asks for more.
const CASES: u64 = 24;

/// The seeds to try, by default this many.
fn wanted(count: u64) -> Vec<u64> {
    let Ok(text) = std::env::var("PROPTEST_CASES") else { return (0..count).collect() };
    let number = |text: &str| text.trim().parse::<u64>().unwrap();
    match text.split_once("..") {
        Some((from, to)) => (number(from)..number(to)).collect(),
        None if text.contains(',') => text.split(',').map(number).collect(),
        None => (0..number(&text)).collect(),
    }
}

/// Nobody helps by signing in or asking for a full check before it is judged.
fn harsh(seed: u64) {
    let mut scenario = Scenario::harsh(seed);
    scenario.play_harshly(seed);
    scenario.settle_quietly();
    scenario.check();
    scenario.run.check_comments();
}

fn gentle(seed: u64) {
    let mut scenario = Scenario::gentle(seed);
    scenario.play();
    scenario.settle();
    scenario.check();
}

/// Like `harsh`, with linked tasks that move together, tasks in no space, and a record of what
/// everybody did.
fn linked(seed: u64) {
    let mut scenario = Scenario::linked(seed);
    scenario.play_linked(seed);
    scenario.settle_quietly();
    scenario.check();
    scenario.check_record();
}

/// The same two, while the user and a colleague also work on folders.
fn harsh_with_folders(seed: u64) {
    let mut scenario = Scenario::harsh(seed).with_folders(seed);
    scenario.play_harshly(seed);
    scenario.settle_quietly();
    scenario.check();
    scenario.run.check_comments();
}

fn linked_with_folders(seed: u64) {
    let mut scenario = Scenario::linked(seed).with_folders(seed);
    scenario.play_linked(seed);
    scenario.settle_quietly();
    scenario.check();
    scenario.check_record();
}

/// The same, while the user also deletes linked tasks and brings them back.
fn linked_with_deletions(seed: u64) {
    let mut scenario = Scenario::linked(seed).with_folders(seed).with_deletions(seed);
    scenario.play_linked(seed);
    scenario.settle_quietly();
    scenario.check();
    scenario.check_record();
    scenario.check_links();
}

/// The same, while a colleague works on just those tasks. A month later all of that is forgotten.
fn linked_with_meddling(seed: u64) {
    let scenario = Scenario::linked(seed).with_folders(seed).with_deletions(seed);
    let mut scenario = scenario.with_meddling(seed);
    scenario.play_linked(seed);
    scenario.settle_quietly();
    scenario.check();
    scenario.check_record();
    scenario.check_links();
    scenario.check_a_month_later();
}

/// Runs seeds on several threads and names all that failed.
#[expect(clippy::print_stdout, reason = "belongs to the panic above it")]
fn simulate_all(simulate: fn(u64), seeds: &[u64]) {
    let next = AtomicUsize::new(0);
    let failed = Mutex::new(Vec::new());
    let work = || {
        while let Some(seed) = seeds.get(next.fetch_add(1, Ordering::Relaxed)) {
            // The panic itself is printed as usual.
            if std::panic::catch_unwind(|| simulate(*seed)).is_err() {
                println!("The last panic of this thread belongs to seed {seed}");
                failed.lock().unwrap().push(*seed);
            }
        }
    };
    let threads = std::thread::available_parallelism().map_or(4, |count| count.get().min(6));
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(work);
        }
    });
    let failed = failed.into_inner().unwrap();
    assert!(failed.is_empty(), "failed seeds: {failed:?}");
}

#[test]
fn cap_offline_edits__converges_under_random_faults() {
    simulate_all(harsh_with_folders, &wanted(CASES));
}

#[test]
fn cap_offline_edits__converges_under_random_faults_with_linked_tasks() {
    simulate_all(linked_with_meddling, &wanted(CASES));
}

// Seeds that failed once. What they found also has a test of its own in another file,
// because a seed can lead somewhere else after the engine or the simulator changes.

#[test]
fn regression_a_create_is_always_settled() {
    simulate_all(gentle, &[50336, 51685]);
}

/// Here the new task was erased before the application knew that it had arrived.
#[test]
fn regression_a_create_is_repeated_only_if_nothing_is_left_of_it() {
    simulate_all(gentle, &[5080]);
}

#[test]
fn regression_no_subtask_keeps_a_parent_that_is_gone() {
    simulate_all(gentle, &[20132, 20420, 31189, 31209, 50112, 50888, 50918, 52122]);
}

#[test]
fn regression_a_late_refusal_does_not_stop_everything() {
    simulate_all(gentle, &[1085, 1197]);
}

/// A task was in the recycle bin for a while, and its replies counted as gone after that.
#[test]
fn regression_comments_come_back_with_their_task() {
    simulate_all(harsh, &[2813, 2837]);
}

/// A task changed while the descriptions of others from the same second were read.
#[test]
fn regression_no_description_is_skipped() {
    simulate_all(harsh, &[2957]);
}

/// Two changes in one second, and the answer that shows only the first one came last.
#[test]
fn regression_a_late_answer_from_the_same_second_is_put_right() {
    simulate_all(harsh, &[30137, 30718]);
}

/// An earlier and a later move of the user come so close together that one of them got the blame for
/// what both had moved, or for what had moved before it.
#[test]
fn regression_moves_within_one_second_are_told_apart() {
    simulate_all(linked, &[7114, 7119]);
}

/// A colleague moved a task in the middle of a chain in the second in which a move of the user took
/// effect, and what Wrike moved along with it counted as the user's doing.
#[test]
fn regression_what_moves_along_with_a_task_of_a_colleague_is_theirs() {
    simulate_all(linked, &[4224]);
}

/// The user insisted on dates after a question and then went back to older ones of their own; Wrike
/// moved a task late, twice, and then because of a colleague, before anything could show that.
#[test]
fn regression_nobody_is_asked_twice_or_about_what_was_never_shown() {
    simulate_all(linked_with_folders, &[200_500, 301_194, 301_319]);
}

/// An edit waited to be tried again when a later one took its place. The clock was set back by more
/// than a day, and an undo brought the first edit back.
#[test]
fn regression_an_edit_that_an_undo_brings_back_does_not_wait_for_the_clock() {
    simulate_all(linked_with_folders, &[500_656]);
}

/// Wrike moved a task after the user had given it dates, while nobody could look, and then a
/// colleague changed something else about it.
#[test]
fn regression_the_user_learns_that_wrike_moved_a_task_late() {
    simulate_all(linked_with_folders, &[210_032]);
}

/// Wrike took fifteen seconds to move a task along, and the user gave it dates in that time.
#[test]
fn regression_dates_given_soon_after_a_move_stay_or_the_user_is_told() {
    simulate_all(linked, &[302_369]);
    simulate_all(linked_with_folders, &[302_369]);
}

/// Tasks came back from the recycle bin, and a list that lagged behind did not name their links.
#[test]
fn regression_a_late_list_does_not_take_a_link_away() {
    simulate_all(linked_with_folders, &[301_551]);
}

/// Wrike moved a task late, and a colleague moved its folder before anybody looked; dates that the
/// user had taken back were the ones that a colleague gave the task later; two linked tasks came back
/// from the recycle bin one after the other, and the link with the second one; the user insisted on
/// two dates of one task, last on the older ones.
#[test]
fn regression_dates_of_linked_tasks_are_those_of_the_user_or_there_is_a_question() {
    simulate_all(linked_with_folders, &[700_699, 700_800, 700_819, 710_135]);
}

/// Tasks in a folder below one that is to be deleted; one of the two questions before a deletion
/// that fails for long; a new folder that Wrike does not find yet while the clock is wrong; a new
/// task that is given up after two moves; a question about a new folder that is deleted by then.
#[test]
fn regression_a_folder_is_deleted_once_and_only_when_empty() {
    simulate_all(harsh_with_folders, &[7, 10, 25, 1196, 2564]);
    simulate_all(linked_with_folders, &[2055, 3392]);
}

/// A colleague renamed a new task before anybody here knew that it had arrived; an old edit was sent
/// once more while its task was in the recycle bin; an edit was made and taken back within seconds
/// while reads lagged behind.
#[test]
fn regression_nothing_counts_as_seen_that_nobody_showed() {
    simulate_all(harsh_with_folders, &[4203]);
    simulate_all(linked_with_folders, &[4281, 4296]);
}

/// Links of deleted tasks did not come back: two deletions left at the same time and one had to be
/// sent again; a task came back because of a question, with its parent task or after a redo; a
/// subtask was to be deleted along with its parent; a link was so new that reads did not show it
/// yet; an old answer showed a subtask that was gone; the user had deleted a subtask as well that
/// went with its parent. And links that came back were judged by dates that were about to change.
#[test]
fn regression_links_come_back_with_their_tasks() {
    simulate_all(
        linked_with_deletions,
        &[
            19, 730_001, 730_014, 730_016, 730_022, 730_024, 730_027, 730_030, 730_037, 730_038,
            730_060, 730_075, 730_097, 730_102, 730_121, 730_127, 730_128, 730_167, 730_180,
            730_182, 750_034, 750_256, 750_387, 750_392, 750_699, 750_703, 750_948, 751_118,
            751_218, 751_322, 780_048, 780_063, 780_076, 780_725, 780_732, 780_976, 782_065,
            782_115,
        ],
    );
}

/// Links came back that a colleague had removed, others were lost: a deletion was sent twice, an old
/// answer or a folder had brought the task back, or a parent task had been deleted before.
#[test]
fn regression_only_links_that_the_undone_deletion_cut_come_back() {
    simulate_all(
        linked_with_deletions,
        &[
            14, 30, 900_460, 900_554, 900_665, 900_693, 900_734, 900_747, 900_842, 900_982,
            910_409, 910_863,
        ],
    );
}

/// A redo had deleted the task once more, and the links of the first deletion were forgotten. The clock
/// was set, so hours looked like a moment. An edit that failed let the next one replace the dates of
/// a colleague that nobody had seen. A link that was long gone came back in place of the one that was
/// there. A link moved a task, because somebody works on Saturdays. In the others the judge asked for
/// what nobody could know.
#[test]
fn regression_links_come_back_while_a_colleague_works_on_their_tasks() {
    simulate_all(
        linked_with_meddling,
        &[
            1_800_074, 1_800_079, 1_800_286, 1_800_308, 1_800_335, 1_800_544, 1_800_798, 1_801_034,
            1_900_371, 1_900_504, 2_001_439,
        ],
    );
}

/// While Wrike did not show a link, the task that was to be deleted was read again every few seconds.
#[test]
fn regression_a_deletion_does_not_read_its_task_over_and_over() {
    simulate_all(harsh_with_folders, &[770_418]);
}

#[test]
fn the_same_seed_gives_the_same_run() {
    let record = |seed, is_linked: bool| {
        let scenario = if is_linked { Scenario::linked(seed) } else { Scenario::harsh(seed) };
        let mut scenario = scenario.with_folders(seed);
        if is_linked {
            scenario = scenario.with_deletions(seed);
            scenario.play_linked(seed)
        } else {
            scenario.play_harshly(seed)
        }
        scenario.settle_quietly();
        // Every store makes up a name for its marks.
        let mark = scenario.run.edits().first().map(|intent| intent.mark.clone()).unwrap();
        let device = mark.split('-').next().unwrap().to_owned();
        let sent = scenario.run.sent.iter();
        sent.map(|sent| format!("{sent:?}").replace(&device, "device")).collect::<Vec<_>>()
    };
    for (seed, is_linked) in [(7, false), (8, false), (95, true), (96, true)] {
        let (first, second) = (record(seed, is_linked), record(seed, is_linked));
        let difference = first.iter().zip(&second).find(|(a, b)| a != b);
        assert!(difference.is_none(), "{difference:#?}");
        assert_eq!(first.len(), second.len());
    }
}

/// Here the clock jumped forward while the answer to a create was missing.
#[test]
fn cap_offline_edits__no_duplicates_although_the_clock_jumps_again_and_again() {
    let mut scenario = Scenario::gentle(200_094);
    scenario.play_with_jumps(120);
    scenario.settle_quietly();
    scenario.check_created();
}

/// Once the name and the time of a lost folder were both different, and once a question kept a
/// deletion back that was undone.
#[test]
fn regression_a_folder_is_made_once_and_need_not_be_restored_if_it_never_left() {
    simulate_all(harsh_with_folders, &[700_135, 700_390]);
}
