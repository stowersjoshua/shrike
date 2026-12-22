//! The lag of a link as people type and read it: "2 d", "1.5 d", "4 h" or "−1 d 2 h".

use model::MINUTES_PER_DAY;
use model::dates_input::parse_duration;

const HOUR: u64 = 60;
const DAY: u64 = MINUTES_PER_DAY.unsigned_abs();

/// Working minutes from a typed lag. A number alone means days, nothing means no lag, and a minus
/// lets the successor begin earlier. `None` if it is not understood.
pub fn parse_lag(text: &str) -> Option<i64> {
    let text = text.trim().replace('−', "-");
    if text.is_empty() {
        return Some(0);
    }
    match text.strip_prefix('-') {
        Some(rest) => parse_duration(rest).map(|minutes| -minutes),
        None => parse_duration(text.strip_prefix('+').unwrap_or(&text)),
    }
}

/// A lag in a form that [`parse_lag`] reads back without loss.
pub fn lag_text(minutes: i64) -> String {
    let sign = if minutes < 0 { "−" } else { "" };
    let parts = parts(minutes.unsigned_abs());
    let parts: Vec<String> =
        parts.iter().map(|(number, unit)| format!("{number} {unit}")).collect();
    format!("{sign}{}", parts.join(" "))
}

/// The same to be read aloud, without the sign: "1.5 days" or "1 hour 40 minutes".
pub(crate) fn spoken_lag(minutes: i64) -> String {
    let words = |(number, unit): &(String, &str)| {
        let unit = match *unit {
            "d" => "day",
            "h" => "hour",
            _ => "minute",
        };
        format!("{number} {unit}{}", if number == "1" { "" } else { "s" })
    };
    parts(minutes.unsigned_abs()).iter().map(words).collect::<Vec<_>>().join(" ")
}

/// Quarters of a day read best as one number. Anything less even is split into units, because
/// "0.21 d" would be a guess at what was meant.
fn parts(minutes: u64) -> Vec<(String, &'static str)> {
    if minutes == 0 || (minutes >= DAY && minutes.is_multiple_of(DAY / 4)) {
        let days = match (minutes / DAY, minutes % DAY / (DAY / 4)) {
            (whole, 0) => whole.to_string(),
            (whole, 1) => format!("{whole}.25"),
            (whole, 2) => format!("{whole}.5"),
            (whole, _) => format!("{whole}.75"),
        };
        return vec![(days, "d")];
    }
    let units = [(minutes / DAY, "d"), (minutes % DAY / HOUR, "h"), (minutes % HOUR, "min")];
    let used = units.into_iter().filter(|(number, _)| *number > 0);
    used.map(|(number, unit)| (number.to_string(), unit)).collect()
}
