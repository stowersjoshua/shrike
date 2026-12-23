//! Finds wrong words with the Hunspell dictionaries of the system, suggests others, and learns
//! new ones. The decision is in
//! `docs/adr/2026-12-23-spelling-uses-the-dictionaries-of-the-system.md`.
//!
//! [`Speller`] does the work. It reads files and takes its time, so it is not for the main thread.
//! It touches only the places that it is given. [`unknown_words`] and [`Names`] say which words
//! count, for backends with a list of their own.

mod dictionary;
mod language;
mod learned;
mod words;

use std::cell::OnceCell;
use std::io;
use std::ops::Range;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use model::{Catalog, Dictionaries, NoDictionary};

use dictionary::Dictionary;
use learned::Learned;

pub use language::languages;
pub use words::{Names, unknown_words};

/// How many corrections are worth reading.
const CORRECTIONS: usize = 5;
const LONGEST: usize = 60;

/// Where to look, and for what.
#[derive(Clone, Debug, Default)]
pub struct Places {
    /// Folders with `<language>.aff` and `<language>.dic`. The first that has a language counts.
    pub dictionaries: Vec<PathBuf>,
    /// The folder with the words that the user has added, as `<language>.dic`.
    pub learned: PathBuf,
    /// Such as "en_US", the preferred one first. See [`languages`].
    pub languages: Vec<String>,
}

/// Checks words. Dictionaries are loaded when they are needed for the first time.
#[derive(Debug)]
pub struct Speller {
    places: Places,
    loaded: Mutex<Option<Arc<Loaded>>>,
}

#[derive(Debug, Default)]
struct Loaded {
    dictionaries: Vec<Dictionary>,
    missing: Vec<NoDictionary>,
    /// One list for each dictionary.
    learned: Mutex<Vec<Learned>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Speller {
    /// Reads nothing yet.
    pub fn new(places: Places) -> Self {
        Self { places, loaded: Mutex::default() }
    }

    /// Whoever comes while they are being loaded waits for them.
    fn loaded(&self) -> Arc<Loaded> {
        lock(&self.loaded).get_or_insert_with(|| Arc::new(Loaded::new(&self.places))).clone()
    }

    /// Looks again for those that were missing.
    pub fn dictionaries(&self) -> Dictionaries {
        let mut loaded = self.loaded();
        let is_there = |missing: &NoDictionary| {
            language::find(&missing.language, &self.places.dictionaries).is_some()
        };
        if loaded.missing.iter().any(is_there) {
            let new = Arc::new(Loaded::new(&self.places));
            lock(&self.loaded).replace(new.clone());
            loaded = new;
        }
        Dictionaries {
            in_use: loaded.dictionaries.iter().map(|one| one.tag.clone()).collect(),
            missing: loaded.missing.clone(),
        }
    }

    /// Where the wrong words are, as bytes of the text. Names of people in the catalog are right.
    pub fn misspelled(&self, text: &str, catalog: &Catalog) -> Vec<Range<usize>> {
        let loaded = self.loaded();
        if loaded.dictionaries.is_empty() {
            return Vec::new();
        }
        let mut learned = lock(&loaded.learned);
        learned.iter_mut().for_each(Learned::refresh);
        // Most texts need none.
        let names = OnceCell::new();
        unknown_words(text, |word| {
            let mut judges = loaded.dictionaries.iter().filter(|one| one.can_judge(word));
            judges.clone().next().is_none()
                || judges.any(|one| one.has(word))
                || learned.iter().any(|list| list.has(word))
                || names.get_or_init(|| Names::of(catalog)).has(word)
        })
    }

    /// What may have been meant, the best first.
    pub fn corrections(&self, word: &str) -> Vec<String> {
        // No word is this long, and looking for similar ones would take seconds.
        if word.chars().nth(LONGEST).is_some() {
            return Vec::new();
        }
        let loaded = self.loaded();
        let plain = words::in_one_form(word);
        let judges = loaded.dictionaries.iter().filter(|one| one.can_judge(&plain));
        let found: Vec<_> = judges.map(|one| one.suggest(&plain)).collect();
        let mut corrections = Vec::new();
        // The best of each language before the second best of any.
        for rank in 0..found.iter().map(Vec::len).max().unwrap_or(0) {
            for correction in found.iter().filter_map(|list| list.get(rank)) {
                let correction = match word.contains('’') {
                    true => correction.replace('\'', "’"),
                    false => correction.clone(),
                };
                if correction != word && !corrections.contains(&correction) {
                    corrections.push(correction);
                }
            }
        }
        corrections.truncate(CORRECTIONS);
        corrections
    }

    /// Adds a word to the list of the preferred language. From then on it is right.
    pub fn learn(&self, word: &str) -> io::Result<()> {
        let loaded = self.loaded();
        // With the word, its possessive is right as well, but not the other way around.
        let word = words::in_one_form(word.trim());
        let word = word.strip_suffix("'s").unwrap_or(&word);
        match lock(&loaded.learned).first_mut() {
            Some(list) => list.add(word),
            None => Err(io::Error::new(io::ErrorKind::NotFound, "there is no dictionary")),
        }
    }
}

impl Loaded {
    fn new(places: &Places) -> Self {
        let mut this = Self::default();
        let mut learned: Vec<Learned> = Vec::new();
        for language in &places.languages {
            if this.dictionaries.iter().any(|one| language::is_covered(language, &one.tag)) {
                continue;
            }
            let found = language::find(language, &places.dictionaries);
            let problem = match found.map(|(tag, folder)| Dictionary::load(&folder, &tag)) {
                Some(Ok(one)) if this.dictionaries.iter().any(|known| known.tag == one.tag) => {
                    continue;
                }
                Some(Ok(one)) => {
                    learned.push(Learned::new(&places.learned, &one.tag));
                    this.dictionaries.push(one);
                    continue;
                }
                Some(Err(problem)) => Some(problem),
                None => None,
            };
            let package = language::package(language);
            this.missing.push(NoDictionary { language: language.clone(), package, problem });
        }
        this.learned = Mutex::new(learned);
        this
    }
}
