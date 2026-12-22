//! Custom field values as text.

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
    fn cap_task_detail__fields_show_clock_times_without_working_days() {
        assert_eq!(clock_time(450), "7 h 30 min");
        assert_eq!(clock_time(-90), "−1 h 30 min");
        assert_eq!(clock_time(31_680), "528 h");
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
