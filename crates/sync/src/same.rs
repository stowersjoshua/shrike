//! Whether two values mean the same.
//!
//! Wrike does not return what was sent byte for byte: it writes punctuation in HTML as numbers,
//! renames tags and works out durations itself. Taking such a difference for somebody else's
//! change would bother the user with conflicts that are none, or send an edit again and again.

use markup::Document;
use model::calendar::{DAY_END, DAY_START};
use model::{FieldValue, Schedule, WorkCalendar};
use store::{Slot, Value};

pub(crate) fn same_value(slot: Slot, a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Text(a), Value::Text(b)) if slot == Slot::Description => same_markup(a, b),
        (Value::Text(a), Value::Text(b)) if slot == Slot::Title => same_title(a, b),
        (Value::Text(a), Value::Text(b)) => a.trim() == b.trim(),
        (Value::Comment(Some(a)), Value::Comment(Some(b))) => same_markup(a, b),
        (Value::Schedule(a), Value::Schedule(b)) => same_schedule(a, b),
        (Value::Field(Some(a)), Value::Field(Some(b))) => same_field(a, b),
        // The manual order belongs to everybody, so a place is never compared.
        (Value::Place { .. }, Value::Place { .. }) => false,
        _ => a == b,
    }
}

pub(crate) fn same_title(a: &str, b: &str) -> bool {
    a.trim() == b.trim() || is_plain_title(a, b) || is_plain_title(b, a)
}

/// Whether one title is what Wrike makes of the other one in the name of a folder: it puts a space in
/// place of each comma. No folder of a real account had a slash or a double quote in its name either,
/// while many tasks did, so those are taken to go the same way.
fn is_plain_title(plain: &str, typed: &str) -> bool {
    typed.contains(NOT_IN_FOLDERS) && plain.trim() == typed.replace(NOT_IN_FOLDERS, " ").trim()
}

const NOT_IN_FOLDERS: [char; 4] = [',', '/', '\\', '"'];

pub(crate) fn same_markup(a: &str, b: &str) -> bool {
    a.trim() == b.trim() || Document::parse(a) == Document::parse(b)
}

/// The server has the final say on the duration of a planned task, so it does not count.
pub(crate) fn same_schedule(a: &Schedule, b: &Schedule) -> bool {
    match (a, b) {
        (
            Schedule::Planned { start, due, work_on_weekends, .. },
            Schedule::Planned { start: s, due: d, work_on_weekends: w, .. },
        ) => (start, due, work_on_weekends) == (s, d, w),
        (Schedule::Backlog { duration: a }, Schedule::Backlog { duration: b }) => {
            a.unwrap_or(0) == b.unwrap_or(0)
        }
        _ => a == b,
    }
}

/// Whether Wrike can have made these dates from the others by moving a task along with another one.
/// It keeps the working time then, so a task that got longer was changed by somebody.
pub(crate) fn is_shifted(before: &Schedule, after: &Schedule) -> bool {
    match (before, after) {
        (
            Schedule::Planned { duration, work_on_weekends, .. },
            Schedule::Planned { duration: now, work_on_weekends: weekends, .. },
        ) => (duration, work_on_weekends) == (now, weekends),
        (Schedule::Milestone { .. }, Schedule::Milestone { .. }) => true,
        _ => same_schedule(before, after),
    }
}

