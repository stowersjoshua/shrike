//! Dates, durations and counts as text.

use jiff::Timestamp;
use jiff::civil::Date;
use model::fields_input::format_clock_time;
use model::{FieldKind, MINUTES_PER_DAY, Schedule};

/// "Jan 14", with the year only when it is not this year.
pub fn short_date(date: Date, today: Date) -> String {
    let day = date.strftime("%b %-d");
    if date.year() == today.year() { day.to_string() } else { format!("{day}, {}", date.year()) }
}

/// "Monday, January 18, 2027", for tooltips and screen readers.
pub fn long_date(date: Date) -> String {
    date.strftime("%A, %B %-d, %Y").to_string()
}

/// "Today", "Tomorrow", "Yesterday", or the short date.
pub fn near_date(date: Date, today: Date) -> String {
    match (date - today).get_days() {
        0 => "Today".into(),
        1 => "Tomorrow".into(),
        -1 => "Yesterday".into(),
        _ => short_date(date, today),
    }
}

/// Working time: "11 days", "1 day", "0.5 days".
pub fn working_days(minutes: i64) -> String {
    let days = days_number(minutes);
    if days == "1" { "1 day".into() } else { format!("{days} days") }
}

/// Working time as a bare number of days with at most one decimal, for table cells.
pub fn days_number(minutes: i64) -> String {
    let tenths = (minutes * 10 + MINUTES_PER_DAY / 2).div_euclid(MINUTES_PER_DAY);
    if tenths % 10 == 0 {
        (tenths / 10).to_string()
    } else {
        format!("{}.{}", tenths / 10, tenths % 10)
    }
}

/// "Jan 14 → Jan 28 · 11 days", "Jan 28 · 1 day", "Jan 29 (milestone)" or "No dates".
pub fn schedule(schedule: &Schedule, today: Date) -> String {
    match schedule {
        Schedule::Backlog { duration: None } => "No dates".into(),
        Schedule::Backlog { duration: Some(minutes) } => {
            format!("No dates · {}", working_days(*minutes))
        }
        Schedule::Milestone { due } => format!("{} (milestone)", short_date(due.date(), today)),
        Schedule::Planned { start, due, duration, .. } => {
            let days = date_span(start.date(), due.date(), today);
            format!("{days} · {}", working_days(*duration))
        }
    }
}

/// "Jan 14 → Jan 28", or only "Jan 28" if both are the same day.
pub fn date_span(first: Date, last: Date, today: Date) -> String {
    let last_day = short_date(last, today);
    if first == last { last_day } else { format!("{} → {last_day}", short_date(first, today)) }
}

/// How long ago something was: "just now", "8 s ago", "5 min ago", "3 h ago", "2 days ago".
pub fn ago(then: Timestamp, now: Timestamp) -> String {
    let seconds = now.as_second() - then.as_second();
    match seconds {
        ..5 => "just now".into(),
        5..60 => format!("{seconds} s ago"),
        60..3600 => format!("{} min ago", seconds / 60),
        3600..86_400 => format!("{} h ago", seconds / 3600),
        86_400..172_800 => "yesterday".into(),
        _ => format!("{} days ago", seconds / 86_400),
    }
}

/// An amount that somebody typed for a custom field, with its unit and all of its digits:
/// "12,450.5 EUR", "50 %", "1:30".
pub fn field_amount(value: f64, kind: Option<&FieldKind>) -> String {
    let grouped = || {
        let text = value.abs().to_string();
        let (whole, rest) = text.split_at(text.find('.').unwrap_or(text.len()));
        let mut out = String::from(if value < 0.0 { "−" } else { "" });
        for (at, digit) in whole.chars().enumerate() {
            if at > 0 && (whole.len() - at).is_multiple_of(3) {
                out.push(',');
            }
            out.push(digit);
        }
        out + rest
    };
    match kind {
        Some(FieldKind::Duration) => format_clock_time(value as i64),
        Some(FieldKind::Percentage { .. }) => format!("{value} %"),
        Some(FieldKind::Currency { code, .. }) => format!("{} {code}", grouped()),
        Some(FieldKind::Number { thousands: true, .. }) => grouped(),
        _ => value.to_string(),
    }
}

/// "1 task", "20 tasks". The plural just adds an s.
pub fn count(n: usize, noun: &str) -> String {
    if n == 1 { format!("1 {noun}") } else { format!("{n} {noun}s") }
}

/// Bytes for people: "18 kB", "1.9 GB".
pub fn file_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["bytes", "kB", "MB", "GB", "TB"];
    let mut size = bytes as f64;
    let mut unit = 0;
    while size >= 999.5 && unit + 1 < UNITS.len() {
        size /= 1000.0;
        unit += 1;
    }
    if unit > 0 && size < 9.95 {
        format!("{size:.1} {}", UNITS[unit])
    } else {
        format!("{size:.0} {}", UNITS[unit])
    }
}

#[cfg(test)]
mod tests {
    use jiff::civil::date;

    use super::*;

    #[test]
    fn dates_name_the_year_only_when_needed() {
        let today = date(2027, 1, 18);
        assert_eq!(short_date(date(2027, 2, 4), today), "Feb 4");
        assert_eq!(short_date(date(2026, 12, 4), today), "Dec 4, 2026");
        assert_eq!(near_date(date(2027, 1, 19), today), "Tomorrow");
    }

    #[test]
    fn durations_keep_half_days() {
        assert_eq!(working_days(480), "1 day");
        assert_eq!(working_days(240), "0.5 days");
        assert_eq!(days_number(480 * 11), "11");
    }

    #[test]
    fn schedules_read_as_a_sentence() {
        let today = date(2027, 1, 18);
        let planned = Schedule::Planned {
            start: date(2027, 1, 14).at(9, 0, 0, 0),
            due: date(2027, 1, 28).at(17, 0, 0, 0),
            duration: 480 * 11,
            work_on_weekends: false,
        };
        assert_eq!(schedule(&planned, today), "Jan 14 → Jan 28 · 11 days");
        assert_eq!(schedule(&Schedule::UNSCHEDULED, today), "No dates");
        let one_day = |hours: i8, duration| Schedule::Planned {
            start: date(2027, 1, 28).at(9, 0, 0, 0),
            due: date(2027, 1, 28).at(9 + hours, 0, 0, 0),
            duration,
            work_on_weekends: false,
        };
        assert_eq!(schedule(&one_day(8, 480), today), "Jan 28 · 1 day");
        assert_eq!(schedule(&one_day(4, 240), today), "Jan 28 · 0.5 days");
    }

    #[test]
    fn sizes_are_short() {
        assert_eq!(file_size(612), "612 bytes");
        assert_eq!(file_size(18_204), "18 kB");
        assert_eq!(file_size(3_481_220), "3.5 MB");
        assert_eq!(file_size(1_932_735_283), "1.9 GB");
        assert_eq!(file_size(999_900), "1.0 MB");
    }
}
