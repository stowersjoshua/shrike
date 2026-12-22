//! Typed numbers and clock times.

use model::fields_input::{FieldInputError, format_clock_time, parse_clock_time, parse_number};
use proptest::prelude::*;

#[test]
fn numbers_keep_every_digit() {
    for (text, number) in [
        (" 1,250.50 ", "1250.50"),
        ("12,345,678", "12345678"),
        ("-3", "-3"),
        ("−3", "-3"),
        ("+3", "3"),
        ("007", "7"),
        (".5", "0.5"),
        ("65 %", "65"),
    ] {
        assert_eq!(parse_number(text).as_deref(), Ok(number), "{text}");
    }
    for wrong in ["", "-", ".", "%", "abc", "1e5", "1.2.3", "--1"] {
        assert_eq!(parse_number(wrong), Err(FieldInputError::NotANumber), "{wrong}");
    }
    // Better a question than a wrong amount: this could be 1.5 or 15.
    for unclear in ["1,5", ",5", "1234,567", "1,25"] {
        assert_eq!(parse_number(unclear), Err(FieldInputError::CommaInNumber), "{unclear}");
    }
}

#[test]
fn clock_times_are_read_as_people_write_them() {
    for (text, minutes) in
        [("1:30", 90), ("1h 30m", 90), ("90m", 90), ("2", 120), ("0.5", 30), ("528:00", 31_680)]
    {
        assert_eq!(parse_clock_time(text), Ok(minutes), "{text}");
    }
    for wrong in ["", "1:5", "1:75", "2d", "1h 30", "x", "inf", "NaN"] {
        assert_eq!(parse_clock_time(wrong), Err(FieldInputError::NotATime), "{wrong}");
    }
}

/// A correction can take time away.
#[test]
fn clock_times_can_be_negative() {
    for (text, minutes) in [
        ("-1:30", -90),
        ("−1:30", -90),
        (" - 2h ", -120),
        ("-1h 30m", -90),
        ("-0:45", -45),
        ("-0.5", -30),
        ("+1:30", 90),
        ("-0:00", 0),
    ] {
        assert_eq!(parse_clock_time(text), Ok(minutes), "{text}");
    }
    for wrong in ["-", "+", "--1:00", "-+1", "1:-30", "2h -30m", "-1:5", "-2d"] {
        assert_eq!(parse_clock_time(wrong), Err(FieldInputError::NotATime), "{wrong}");
    }
}

proptest! {
    #[test]
    fn clock_times_are_read_back(minutes in -10_000_000..10_000_000_i64) {
        prop_assert_eq!(parse_clock_time(&format_clock_time(minutes)), Ok(minutes));
    }

    #[test]
    fn nothing_typed_causes_a_panic(text in "[-+0-9.,:hmd% ]{0,12}|\\PC{0,8}") {
        let _ = parse_clock_time(&text);
        let _ = parse_number(&text);
    }
}