/// Whether Wrike's answer to an edit shows that it did not do it: the old value is still there.
///
/// `None` in the answer means that nothing can be said for certain, and so do all values that
/// Wrike puts in order itself, because then the old value can be its reading of the new one:
///
/// - dates, for which there is [`kept_the_old_dates`];
/// - descriptions, comments and text fields, whose markup and spaces it rewrites;
/// - numbers, durations and dates in fields, which it rounds;
/// - fields that hold people, or a kind that we do not know;
/// - the manual order, which others change all the time.
///
/// A value that is neither the old nor the new one is not a refusal either. Somebody else may
/// have changed it right after us, or a rule in Wrike did.
pub(crate) fn kept_the_old(slot: Slot, old: &Value, wanted: &Value, shown: Option<&Value>) -> bool {
    /// In a form in which two values that differ cannot mean the same.
    fn certain(value: &Value) -> Option<Value> {
        Some(match value {
            Value::Text(text) => Value::Text(text.split_whitespace().collect::<Vec<_>>().join(" ")),
            // Wrike does not tell an empty field from one that was never set.
            Value::Field(None | Some(FieldValue::Checkbox(false))) => Value::Field(None),
            Value::Field(Some(FieldValue::Choices(list))) if list.is_empty() => Value::Field(None),
            Value::Field(Some(FieldValue::Choices(list))) => {
                let mut list = list.clone();
                list.sort();
                Value::Field(Some(FieldValue::Choices(list)))
            }
            Value::Field(Some(FieldValue::Checkbox(true) | FieldValue::Choice(_)))
            | Value::Exists(_)
            | Value::Status(_)
            | Value::Importance(_)
            | Value::Member(_)
            | Value::Link(Some(_)) => value.clone(),
            Value::Field(_)
            | Value::Schedule(_)
            | Value::Place { .. }
            | Value::Link(None)
            | Value::Comment(_) => return None,
        })
    }
    if slot == Slot::Description || same_value(slot, old, wanted) {
        return false;
    }
    let (Some(old), Some(wanted)) = (certain(old), certain(wanted)) else { return false };
    old != wanted && shown.and_then(certain) == Some(old)
}

/// The same for dates. Wrike moves them to working days and into working hours, so the old dates
/// can be its reading of the new ones. If there was nothing to correct, it just did not do it.
pub(crate) fn kept_the_old_dates(
    old: &Schedule,
    wanted: &Schedule,
    shown: &Schedule,
    calendar: &WorkCalendar,
) -> bool {
    let needs_no_correction = match wanted {
        Schedule::Planned { start, due, work_on_weekends, .. } => {
            let days = calendar.days(*work_on_weekends);
            [start, due]
                .into_iter()
                .all(|at| days.is_working(at.date()) && (DAY_START..=DAY_END).contains(&at.time()))
        }
        Schedule::Backlog { .. } | Schedule::Milestone { .. } => true,
    };
    needs_no_correction && same_schedule(old, shown) && !same_schedule(old, wanted)
}

fn same_field(a: &FieldValue, b: &FieldValue) -> bool {
    fn same_set<T: Ord + Clone>(a: &[T], b: &[T]) -> bool {
        let sorted = |list: &[T]| {
            let mut list = list.to_vec();
            list.sort();
            list
        };
        sorted(a) == sorted(b)
    }
    match (a, b) {
        (FieldValue::Number(a), FieldValue::Number(b)) => {
            a == b || matches!((a.parse::<f64>(), b.parse::<f64>()), (Ok(a), Ok(b)) if a == b)
        }
        (FieldValue::Text(a), FieldValue::Text(b)) => a.split_whitespace().eq(b.split_whitespace()),
        (FieldValue::Choices(a), FieldValue::Choices(b)) => same_set(a, b),
        (FieldValue::Contacts(a), FieldValue::Contacts(b)) => same_set(a, b),
        _ => a == b,
    }
}

#[cfg(test)]
mod tests {
    use jiff::civil::date;

    use super::*;

    #[test]
    fn other_ways_to_write_the_same_markup() {
        for (sent, returned) in [
            ("It's 2 + 2 = 4", "It&#39;s 2 &#43; 2 &#61; 4"),
            ("<strong>Oak</strong><br>\"Ash\"", "<b>Oak</b><br />&#34;Ash&#34;"),
            ("<em>a</em>&nbsp;b &amp; c", "<i>a</i>&#160;b &#38; c"),
            ("", " "),
        ] {
            assert!(same_markup(sent, returned), "{sent} and {returned}");
        }
    }

