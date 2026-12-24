//! The copies of files on the disk, and which of them have to go.
//!
//! Each is in a directory named after its id in Wrike, because names repeat, and ids on this
//! computer start again when the database is lost. Where that directory is tells what the file is
//! here for, so nothing has to be written down that could get lost or disagree:
//!
//! - `files` has those that somebody opened. Version 0.2.0 knew no others.
//! - `ahead` has those that were only fetched because their task was open.
//! - `previews` has small pictures.
//!
//! The time of a file is when it was last of use: when it was opened, when its task was open, or
//! when its picture was shown.

use std::fs::{self, File, FileTimes, Permissions};
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

use api::Id;
use model::safe_file_name;

use super::{Form, lock};
use crate::disk;

const DAY: Duration = Duration::from_secs(24 * 3600);
/// How long a file stays that somebody opened.
const OPENED: Duration = Duration::from_secs(30 * 24 * 3600);
/// How long a small picture stays, a file that nobody opened, or one that is [`LARGE`].
const SHORT: Duration = Duration::from_secs(7 * 24 * 3600);
/// In bytes.
const LARGE: u64 = 25_000_000;
/// Somebody who got the path of a file opens it within this time.
const HANDED_OUT: Duration = Duration::from_secs(5 * 60);

/// The most that files get older from one look at them to the next, whatever the clock says.
///
/// Nobody can tell whether the clock was set wrong or the application was not used for a year. So a
/// longer time counts only this much, which is less than [`SHORT`]: whatever was of use since the
/// day before the last look is still there. After a long vacation, files go some days later than
/// they could.
/// If the clock was set back, the files get as much younger as it did. So a clock that was wrong
/// for a while costs a few days, and no file stays forever because its time is in the future.
const MOST_AT_ONCE: Duration = Duration::from_secs(6 * 24 * 3600);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Place {
    /// These are the first to go when there is too much.
    Ahead,
    Previews,
    Files,
}

impl Place {
    const ALL: [Self; 3] = [Self::Ahead, Self::Previews, Self::Files];

    fn name(self) -> &'static str {
        match self {
            Self::Ahead => "ahead",
            Self::Previews => "previews",
            Self::Files => "files",
        }
    }
}

/// A file as it was when somebody looked.
#[derive(Clone, Debug)]
struct Found {
    place: Place,
    used: SystemTime,
    size: u64,
    path: PathBuf,
}

impl Found {
    fn stays(&self) -> Duration {
        if self.place == Place::Files && self.size <= LARGE { OPENED } else { SHORT }
    }
}

#[derive(Debug)]
pub(super) struct Shelf {
    dir: PathBuf,
    /// Held while a file is chosen, to be handed out or to be deleted.
    choice: Mutex<()>,
}

impl Shelf {
    pub fn new(dir: PathBuf) -> Self {
        Self { dir, choice: Mutex::default() }
    }

    /// Where downloads are made, each in a directory of its own.
    pub fn unfinished(&self) -> PathBuf {
        self.dir.join("partial")
    }

    fn place(&self, place: Place, remote: &Id) -> PathBuf {
        self.dir.join(place.name()).join(safe_file_name(remote.as_str()))
    }

    /// The file, if it is here. With `is_wanted`, somebody asked for it, and it counts as used.
    /// Otherwise this only tells where it is.
    pub fn hand_out(&self, remote: &Id, form: Form, is_wanted: bool) -> Option<PathBuf> {
        let _choice = lock(&self.choice);
        let find = |place| entries(&self.place(place, remote)).ok()?.pop();
        let path = match form {
            Form::Preview => find(Place::Previews)?,
            Form::Whole => match find(Place::Files) {
                Some(path) => path,
                None if is_wanted => self.open(remote, find(Place::Ahead)?),
                None => find(Place::Ahead)?,
            },
        };
        if is_wanted {
            touch(&path);
        }
        Some(path)
    }

    /// From now on, a file that was fetched ahead is one that somebody opened.
    fn open(&self, remote: &Id, path: PathBuf) -> PathBuf {
        let (from, to) = (self.place(Place::Ahead, remote), self.place(Place::Files, remote));
        let moved = disk::private_dir(&to).and_then(|()| fs::rename(from, &to));
        match (moved, path.file_name()) {
            (Ok(()), Some(name)) => to.join(name),
            // It can be opened where it is, and is only deleted sooner.
            _ => path,
        }
    }

