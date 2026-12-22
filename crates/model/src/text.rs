//! Text as people compare it: without case and accents, and with numbers by value.

use unicode_normalization::UnicodeNormalization;
use unicode_normalization::char::is_combining_mark;

/// Lower-case letters without accents, so that "Élan" is found by "elan".
pub(crate) fn fold(text: &str) -> String {
    let mut out = String::new();
    fold_into(text, &mut out);
    out
}

/// Like [`fold`], but reuses a buffer. Its old content is dropped.
pub(crate) fn fold_into(text: &str, out: &mut String) {
    out.clear();
    if text.is_ascii() {
        out.push_str(text);
        out.make_ascii_lowercase();
    } else {
        out.extend(text.nfd().filter(|c| !is_combining_mark(*c)).flat_map(char::to_lowercase));
    }
}

/// Appends bytes that compare the way a person sorts: "Item 9" before "item 10".
pub(crate) fn push_sort_key(text: &str, scratch: &mut String, out: &mut Vec<u8>) {
    fold_into(text.trim(), scratch);
    let mut rest = scratch.as_bytes();
    while let Some(&byte) = rest.first() {
        if !byte.is_ascii_digit() {
            out.push(byte);
            rest = &rest[1..];
            continue;
        }
        let run = rest.iter().take_while(|b| b.is_ascii_digit()).count();
        let (digits, after) = rest.split_at(run);
        let zeros = digits.iter().take_while(|b| **b == b'0').count();
        let digits = &digits[zeros..];
        // A longer number is a larger one, so its length decides before its digits do.
        out.push(b'0');
        out.push(u8::try_from(digits.len()).unwrap_or(u8::MAX));
        out.extend_from_slice(digits);
        rest = after;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(text: &str) -> Vec<u8> {
        let mut out = Vec::new();
        push_sort_key(text, &mut String::new(), &mut out);
        out
    }

    #[test]
    fn case_and_accents_do_not_matter() {
        assert_eq!(fold("ÉLAN Vital"), "elan vital");
        assert_eq!(key("Émile"), key("emile"));
    }

    #[test]
    fn numbers_sort_by_value() {
        let mut names = ["Item 10", "item 9", "Item 1", "Item 100", "Item", "Item 09b"];
        names.sort_by_key(|name| key(name));
        assert_eq!(names, ["Item", "Item 1", "item 9", "Item 09b", "Item 10", "Item 100"]);
    }
}
