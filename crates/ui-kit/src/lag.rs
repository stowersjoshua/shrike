//! The lag of a link between two tasks, as people type it.

use model::dates_input::{DurationInputError, read_duration};

/// Working minutes from a typed lag, such as `2d`, `1.5`, `4h` or `-1d 2h`. A number alone means
/// days, nothing means no lag, and a minus lets the successor begin earlier. The error tells text
/// that is not understood from a lag that is too long.
pub fn read_lag(text: &str) -> Result<i64, DurationInputError> {
    let text = text.trim().replace('−', "-");
    if text.is_empty() {
        return Ok(0);
    }
    match text.strip_prefix('-') {
        Some(rest) => read_duration(rest).map(|minutes| -minutes),
        None => read_duration(text.strip_prefix('+').unwrap_or(&text)),
    }
}

#[cfg(test)]
mod tests {
    use model::dates_input::format_duration;

    use super::*;

    #[test]
    fn a_lag_has_a_sign_and_can_be_empty() {
        for (typed, minutes) in [
            ("", 0),
            ("  ", 0),
            ("2", 960),
            ("2d", 960),
            ("0.5", 240),
            ("1.5 d", 720),
            ("4 h", 240),
            ("+4h", 240),
            ("−1d", -480),
            ("-2 h", -120),
            ("+1d 2h", 600),
            ("1d 1h", 540),
            ("100 min", 100),
        ] {
            assert_eq!(read_lag(typed), Ok(minutes), "{typed}");
        }
        assert_eq!(read_lag(&format_duration(-1200)), Ok(-1200));
    }

    #[test]
    fn what_is_wrong_is_told_apart() {
        for nonsense in ["soon", "1 x", "--1", "+-1", "1d 4", "-"] {
            assert_eq!(read_lag(nonsense), Err(DurationInputError::NotUnderstood), "{nonsense}");
        }
        for long in ["99999d", "-99999d"] {
            assert_eq!(read_lag(long), Err(DurationInputError::TooLong), "{long}");
        }
    }
}
