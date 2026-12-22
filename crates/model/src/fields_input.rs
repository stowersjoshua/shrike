//! Numbers and clock times of custom fields as people type them.

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum FieldInputError {
    #[error("Not a number. Type it like 1250.5 or -3.")]
    NotANumber,
    /// "1,5" means different things to different people.
    #[error("Use a point for decimals, as in 1250.5.")]
    CommaInNumber,
    #[error("Not a time. Type it like 1:30, 2h, 45m or -1:30.")]
    NotATime,
}

/// Plain decimal text, so that no digit is lost. Commas may only separate thousands, and a
/// percent sign at the end is fine.
pub fn parse_number(text: &str) -> Result<String, FieldInputError> {
    let text: String =
        text.trim().trim_end_matches('%').chars().filter(|c| !c.is_whitespace()).collect();
    let text = text.replace('−', "-");
    let (sign, rest) = match text.strip_prefix('-') {
        Some(rest) => ("-", rest),
        None => ("", text.strip_prefix('+').unwrap_or(&text)),
    };
    let (whole, decimals) = rest.split_once('.').unwrap_or((rest, ""));
    let digits = whole.replace(',', "");
    let numeric = |text: &str| text.bytes().all(|b| b.is_ascii_digit());
    if !numeric(&digits) || !numeric(decimals) || (digits.is_empty() && decimals.is_empty()) {
        return Err(FieldInputError::NotANumber);
    }
    let mut groups = whole.split(',');
    let first = groups.next().unwrap_or_default().len();
    if whole.contains(',') && (!(1..=3).contains(&first) || groups.any(|group| group.len() != 3)) {
        return Err(FieldInputError::CommaInNumber);
    }
    let digits = digits.trim_start_matches('0');
    let digits = if digits.is_empty() { "0" } else { digits };
    let point = if decimals.is_empty() { "" } else { "." };
    Ok(format!("{sign}{digits}{point}{decimals}"))
}

/// Minutes of clock time from `1:30`, `1h 30m`, `45m` or `2`, which means hours. Days are
/// refused, because they would be working time, which this is not. A sign in front is for all of
/// it: `-1h 30m` takes away an hour and a half.
pub fn parse_clock_time(text: &str) -> Result<i64, FieldInputError> {
    let text = text.trim();
    match text.strip_prefix(['-', '−']) {
        Some(rest) => clock_time(rest).map(|minutes| -minutes),
        None => clock_time(text.strip_prefix('+').unwrap_or(text)),
    }
}

fn clock_time(text: &str) -> Result<i64, FieldInputError> {
    let wrong = FieldInputError::NotATime;
    let text = text.trim().to_lowercase();
    let whole = |text: &str| -> Option<i64> {
        let digits =
            !text.is_empty() && text.len() <= 7 && text.bytes().all(|b| b.is_ascii_digit());
        if digits { text.parse().ok() } else { None }
    };
    if let Some((hours, minutes)) = text.split_once(':') {
        let minutes = whole(minutes).filter(|m| *m < 60 && minutes.len() == 2);
        return whole(hours).zip(minutes).map(|(h, m)| h * 60 + m).ok_or(wrong);
    }
    let mut rest = text.as_str();
    let mut total = 0.0;
    let mut any = false;
    while !rest.is_empty() {
        let number = rest.bytes().take_while(|b| b.is_ascii_digit() || *b == b'.').count();
        let value: f64 = rest[..number].parse().map_err(|_| wrong)?;
        let after = rest[number..].trim_start();
        let unit = after.bytes().take_while(u8::is_ascii_alphabetic).count();
        let minutes = match &after[..unit] {
            "" if !any && after.is_empty() => 60.0,
            "h" | "hr" | "hour" | "hours" => 60.0,
            "m" | "min" | "minute" | "minutes" => 1.0,
            _ => return Err(wrong),
        };
        total += value * minutes;
        any = true;
        rest = after[unit..].trim_start();
    }
    if any && total < 1e8 { Ok(total.round() as i64) } else { Err(wrong) }
}

/// Clock time in a form that [`parse_clock_time`] reads back, such as `1:30`.
pub fn format_clock_time(minutes: i64) -> String {
    let sign = if minutes < 0 { "-" } else { "" };
    let minutes = minutes.unsigned_abs();
    format!("{sign}{}:{:02}", minutes / 60, minutes % 60)
}
