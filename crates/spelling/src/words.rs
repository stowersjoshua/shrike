//! Which parts of a text are words that can be right or wrong.

use std::borrow::Cow;
use std::collections::HashSet;
use std::ops::Range;

use model::{Catalog, NO_TEXT};
use unicode_normalization::UnicodeNormalization;
use unicode_normalization::char::is_combining_mark;

const SOFT_HYPHEN: char = '\u{ad}';

/// Finds the words that are not known, as bytes of the text. `is_known` gets each word in one
/// form: composed characters and straight apostrophes.
///
/// Not asked about: addresses, mentions, paths, code, words with digits, underscores or capitals
/// inside, and what touches [`NO_TEXT`].
pub fn unknown_words(text: &str, is_known: impl Fn(&str) -> bool) -> Vec<Range<usize>> {
    let is_known = |word: &str| {
        let word = in_one_form(word);
        // Dictionaries have this form for ordinary words, but not for names and learned ones.
        is_known(&word) || word.strip_suffix("'s").is_some_and(&is_known)
    };
    let mut unknown = Vec::new();
    for (start, piece) in pieces(text, char::is_whitespace) {
        if is_no_prose(piece) {
            continue;
        }
        for (at, compound) in pieces(piece, |c| !is_in_word(c)) {
            let is_joined = compound.contains(is_hyphen);
            if is_joined && is_plain(compound) && is_known(compound) {
                continue;
            }
            for (offset, word) in pieces(compound, is_hyphen) {
                let bare = word.trim_start_matches(is_apostrophe);
                let from = start + at + offset + (word.len() - bare.len());
                let bare = bare.trim_end_matches(is_apostrophe);
                if is_plain(bare) && bare.chars().nth(1).is_some() && !is_known(bare) {
                    unknown.push(from..from + bare.len());
                }
            }
        }
    }
    unknown
}

/// The form in which words are compared.
pub(crate) fn in_one_form(word: &str) -> Cow<'_, str> {
    if word.is_ascii() {
        return Cow::Borrowed(word);
    }
    let kept = word.chars().filter(|c| *c != SOFT_HYPHEN);
    kept.map(|c| if is_apostrophe(c) { '\'' } else { c }).nfc().collect::<String>().into()
}

/// The parts of a text between separators, each with the place where it starts.
fn pieces(text: &str, is_separator: impl Fn(char) -> bool) -> impl Iterator<Item = (usize, &str)> {
    let start = text.as_ptr().addr();
    let parts = text.split(is_separator).filter(|part| !part.is_empty());
    parts.map(move |part| (part.as_ptr().addr() - start, part))
}

/// Addresses, mentions, paths and the like.
fn is_no_prose(piece: &str) -> bool {
    let piece = piece.trim_start_matches(|c: char| "([{<\"'“‘„«".contains(c));
    let has_inner_dot = || {
        let mut around = piece.chars().zip(piece.chars().skip(1)).zip(piece.chars().skip(2));
        around.any(|((a, dot), b)| dot == '.' && a.is_alphanumeric() && b.is_alphanumeric())
    };
    piece.contains(['@', '\\', '`'])
        || piece.contains("://")
        || piece.contains("::")
        || piece.contains("()")
        || piece.starts_with(['/', '#', '~'])
        || piece.starts_with("./")
        || piece.starts_with("../")
        || has_inner_dot()
}

fn is_apostrophe(c: char) -> bool {
    matches!(c, '\'' | '’' | 'ʼ')
}

fn is_hyphen(c: char) -> bool {
    matches!(c, '-' | '\u{2010}' | '\u{2011}')
}

fn is_in_word(c: char) -> bool {
    c.is_alphanumeric()
        || matches!(c, '_' | SOFT_HYPHEN | NO_TEXT)
        || is_apostrophe(c)
        || is_hyphen(c)
        || is_combining_mark(c)
}

/// Only letters, and no capitals after the first.
fn is_plain(word: &str) -> bool {
    word.chars().enumerate().all(|(at, c)| {
        (c.is_alphabetic() && (at == 0 || !c.is_uppercase()))
            || c == SOFT_HYPHEN
            || is_apostrophe(c)
            || is_hyphen(c)
            || is_combining_mark(c)
    })
}

/// The parts of the names of people, which no dictionary has.
#[derive(Clone, Debug, Default)]
pub struct Names(HashSet<String>);

impl Names {
    pub fn of(catalog: &Catalog) -> Self {
        let people = catalog.contacts.values().filter(|contact| !contact.is_group);
        let parts = people.flat_map(|person| person.name.split(|c: char| !is_in_word(c)));
        // Both "Jean-Luc" and "Luc".
        let parts = parts.flat_map(|part| part.split(is_hyphen).chain([part]));
        Self(parts.map(|part| in_one_form(part).to_lowercase()).collect())
    }

    /// Of a word as [`unknown_words`] asks for it.
    pub fn has(&self, word: &str) -> bool {
        self.0.contains(&word.to_lowercase())
    }
}

#[cfg(test)]
mod tests {
    use super::unknown_words;

    /// What is asked for if nothing is known.
    fn asked(text: &str) -> Vec<&str> {
        unknown_words(text, |_| false).into_iter().map(|range| &text[range]).collect()
    }

    #[test]
    fn plain_words_are_asked_for() {
        assert_eq!(
            asked("Wash the hull, then (maybe) dry it."),
            ["Wash", "the", "hull", "then", "maybe", "dry", "it"]
        );
        assert_eq!(
            asked("don't ’quote’ 'this' rock’n’roll"),
            ["don't", "quote", "this", "rock’n’roll"]
        );
        assert_eq!(
            asked("and/or well-known—so…what"),
            ["and", "or", "well", "known", "so", "what"]
        );
        assert_eq!(
            asked("Größe cafe\u{301} co\u{ad}operate"),
            ["Größe", "cafe\u{301}", "co\u{ad}operate"]
        );
        assert_eq!(asked("a I - ' -- '' _"), Vec::<&str>::new(), "nothing to say about one letter");
    }

    #[test]
    fn addresses_mentions_and_codes_are_left_alone() {
        for text in [
            "https://exampul.org/wurd?x=yes",
            "(http://exampul.org)",
            "www.exampul.org",
            "exampul.org/wurd",
            "mara@exampul.org",
            "<mailto:mara@exampul.org>",
            "@wurd",
            "#wurd",
            "/usr/shrae/wurd",
            "~/wurd",
            "C:\\wurd",
            "`wurd`",
            "wurd()",
            "sdt::wurd",
            "wurd_wurd",
            "v2beta wurd7 2nd",
            "NASA WURD PDFs iPhone camelCase PascalCase",
            "file.txt e.g. i.e.",
        ] {
            assert_eq!(asked(text), Vec::<&str>::new(), "{text}");
        }
        // Only the part with the number.
        assert_eq!(asked("sonar-v2"), ["sonar"]);
        assert_eq!(asked("\u{fffc}\u{fffc}'s \u{fffc}wurd wurd\u{fffc} so"), ["so"]);
    }

    #[test]
    fn words_are_known_in_every_form() {
        let known = |word: &str| ["café", "e-mail", "Shrike", "don't"].contains(&word);
        assert_eq!(unknown_words("cafe\u{301} e-mail Shrike’s Shrike's don’t", known), []);
        let text = "x-mael";
        assert_eq!(unknown_words(text, known).first(), Some(&(2..6)));
    }
}
