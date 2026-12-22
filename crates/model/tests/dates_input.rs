//! Typed dates and durations.
#![expect(non_snake_case, reason = "capability tests are named cap_<capability>__<criterion>")]

use jiff::civil::{Date, Weekday, date};
use model::calendar::add_days;
use model::dates_input::{
    DateInputError, format_duration, parse_date, parse_duration, read_duration,
};
use model::limits::{FIRST_DAY, LAST_DAY, LONGEST, Limit};
use proptest::prelude::*;

/// A Wednesday.
const TODAY: Date = date(2027, 1, 20);

#[test]
fn cap_create_task__dates_are_understood_relative_to_today() {
    let expected = [
        ("t", date(2027, 1, 20)),
        ("Today", date(2027, 1, 20)),
        ("tom", date(2027, 1, 21)),
        ("tomorrow", date(2027, 1, 21)),
        ("y", date(2027, 1, 19)),
        ("20", date(2027, 1, 20)),
        ("16", date(2027, 2, 16)),
        ("31st", date(2027, 1, 31)),
        ("+3d", date(2027, 1, 23)),
        ("+3", date(2027, 1, 23)),
        ("3d", date(2027, 1, 23)),
        ("-1w", date(2027, 1, 13)),
        ("2 weeks", date(2027, 2, 3)),
        ("in 2 months", date(2027, 3, 20)),
        ("fri", date(2027, 1, 22)),
        ("Thurs", date(2027, 1, 21)),
        ("wed", date(2027, 1, 27)),
        ("mon", date(2027, 1, 25)),
        ("next fri", date(2027, 1, 29)),
        ("next week", date(2027, 1, 25)),
        ("next month", date(2027, 2, 1)),
        ("eom", date(2027, 1, 31)),
        ("4 jan", date(2028, 1, 4)),
        ("Feb 3rd", date(2027, 2, 3)),
        ("29 feb", date(2028, 2, 29)),
        ("jan 4, 2027", date(2027, 1, 4)),
        ("2027-01-04", date(2027, 1, 4)),
        (" 2027-1-4 ", date(2027, 1, 4)),
    ];
    for (text, date) in expected {
        assert_eq!(parse_date(text, TODAY, Weekday::Monday), Ok(date), "{text}");
    }
}

#[test]
fn next_week_begins_where_the_users_region_begins_it() {
    // Sunday, January 24: the last day of a week, or the first day of one.
    let sunday = date(2027, 1, 24);
    let cases = [
        ("next week", Weekday::Monday, date(2027, 1, 25)),
        ("next week", Weekday::Sunday, date(2027, 2, 1)),
        ("next fri", Weekday::Monday, date(2027, 1, 29)),
        ("next fri", Weekday::Sunday, date(2027, 2, 5)),
        ("next sun", Weekday::Monday, date(2027, 1, 31)),
        ("next sun", Weekday::Sunday, date(2027, 1, 31)),
        // Not about weeks.
        ("mon", Weekday::Sunday, date(2027, 1, 25)),
    ];
    for (text, first, expected) in cases {
        assert_eq!(parse_date(text, sunday, first), Ok(expected), "{text}, {first:?}");
    }
}

#[test]
fn a_day_that_the_next_month_lacks_is_found_later() {
    assert_eq!(parse_date("30", date(2027, 1, 31), Weekday::Monday), Ok(date(2027, 3, 30)));
    assert_eq!(parse_date("+1m", date(2027, 1, 31), Weekday::Monday), Ok(date(2027, 2, 28)));
}

#[test]
fn anything_else_is_refused_instead_of_guessed() {
    assert_eq!(parse_date("  ", TODAY, Weekday::Monday), Err(DateInputError::Empty));
    for text in ["0", "32", "1/4", "4.1.", "2027-02-30", "2027-01", "soon", "to", "+", "3x", "jan"]
    {
        assert_eq!(
            parse_date(text, TODAY, Weekday::Monday),
            Err(DateInputError::NotUnderstood),
            "{text}"
        );
    }
}

#[test]
fn dates_that_wrike_refuses_say_what_is_allowed() {
    let read = |text| parse_date(text, TODAY, Weekday::Monday);
    for (text, limit) in [
        ("+90y", Limit::Last),
        ("2100-01-01", Limit::Last),
        ("jan 1 2100", Limit::Last),
        ("+99999m", Limit::Last),
        ("+8000y", Limit::Last),
        ("in 123456789012 days", Limit::Last),
        ("-1000y", Limit::First),
        ("-99999w", Limit::First),
        ("1969-12-31", Limit::First),
        ("1066-10-14", Limit::First),
    ] {
        assert_eq!(read(text), Err(DateInputError::OutOfRange(limit)), "{text}");
    }
    assert_eq!(read("1970-01-01"), Ok(FIRST_DAY));
    assert_eq!(read("2099-12-31"), Ok(LAST_DAY));
    let text = read("+90y").unwrap_err().to_string();
    assert_eq!(text, "December 31, 2099 is the last date that Wrike accepts.");
}

#[test]
fn durations() {
    let expected = [
        ("3", Some(1440)),
        ("0.5d", Some(240)),
        ("0,5", Some(240)),
        ("4h", Some(240)),
        ("1d 4h", Some(720)),
        ("1d4h30m", Some(750)),
        ("2 weeks", Some(4800)),
        ("0", Some(0)),
        ("", None),
        ("-1d", None),
        ("1d 4", None),
        ("d", None),
        ("1.2.3", None),
        ("99999d", None),
        ("3749d 7h 59m", Some(LONGEST)),
        ("3750", None),
    ];
    for (text, minutes) in expected {
        assert_eq!(parse_duration(text), minutes, "{text}");
    }
    let too_long = "3,749 working days are the longest duration that Wrike accepts.";
    for (text, reason) in [
        ("3750", too_long),
        ("9".repeat(400).as_str(), too_long),
        ("3750 dogs", "Not a duration. Try 3, 0.5d, 4h or 2w."),
        ("", "Not a duration. Try 3, 0.5d, 4h or 2w."),
    ] {
        assert_eq!(read_duration(text).unwrap_err().to_string(), reason, "{text}");
    }
    assert_eq!(format_duration(750), "1d 4h 30m");
    assert_eq!(format_duration(0), "0d");
}

proptest! {
    #[test]
    fn written_durations_are_read_back(minutes in 0..=LONGEST) {
        prop_assert_eq!(parse_duration(&format_duration(minutes)), Some(minutes));
    }

    #[test]
    fn iso_dates_are_read_back(offset in -10_000_i64..20_000, today in 0_i64..10_000) {
        let day = add_days(TODAY, offset);
        prop_assert_eq!(parse_date(&day.to_string(), add_days(TODAY, today), Weekday::Monday), Ok(day));
    }

    #[test]
    fn a_day_number_gives_the_nearest_such_day(day in 1_i8..=31, today in 0_i64..3_000) {
        let today = add_days(TODAY, today);
        let found = parse_date(&day.to_string(), today, Weekday::Monday)?;
        prop_assert_eq!(found.day(), day);
        let earlier = (0..).map(|i| add_days(today, i)).take_while(|d| *d < found);
        prop_assert!(earlier.into_iter().all(|d| d.day() != day));
    }

    #[test]
    fn no_text_panics(text in "\\PC{0,12}", close in "[-+0-9a-z ./]{0,12}") {
        for text in [text, close] {
            let _ = parse_date(&text, TODAY, Weekday::Monday);
            let _ = parse_duration(&text);
        }
    }
}