    /// Takes in a complete download.
    pub fn keep(&self, made: &Path, remote: &Id, form: Form) -> io::Result<()> {
        // Changes to the copy would be lost, so programs should offer to save elsewhere.
        fs::set_permissions(made, Permissions::from_mode(0o400))?;
        let place = match form {
            Form::Whole => Place::Ahead,
            Form::Preview => Place::Previews,
        };
        let place = self.place(place, remote);
        let _choice = lock(&self.choice);
        disk::private_dir(&place)?;
        fs::rename(made, place.join(made.file_name().unwrap_or_default()))
    }

    pub fn is_opened(&self, remote: &Id) -> bool {
        disk::has_entries(&self.place(Place::Files, remote))
    }

    pub fn has(&self, remote: &Id) -> bool {
        self.is_opened(remote) || disk::has_entries(&self.place(Place::Ahead, remote))
    }

    /// The task of these files is open, so those that nobody opened stay for another while.
    pub fn task_is_open(&self, files: &[Id]) {
        let _choice = lock(&self.choice);
        for remote in files {
            let found = entries(&self.place(Place::Ahead, remote)).unwrap_or_default();
            found.iter().for_each(|path| touch(path));
        }
    }

    fn copies(&self) -> io::Result<Vec<Found>> {
        let mut copies = Vec::new();
        for place in Place::ALL {
            for dir in entries(&self.dir.join(place.name()))? {
                for path in entries(&dir)? {
                    // It may be gone by now.
                    let Ok(about) = fs::metadata(&path) else { continue };
                    copies.push(Found { place, used: about.modified()?, size: about.len(), path });
                }
            }
        }
        Ok(copies)
    }

    /// How many there are, and their bytes.
    pub fn usage(&self) -> io::Result<(usize, u64)> {
        let copies = self.copies()?;
        Ok((copies.len(), copies.iter().map(|copy| copy.size).sum()))
    }

    /// The bytes of what somebody opened, which never gives way to what is fetched ahead.
    pub fn opened_bytes(&self) -> io::Result<u64> {
        let copies = self.copies()?;
        Ok(copies.iter().filter(|copy| copy.place == Place::Files).map(|copy| copy.size).sum())
    }

    /// Deletes what is too much: first what nobody opened, then what was not used for longest.
    pub fn trim(&self, limit: u64) -> io::Result<()> {
        // From the first look on. What somebody else deletes or uses in the meantime would count as
        // still there, and something that was opened would have to go for it.
        let _choice = lock(&self.choice);
        let mut copies = self.copies()?;
        let mut total: u64 = copies.iter().map(|copy| copy.size).sum();
        copies.sort_unstable_by_key(|copy| (copy.place == Place::Files, copy.used));
        for copy in copies {
            if total <= limit {
                break;
            }
            if remove(&copy)? {
                total -= copy.size;
            }
        }
        Ok(())
    }

    /// Deletes everything that no program may be about to open.
    pub fn clear(&self) -> io::Result<()> {
        let _choice = lock(&self.choice);
        self.copies()?.iter().try_for_each(|copy| remove(copy).map(drop))
    }

    /// Deletes what was not used for so long that its time is over. `last` is when this was done
    /// before, by the clock of that time; without it, there is nothing to compare the clock with.
    pub fn expire(&self, now: SystemTime, last: Option<SystemTime>) -> io::Result<()> {
        for mut copy in self.copies()? {
            let _choice = lock(&self.choice);
            let used = believable(copy.used, now, last);
            if used != copy.used {
                set_time(&copy.path, used);
                copy.used = used;
            }
            if now.duration_since(used).is_ok_and(|age| age > copy.stays()) {
                remove(&copy)?;
            }
        }
        Ok(())
    }
}

/// Unless somebody used it since it was looked at, or may be about to open it. Only while the choice
/// of files is locked.
fn remove(copy: &Found) -> io::Result<bool> {
    let used = fs::metadata(&copy.path).and_then(|about| about.modified());
    let is_as_before = used.is_ok_and(|used| used == copy.used);
    // Nobody has the path of a file that was only fetched ahead.
    if !is_as_before || (copy.place != Place::Ahead && is_just_now(copy.used)) {
        return Ok(false);
    }
    disk::remove_file(&copy.path)?;
    let _ = copy.path.parent().map(fs::remove_dir);
    Ok(true)
}

