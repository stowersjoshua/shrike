//! Dates and durations as people type them.

use std::ops::RangeInclusive;

use jiff::civil::{Date, Weekday};
use jiff::{Span, ToSpan};

use crate::MINUTES_PER_DAY;
use crate::calendar::{MAX_DURATION, add_days};
use crate::query::week_start;

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum DateInputError {
    /// Nothing was typed. In a date cell this means that the date is cleared.
    #[error("Type a date, such as today, fri, +3d, 16 or 2027-01-04.")]
    Empty,
    #[error("Not a date. Try today, fri, +3d, 16 or 2027-01-04.")]
    NotUnderstood,
    #[error("The date must be between 1970 and 2099.")]
    OutOfRange,
}

/// The dates Wrike accepts.
const YEARS: RangeInclusive<i16> = 1970..=2099;

const MONTHS: [&str; 12] = [
    "january",
    "february",
    "march",
    "april",
    "may",
    "june",
    "july",
    "august",
    "september",
    "october",
    "november",
    "december",
];

const WEEKDAYS: [(&str, Weekday); 7] = [
    ("monday", Weekday::Monday),
    ("tuesday", Weekday::Tuesday),
    ("wednesday", Weekday::Wednesday),
    ("thursday", Weekday::Thursday),
    ("friday", Weekday::Friday),
    ("saturday", Weekday::Saturday),
    ("sunday", Weekday::Sunday),
];

/// Understands a date relative to `today`. Case does not matter, and words can be shortened to
/// three letters.
///
/// | Typed | Meaning |
/// |---|---|
/// | `t`, `tom`, `y` | today, tomorrow, yesterday |
/// | `16` | the next 16th, today included |
/// | `+3d`, `-1w`, `2m`, `in 2 weeks`, `+3` | that far from today |
/// | `fri` | the next Friday after today |
/// | `next fri` | the Friday of the next week |
/// | `next week`, `next month` | the Monday of the next week, the first day of the next month |
/// | `eom` | the last day of this month |
/// | `4 jan`, `jan 4`, `4 jan 2028` | without a year the next one, today included |
/// | `2027-01-04` | that date |
///
/// Weeks begin on `first_weekday`. On a Sunday it decides whether tomorrow is in the next week.
///
/// Forms such as `1/4` are refused, because people read them in two ways.
pub fn parse_date(text: &str, today: Date, first_weekday: Weekday) -> Result<Date, DateInputError> {
    let in_next_week = |day: Weekday| {
        let week = add_days(week_start(today, first_weekday), 7);
        add_days(week, i64::from(first_weekday.until(day)))
    };
    let text = text.to_lowercase().replace(',', " ");
    let words: Vec<&str> = text.split_whitespace().collect();
    let date = match words.as_slice() {
        [] => return Err(DateInputError::Empty),
        ["t"] => Some(today),
        ["y"] => Some(add_days(today, -1)),
        ["eom"] | ["end", "of", "month"] => Some(today.last_of_month()),
        ["next", "week"] => Some(in_next_week(Weekday::Monday)),
        ["next", "month"] => today.last_of_month().tomorrow().ok(),
        ["next", day] => weekday(day).map(in_next_week),
        ["in", rest @ ..] => distance(&rest.concat(), false).and_then(|by| shift(today, by)),
        [word] => single_word(word, today),
        [a, b] => month_and_day(a, b, None, today).or_else(|| spaced_distance(a, b, today)),
        [a, b, year] => year.parse().ok().and_then(|y| month_and_day(a, b, Some(y), today)),
        _ => None,
    };
    let date = date.ok_or(DateInputError::NotUnderstood)?;
    if YEARS.contains(&date.year()) { Ok(date) } else { Err(DateInputError::OutOfRange) }
}

fn single_word(word: &str, today: Date) -> Option<Date> {
    if is_short_for(word, "today") {
        return Some(today);
    }
    if is_short_for(word, "tomorrow") {
        return Some(add_days(today, 1));
    }
    if is_short_for(word, "yesterday") {
        return Some(add_days(today, -1));
    }
    if let Some(wanted) = weekday(word) {
        let ahead = today.weekday().until(wanted);
        return Some(add_days(today, if ahead == 0 { 7 } else { i64::from(ahead) }));
    }
    if let Some(day) = day_of_month(word) {
        // Every day number occurs at least once in two neighboring months.
        let next = today.last_of_month().tomorrow().ok()?;
        return [today, next]
            .into_iter()
            .chain(next.last_of_month().tomorrow())
            .filter_map(|month| Date::new(month.year(), month.month(), day).ok())
            .find(|date| *date >= today);
    }
    iso(word).or_else(|| distance(word, true).and_then(|by| shift(today, by)))
}

fn spaced_distance(number: &str, unit: &str, today: Date) -> Option<Date> {
    shift(today, distance(&format!("{number}{unit}"), false)?)
}

fn shift(today: Date, by: Span) -> Option<Date> {
    today.checked_add(by).ok()
}

