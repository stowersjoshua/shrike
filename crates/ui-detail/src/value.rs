//! Custom field values as text, and typed text as values.

use jiff::civil::Date;
use model::{Catalog, FieldKind, FieldValue};
use ui_kit::format;

/// A value as the pane shows it. Numbers keep every digit that Wrike has.
pub(crate) fn show(
    kind: Option<&FieldKind>,
    value: &FieldValue,
    catalog: &Catalog,
    today: Date,
) -> String {
    match value {
        FieldValue::Number(text) => match kind {
            Some(FieldKind::Percentage { decimals }) => format!("{} %", pad(text, *decimals)),
            Some(FieldKind::Currency { code, decimals }) => {
                format!("{} {code}", group(&pad(text, *decimals)))
            }
            Some(FieldKind::Number { decimals, thousands: true }) => group(&pad(text, *decimals)),
            Some(FieldKind::Number { decimals, .. }) => pad(text, *decimals),
            _ => text.clone(),
        },
        FieldValue::Text(text) | FieldValue::Choice(text) | FieldValue::Raw(text) => text.clone(),
        FieldValue::Date(date) => format::short_date(*date, today),
        FieldValue::Duration(minutes) => clock_time(*minutes),
        FieldValue::Checkbox(on) => if *on { "Yes" } else { "No" }.to_owned(),
        FieldValue::Choices(all) => all.join(", "),
        FieldValue::Contacts(all) => {
            let names = all.iter().map(|id| {
                catalog.contacts.get(id).map_or("Unknown person", |contact| contact.name.as_str())
            });
            names.collect::<Vec<_>>().join(", ")
        }
    }
}

/// Adds zeros up to the number of decimals of the field, and never removes a digit.
fn pad(number: &str, decimals: u8) -> String {
    let decimals = usize::from(decimals);
    let known = number.split_once('.').map_or(0, |(_, rest)| rest.len());
    if known >= decimals {
        return number.to_owned();
    }
    let point = if known == 0 && !number.contains('.') { "." } else { "" };
    format!("{number}{point}{}", "0".repeat(decimals - known))
}

/// "12450" as "12,450".
fn group(number: &str) -> String {
    let (sign, rest) = number.strip_prefix('-').map_or(("", number), |rest| ("-", rest));
    let (whole, decimals) = rest.split_once('.').map_or((rest, None), |(w, d)| (w, Some(d)));
    let mut out = String::from(sign);
    for (at, digit) in whole.chars().enumerate() {
        if at > 0 && (whole.len() - at).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    if let Some(decimals) = decimals {
        out.push('.');
        out.push_str(decimals);
    }
    out
}

/// "7 h 30 min". This is time on the clock, so there are no working days in it.
fn clock_time(minutes: i64) -> String {
    let sign = if minutes < 0 { "−" } else { "" };
    let (hours, rest) = (minutes.unsigned_abs() / 60, minutes.unsigned_abs() % 60);
    match (hours, rest) {
        (0, rest) => format!("{sign}{rest} min"),
        (hours, 0) => format!("{sign}{hours} h"),
        (hours, rest) => format!("{sign}{hours} h {rest} min"),
    }
}

/// Plain decimal text from a typed number. Commas may only separate thousands, because "1,5"
/// means different things to different people.
pub(crate) fn parse_number(text: &str) -> Result<String, &'static str> {
    const HELP: &str = "Not a number. Type it like 1250.5 or -3.";
    const COMMA: &str = "Use a point for decimals, as in 1250.5.";
    let text: String =
        text.trim().trim_end_matches('%').chars().filter(|c| !c.is_whitespace()).collect();
    let text = text.replace('−', "-");
    let (sign, rest) = match text.strip_prefix('-') {
        Some(rest) => ("-", rest),
        None => ("", text.strip_prefix('+').unwrap_or(&text)),
    };
    let (whole, decimals) = rest.split_once('.').unwrap_or((rest, ""));
    let mut groups = whole.split(',');
    let first = groups.next().unwrap_or_default();
    let mut digits = first.to_owned();
    for group in groups {
        if group.len() != 3 || first.is_empty() || first.len() > 3 {
            return Err(COMMA);
        }
        digits.push_str(group);
    }
    let numeric = |text: &str| text.bytes().all(|b| b.is_ascii_digit());
    if !numeric(&digits) || !numeric(decimals) || (digits.is_empty() && decimals.is_empty()) {
        return Err(HELP);
    }
    let digits = digits.trim_start_matches('0');
    let digits = if digits.is_empty() { "0" } else { digits };
    let point = if decimals.is_empty() { "" } else { "." };
    Ok(format!("{sign}{digits}{point}{decimals}"))
}

