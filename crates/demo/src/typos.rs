//! A few wrong words instead of a dictionary, so that nothing else is ever marked and pictures
//! are the same everywhere.

use std::collections::HashSet;
use std::ops::Range;

use model::{Catalog, Dictionaries};
use spelling::{Names, unknown_words};

/// Wrong words, and what may have been meant.
const TYPOS: [(&str, &[&str]); 8] = [
    ("bouy", &["buoy", "boy", "bout", "body", "busy"]),
    ("bouys", &["buoys", "boys", "bouts"]),
    ("calibartion", &["calibration"]),
    ("definately", &["definitely", "definitively"]),
    ("recieve", &["receive", "relieve", "reverie"]),
    ("shoalbot", &["shoal bot", "shallot"]),
    ("teh", &["the", "tech", "tee", "tea", "eh"]),
    ("xqzzk", &[]),
];

/// The words that were added.
#[derive(Debug, Default)]
pub(crate) struct Typos(HashSet<String>);

impl Typos {
    pub fn find(&self, text: &str, catalog: &Catalog) -> Vec<Range<usize>> {
        let names = Names::of(catalog);
        unknown_words(text, |word| {
            corrections(word).is_none() || self.0.contains(&word.to_lowercase()) || names.has(word)
        })
    }

    pub fn learn(&mut self, word: &str) {
        self.0.insert(word.to_lowercase());
    }
}

/// `None` if the word is right.
pub(crate) fn corrections(word: &str) -> Option<Vec<String>> {
    let small = word.to_lowercase();
    let (_, corrections) = TYPOS.iter().find(|(typo, _)| *typo == small)?;
    let is_capital = word.starts_with(char::is_uppercase);
    let as_written = |correction: &&str| match correction.split_at_checked(1) {
        Some((first, rest)) if is_capital => first.to_uppercase() + rest,
        _ => (*correction).to_owned(),
    };
    Some(corrections.iter().map(as_written).collect())
}

pub(crate) fn dictionaries() -> Dictionaries {
    Dictionaries { in_use: vec!["en_US".to_owned()], missing: Vec::new() }
}