    #[test]
    fn a_folder_name_without_its_commas_is_the_same() {
        let same = |a: &str, b: &str| {
            same_value(Slot::Title, &Value::Text(a.into()), &Value::Text(b.into()))
        };
        assert!(
            same("Rigging, sails", "Rigging  sails") && same("Rigging  sails", "Rigging, sails")
        );
        assert!(same("Hull/keel,", "Hull keel"));
        assert!(!same("Rigging, sails", "Rigging sails"), "somebody took the second space away");
        assert!(!same("Rigging, sails", "Rigging; sails"));
    }

    #[test]
    fn real_changes_are_noticed() {
        for (sent, returned) in [
            ("Oak", "<b>Oak</b>"),
            ("a &amp;lt; b", "a &lt; b"),
            ("It's", "Its"),
            ("one<br>two", "one two"),
            ("<a href=\"https://example.com/1\">x</a>", "<a href=\"https://example.com/2\">x</a>"),
        ] {
            assert!(!same_markup(sent, returned), "{sent} and {returned}");
        }
    }

    #[test]
    fn a_refusal_is_told_from_a_rewritten_value() {
        let text = |text: &str| Value::Text(text.into());
        let field = |value| Value::Field(Some(value));
        let choice = |text: &str| field(FieldValue::Choice(text.into()));
        let none = Value::Field(None);
        let kept_the_old = |old: &Value, wanted: &Value, shown: Option<&Value>| {
            kept_the_old(Slot::Title, old, wanted, shown)
        };
        for (old, wanted, shown) in [
            (text("Oak"), text("Elm"), text("Oak")),
            (Value::Member(false), Value::Member(true), Value::Member(false)),
            (Value::Exists(true), Value::Exists(false), Value::Exists(true)),
            (none.clone(), choice("red"), none.clone()),
            (choice("red"), none.clone(), choice("red")),
        ] {
            assert!(kept_the_old(&old, &wanted, Some(&shown)), "{old:?} to {wanted:?}");
            assert!(!kept_the_old(&old, &wanted, Some(&wanted)));
            assert!(!kept_the_old(&old, &wanted, None));
        }
        let number = |text: &str| field(FieldValue::Number(text.into()));
        for (old, wanted, shown) in [
            (text("Oak"), text("Elm"), text("Ash")),
            (text("Oak tree"), text("Oak  tree "), text("Oak tree")),
            (number("1.5"), number("1.5001"), number("1.5")),
            (none.clone(), field(FieldValue::Checkbox(false)), none),
        ] {
            assert!(!kept_the_old(&old, &wanted, Some(&shown)), "{old:?} to {wanted:?}");
        }
    }

    #[test]
    fn a_duration_belongs_to_the_server() {
        let from = |duration, work_on_weekends| Schedule::Planned {
            start: date(2026, 3, 2).at(9, 0, 0, 0),
            due: date(2026, 3, 3).at(17, 0, 0, 0),
            duration,
            work_on_weekends,
        };
        assert!(same_schedule(&from(960, false), &from(480, false)));
        assert!(!same_schedule(&from(960, false), &from(960, true)));
        let backlog = |duration| Schedule::Backlog { duration };
        assert!(same_schedule(&backlog(None), &backlog(Some(0))));
        assert!(!same_schedule(&backlog(None), &backlog(Some(480))));
    }

    #[test]
    fn fields_are_compared_by_meaning() {
        let number = |text: &str| FieldValue::Number(text.into());
        assert!(same_field(&number("1.50"), &number("1.5")));
        assert!(!same_field(&number("1.5"), &number("15")));
        let choices = |list: &[&str]| {
            FieldValue::Choices(list.iter().map(|text| (*text).to_owned()).collect())
        };
        assert!(same_field(&choices(&["a", "b"]), &choices(&["b", "a"])));
    }
}