/// Minutes from "1:30", "1h 30m", "90m" or "2", which means hours.
pub(crate) fn parse_clock_time(text: &str) -> Result<i64, &'static str> {
    const HELP: &str = "Not a duration. Type it like 1:30, 1h 30m or 90m.";
    let text = text.trim().to_lowercase();
    let whole = |text: &str| -> Option<i64> {
        let digits =
            !text.is_empty() && text.len() <= 7 && text.bytes().all(|b| b.is_ascii_digit());
        if digits { text.parse().ok() } else { None }
    };
    if let Some((hours, minutes)) = text.split_once(':') {
        let minutes = whole(minutes).filter(|m| *m < 60 && minutes.len() == 2);
        return whole(hours).zip(minutes).map(|(h, m)| h * 60 + m).ok_or(HELP);
    }
    let mut rest = text.as_str();
    let mut total = 0.0;
    let mut any = false;
    while !rest.is_empty() {
        let number = rest.bytes().take_while(|b| b.is_ascii_digit() || *b == b'.').count();
        let value: f64 = rest[..number].parse().map_err(|_| HELP)?;
        let after = rest[number..].trim_start();
        let unit = after.bytes().take_while(u8::is_ascii_alphabetic).count();
        total += value
            * match &after[..unit] {
                "" if !any && after.is_empty() => 60.0,
                "h" | "hr" | "hour" | "hours" => 60.0,
                "m" | "min" | "minute" | "minutes" => 1.0,
                _ => return Err(HELP),
            };
        any = true;
        rest = after[unit..].trim_start();
    }
    if any && total < 1e8 { Ok(total.round() as i64) } else { Err(HELP) }
}

/// What [`parse_clock_time`] reads back.
pub(crate) fn clock_time_input(minutes: i64) -> String {
    format!("{}:{:02}", minutes / 60, minutes % 60)
}

/// Bytes for people: "18 kB", "1.9 GB".
pub(crate) fn file_size(bytes: u64) -> String {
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
#[expect(non_snake_case, reason = "capability tests are named cap_<capability>__<criterion>")]
mod tests {
    use super::*;

    fn number(kind: FieldKind, text: &str) -> String {
        let today = Date::constant(2027, 1, 18);
        show(Some(&kind), &FieldValue::Number(text.into()), &Catalog::default(), today)
    }

    #[test]
    fn cap_task_detail__fields_show_numbers_without_losing_digits() {
        let euro = || FieldKind::Currency { code: "EUR".into(), decimals: 2 };
        assert_eq!(number(euro(), "1250.5"), "1,250.50 EUR");
        assert_eq!(number(euro(), "-1234567890.125"), "-1,234,567,890.125 EUR");
        assert_eq!(number(FieldKind::Number { decimals: 0, thousands: true }, "12450"), "12,450");
        assert_eq!(number(FieldKind::Percentage { decimals: 1 }, "65"), "65.0 %");
    }

    #[test]
    fn cap_task_detail__fields_read_typed_numbers() {
        assert_eq!(parse_number(" 1,250.50 ").as_deref(), Ok("1250.50"));
        assert_eq!(parse_number("-3").as_deref(), Ok("-3"));
        assert_eq!(parse_number("007").as_deref(), Ok("7"));
        assert_eq!(parse_number(".5").as_deref(), Ok("0.5"));
        assert_eq!(parse_number("65 %").as_deref(), Ok("65"));
        for wrong in ["", "-", ".", "abc", "1e5", "1,5", "1234,567", "1.2.3"] {
            assert!(parse_number(wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn cap_task_detail__fields_read_typed_durations() {
        for (text, minutes) in
            [("1:30", 90), ("1h 30m", 90), ("90m", 90), ("2", 120), ("0.5", 30), ("528:00", 31_680)]
        {
            assert_eq!(parse_clock_time(text), Ok(minutes), "{text}");
        }
        for wrong in ["", "1:5", "1:75", "2d", "1h 30", "x", "-1:00"] {
            assert!(parse_clock_time(wrong).is_err(), "{wrong}");
        }
        assert_eq!(parse_clock_time(&clock_time_input(455)), Ok(455));
        assert_eq!(clock_time(450), "7 h 30 min");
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