/// When a file was last used, by the clock of now. See [`MOST_AT_ONCE`].
fn believable(used: SystemTime, now: SystemTime, last: Option<SystemTime>) -> SystemTime {
    let moved = match last.map(|last| (last, now.duration_since(last))) {
        Some((last, Ok(passed))) => {
            let excess = passed.saturating_sub(MOST_AT_ONCE);
            // What was used since then may have its time from either clock.
            if used <= last { used.checked_add(excess) } else { last.checked_add(excess) }
                .map(|moved| moved.max(used))
        }
        Some((_, Err(back))) if used > now => used.checked_sub(back.duration()),
        _ => Some(used),
    };
    moved.unwrap_or(now).min(now)
}

/// Whether it is time to look again for files whose time is over.
pub(super) fn is_due(now: SystemTime, last: Option<SystemTime>) -> bool {
    // An error means that the clock was set back.
    last.is_none_or(|last| now.duration_since(last).map_or(true, |passed| passed >= DAY))
}

pub(super) fn entries(dir: &Path) -> io::Result<Vec<PathBuf>> {
    match fs::read_dir(dir) {
        Ok(found) => found.map(|entry| entry.map(|entry| entry.path())).collect(),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(error),
    }
}

#[expect(clippy::disallowed_methods, reason = "file times are the system's own time")]
fn system_time() -> SystemTime {
    SystemTime::now()
}

fn touch(path: &Path) {
    set_time(path, system_time());
}

/// If that fails, the file is only deleted sooner.
fn set_time(path: &Path, time: SystemTime) {
    let times = FileTimes::new().set_modified(time);
    let _ = File::open(path).and_then(|file| file.set_times(times));
}