/// `+3d`, `2w`. A bare number needs a sign, because without one it is a day of the month.
fn distance(text: &str, bare_needs_sign: bool) -> Option<Span> {
    let (sign, rest) = match text.strip_prefix(['+', '-']) {
        Some(rest) if text.starts_with('-') => (-1, rest),
        Some(rest) => (1, rest),
        None => (1, text),
    };
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    let (number, unit) = rest.split_at(digits);
    // Five digits are enough for every date in range, and too few to overflow a span.
    let number = Some(number).filter(|n| n.len() <= 5)?.parse::<i32>().ok()? * sign;
    match unit {
        "" if bare_needs_sign && rest.len() == text.len() => None,
        "" | "d" | "day" | "days" => Some(number.days()),
        "w" | "wk" | "week" | "weeks" => Some(number.weeks()),
        "m" | "mo" | "month" | "months" => Some(number.months()),
        "y" | "yr" | "year" | "years" => {
            Some(number).filter(|n| n.abs() < 1_000).map(|n| n.years())
        }
        _ => None,
    }
}

fn month_and_day(a: &str, b: &str, year: Option<i16>, today: Date) -> Option<Date> {
    let (month, day) = match (month(a), month(b)) {
        (Some(month), None) => (month, day_of_month(b)?),
        (None, Some(month)) => (month, day_of_month(a)?),
        _ => return None,
    };
    if let Some(year) = year {
        return Date::new(year, month, day).ok();
    }
    // Up to eight years until the next February 29.
    (0..=8)
        .filter_map(|ahead| Date::new(today.year().saturating_add(ahead), month, day).ok())
        .find(|date| *date >= today)
}

fn iso(text: &str) -> Option<Date> {
    let mut parts = text.split('-');
    let (year, month, day) = (parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some() || year.len() != 4 {
        return None;
    }
    Date::new(year.parse().ok()?, month.parse().ok()?, day.parse().ok()?).ok()
}

/// `16` or `16th`.
fn day_of_month(text: &str) -> Option<i8> {
    let digits = text.bytes().take_while(u8::is_ascii_digit).count();
    let (number, ending) = text.split_at(digits);
    if !["", "st", "nd", "rd", "th"].contains(&ending) {
        return None;
    }
    number.parse().ok().filter(|day| (1..=31).contains(day))
}

fn month(text: &str) -> Option<i8> {
    (1..).zip(MONTHS).find(|(_, name)| is_short_for(text, name)).map(|(number, _)| number)
}

fn weekday(text: &str) -> Option<Weekday> {
    WEEKDAYS.iter().find(|(name, _)| is_short_for(text, name)).map(|(_, day)| *day)
}

fn is_short_for(text: &str, word: &str) -> bool {
    text.len() >= 3 && word.starts_with(text)
}

/// Working minutes from text such as `3`, `0.5d`, `4h`, `1d 4h`, `90m` or `2w`. A bare number
/// means days, and a week has five of them. `None` if it is not understood or too long.
pub fn parse_duration(text: &str) -> Option<i64> {
    let text = text.to_lowercase().replace(',', ".");
    let mut rest = text.trim();
    let mut total = 0.0;
    if rest.is_empty() {
        return None;
    }
    while !rest.is_empty() {
        let number = rest.bytes().take_while(|b| b.is_ascii_digit() || *b == b'.').count();
        let (value, after) = rest.split_at(number);
        let after = after.trim_start();
        let letters = after.bytes().take_while(u8::is_ascii_alphabetic).count();
        let (unit, after) = after.split_at(letters);
        let minutes = match unit {
            // Only on its own: "1d 4" is more likely unfinished than four days.
            "" if rest.len() == number && total == 0.0 => MINUTES_PER_DAY,
            "w" | "wk" | "week" | "weeks" => 5 * MINUTES_PER_DAY,
            "d" | "day" | "days" => MINUTES_PER_DAY,
            "h" | "hr" | "hour" | "hours" => 60,
            "m" | "min" | "minute" | "minutes" => 1,
            _ => return None,
        };
        total += value.parse::<f64>().ok()? * minutes as f64;
        rest = after.trim_start();
    }
    let minutes = total.round();
    (minutes <= MAX_DURATION as f64).then_some(minutes as i64)
}

/// Working time in a form that [`parse_duration`] reads back, such as `1d 4h`.
pub fn format_duration(minutes: i64) -> String {
    let sign = if minutes < 0 { "-" } else { "" };
    let minutes = minutes.unsigned_abs();
    let day = MINUTES_PER_DAY.unsigned_abs();
    let parts = [(minutes / day, "d"), (minutes % day / 60, "h"), (minutes % 60, "m")];
    let parts: Vec<String> = parts
        .into_iter()
        .filter(|(count, _)| *count > 0)
        .map(|(count, unit)| format!("{count}{unit}"))
        .collect();
    if parts.is_empty() { "0d".to_owned() } else { format!("{sign}{}", parts.join(" ")) }
}