/// Whether a program may be about to open a file that was handed out then. A time in the future
/// says nothing about that.
fn is_just_now(used: SystemTime) -> bool {
    system_time().duration_since(used).is_ok_and(|ago| ago < HANDED_OUT)
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: Duration = Duration::from_secs(1_800_000_000);

    fn at(time: Duration) -> SystemTime {
        SystemTime::UNIX_EPOCH + time
    }

    fn put(dir: &Path, place: &str, id: &str, size: u64, age: Duration) -> PathBuf {
        let path = dir.join(place).join(id).join("a.bin");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        File::create(&path).unwrap().set_len(size).unwrap();
        set_time(&path, at(NOW - age));
        path
    }

    fn left(dir: &Path) -> Vec<String> {
        let shelf = Shelf::new(dir.to_owned());
        let name = |copy: &Found| {
            copy.path.parent().unwrap().file_name().unwrap().to_str().unwrap().to_owned()
        };
        let mut names: Vec<_> = shelf.copies().unwrap().iter().map(name).collect();
        names.sort();
        names
    }

    #[test]
    fn the_limit_takes_what_nobody_opened_and_then_what_was_not_used_for_longest() {
        let dir = tempfile::tempdir().unwrap();
        let shelf = Shelf::new(dir.path().to_owned());
        for (place, id, age) in [
            ("files", "opened-1", 9),
            ("files", "opened-2", 8),
            ("ahead", "ahead-1", 2),
            ("ahead", "ahead-2", 1),
        ] {
            put(dir.path(), place, id, 40, DAY * age);
        }
        shelf.trim(130).unwrap();
        assert_eq!(left(dir.path()), ["ahead-2", "opened-1", "opened-2"]);
        shelf.trim(50).unwrap();
        assert_eq!(left(dir.path()), ["opened-2"]);
        assert!(!dir.path().join("files/opened-1").exists(), "its directory goes as well");
    }

    /// Every download ends with this, and the user can change the limit at the same time.
    #[test]
    fn two_at_once_do_not_take_more_than_one_would() {
        for _ in 0..50 {
            let dir = tempfile::tempdir().unwrap();
            let shelf = Shelf::new(dir.path().to_owned());
            put(dir.path(), "files", "opened", 40, DAY * 9);
            for id in 0..20 {
                put(dir.path(), "ahead", &format!("ahead-{id}"), 40, DAY);
            }
            std::thread::scope(|scope| {
                for _ in 0..4 {
                    scope.spawn(|| shelf.trim(40).unwrap());
                }
            });
            assert_eq!(left(dir.path()), ["opened"]);
        }
    }

    #[test]
    fn only_a_file_that_was_just_handed_out_is_safe() {
        let dir = tempfile::tempdir().unwrap();
        let shelf = Shelf::new(dir.path().to_owned());
        for (place, id) in [("files", "1"), ("previews", "2"), ("files", "3"), ("ahead", "4")] {
            touch(&put(dir.path(), place, id, 40, DAY));
        }
        set_time(&dir.path().join("files/3/a.bin"), at(NOW - DAY));
        shelf.trim(0).unwrap();
        assert_eq!(left(dir.path()), ["1", "2"], "programs are about to open them");
        shelf.clear().unwrap();
        assert_eq!(left(dir.path()), ["1", "2"]);
    }

    /// Files whose names tell how many days ago they were used.
    fn of_all_ages(dir: &Path) {
        for days in [0, 1, 2, 8, 29, 31] {
            put(dir, "ahead", &format!("a{days:02}"), 1, DAY * days);
            put(dir, "files", &format!("f{days:02}"), 1, DAY * days);
        }
        put(dir, "files", "large-6", LARGE + 1, DAY * 6);
        put(dir, "files", "large-8", LARGE + 1, DAY * 8);
        put(dir, "previews", "p8", 1, DAY * 8);
    }

    const RIGHT: [&str; 9] = ["a00", "a01", "a02", "f00", "f01", "f02", "f08", "f29", "large-6"];

    #[test]
    fn every_kind_of_file_has_its_time() {
        for last in [None, Some(at(NOW - DAY)), Some(at(NOW))] {
            let dir = tempfile::tempdir().unwrap();
            of_all_ages(dir.path());
            Shelf::new(dir.path().to_owned()).expire(at(NOW), last).unwrap();
            assert_eq!(left(dir.path()), RIGHT);
        }
    }

    #[test]
    fn a_clock_that_was_wrong_for_a_while_costs_a_few_days_and_not_everything() {
        let year = DAY * 365;
        let dir = tempfile::tempdir().unwrap();
        let shelf = Shelf::new(dir.path().to_owned());
        of_all_ages(dir.path());
        shelf.expire(at(NOW), Some(at(NOW))).unwrap();
        // It jumps ahead, and a file is used while it is wrong.
        shelf.expire(at(NOW + year), Some(at(NOW))).unwrap();
        assert_eq!(left(dir.path()), ["a00", "a01", "f00", "f01", "f02", "f08"]);
        assert_eq!(
            believable(at(NOW + DAY / 2), at(NOW + year), Some(at(NOW))),
            at(NOW + year - DAY * 6)
        );
        set_time(&put(dir.path(), "files", "wrong", 1, DAY), at(NOW + year));
        // It is corrected, and a file is used before anybody looks again.
        put(dir.path(), "files", "right", 1, Duration::ZERO);
        shelf.expire(at(NOW + DAY), Some(at(NOW + year))).unwrap();
        let left_then = ["a00", "a01", "f00", "f01", "f02", "f08", "right", "wrong"];
        assert_eq!(left(dir.path()), left_then);
        // Nothing stays forever because of it.
        for day in 1..=32 {
            shelf.expire(at(NOW + DAY * (day + 1)), Some(at(NOW + DAY * day))).unwrap();
        }
        assert!(left(dir.path()).is_empty(), "{:?}", left(dir.path()));
    }

    #[test]
    fn a_clock_that_starts_in_1970_deletes_nothing_either_way() {
        let dir = tempfile::tempdir().unwrap();
        let shelf = Shelf::new(dir.path().to_owned());
        put(dir.path(), "ahead", "a", 1, Duration::ZERO);
        put(dir.path(), "files", "f", 1, DAY * 20);
        shelf.expire(at(DAY), Some(at(NOW))).unwrap();
        shelf.expire(at(NOW), Some(at(DAY))).unwrap();
        assert_eq!(left(dir.path()), ["a", "f"]);
    }

    #[test]
    fn a_time_in_the_future_begins_today() {
        let dir = tempfile::tempdir().unwrap();
        let shelf = Shelf::new(dir.path().to_owned());
        set_time(&put(dir.path(), "ahead", "a", 1, DAY), at(NOW * 2));
        shelf.expire(at(NOW), None).unwrap();
        assert_eq!(left(dir.path()), ["a"]);
        shelf.expire(at(NOW + DAY * 8), None).unwrap();
        assert!(left(dir.path()).is_empty());
    }

    #[test]
    fn a_look_is_due_after_a_day_or_when_the_clock_was_set_back() {
        let last = Some(at(NOW));
        assert!(!is_due(at(NOW + DAY / 2), last));
        assert!(is_due(at(NOW + DAY), last) && is_due(at(NOW - DAY / 24), last));
        assert!(is_due(at(NOW), None));
    }
}
