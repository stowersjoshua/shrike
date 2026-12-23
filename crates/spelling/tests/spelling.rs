//! Small dictionaries of its own, in folders of its own. Speed, with a real one:
//! `HUNSPELL=<folder with en_US.aff and en_US.dic> ./dev/run cargo nextest run --release
//! -p spelling --run-ignored only --no-capture`.

#![expect(non_snake_case, reason = "capability tests are named cap_<capability>__<criterion>")]
#![expect(clippy::unwrap_used, reason = "a helper that fails is a failed test")]

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use model::{Catalog, Contact, ContactId};
use spelling::{Places, Speller};
use tempfile::TempDir;

const ENGLISH: &str = "SET UTF-8\nTRY esianrtolcdugmphbyfvkwz\nREP 1\nREP ie ei\n\
                       SFX S Y 1\nSFX S 0 s [^s]\n";

struct Home(TempDir);

impl Home {
    fn new() -> Self {
        let home = Self(TempDir::new().unwrap());
        fs::create_dir(home.folder()).unwrap();
        home
    }

    fn english() -> Self {
        let home = Self::new();
        home.dictionary("en_US", ENGLISH.as_bytes(), &["the", "buoy/S", "receive/S", "is", "Mara"]);
        home
    }

    fn folder(&self) -> PathBuf {
        self.0.path().join("hunspell")
    }

    fn dictionary(&self, tag: &str, rules: &[u8], words: &[&str]) {
        let words = format!("{}\n{}\n", words.len(), words.join("\n"));
        self.dictionary_in_bytes(tag, rules, words.as_bytes());
    }

    fn dictionary_in_bytes(&self, tag: &str, rules: &[u8], words: &[u8]) {
        fs::write(self.folder().join(format!("{tag}.aff")), rules).unwrap();
        fs::write(self.folder().join(format!("{tag}.dic")), words).unwrap();
    }

    /// Its folder does not exist yet.
    fn list(&self, tag: &str) -> PathBuf {
        self.0.path().join("config/enchant").join(format!("{tag}.dic"))
    }

    fn speller(&self, languages: &[&str]) -> Speller {
        Speller::new(Places {
            dictionaries: vec![self.0.path().join("none"), self.folder()],
            learned: self.0.path().join("config/enchant"),
            languages: languages.iter().map(|language| (*language).to_owned()).collect(),
        })
    }
}

fn wrong<'a>(speller: &Speller, text: &'a str) -> Vec<&'a str> {
    let found = speller.misspelled(text, &Catalog::default());
    found.into_iter().map(|range| &text[range]).collect()
}

const NOTHING: [&str; 0] = [];

#[test]
fn cap_spelling__marked_are_words_that_no_dictionary_has() {
    let home = Home::english();
    let speller = home.speller(&["en_US"]);
    assert_eq!(wrong(&speller, "The buoys recieve the bouy."), ["recieve", "bouy"]);
    assert_eq!(wrong(&speller, "THE BOUY at https://bouy.example is B2"), ["at"]);
    assert_eq!(wrong(&speller, "Буй the 浮標"), NOTHING, "it cannot judge another script");
}

#[test]
fn cap_spelling__marked_are_no_names_of_colleagues() {
    let home = Home::english();
    let speller = home.speller(&["en_US"]);
    let mut catalog = Catalog::default();
    for (id, name, is_group) in [(1, "Ngozi van Houten-Brandt", false), (2, "Dekk crew", true)] {
        let contact = Contact {
            id: ContactId(id),
            name: name.to_owned(),
            initials: String::new(),
            mention_key: String::new(),
            active: true,
            is_group,
        };
        catalog.contacts.insert(contact.id, contact);
    }
    let text = "Ngozi is Houten's ngozi, Brandt, Houten-Brandt, Dekk";
    let found = speller.misspelled(text, &catalog);
    assert_eq!(found.into_iter().map(|range| &text[range]).collect::<Vec<_>>(), ["Dekk"]);
}

#[test]
fn cap_spelling__marked_is_what_all_languages_call_wrong() {
    let home = Home::english();
    // "Größe" and "für" in Latin-1, with the ending in a rule.
    let words = b"2\nGr\xf6\xdfe/N\nf\xfcr\n";
    home.dictionary_in_bytes("de_DE", b"SET ISO8859-1\nSFX N Y 1\nSFX N 0 n e\n", words);
    let speller = home.speller(&["de_AT", "en", "en_US"]);
    assert_eq!(speller.dictionaries().in_use, ["de_DE", "en_US"], "the nearest there is");
    assert_eq!(wrong(&speller, "Größen für the buoy, fürr"), ["fürr"]);
}

#[test]
fn cap_spelling__corrected_with_a_handful_of_words() {
    let home = Home::english();
    let speller = home.speller(&["en_US"]);
    assert_eq!(speller.corrections("recieve").first().map(String::as_str), Some("receive"));
    assert_eq!(speller.corrections("Bouy").first().map(String::as_str), Some("Buoy"));
    assert!(speller.corrections("xqzzkw").len() <= 5);
    let many: Vec<_> = (b'a'..=b'z').map(|c| format!("h{}t", char::from(c))).collect();
    let many: Vec<_> = many.iter().map(String::as_str).collect();
    home.dictionary("en_US", ENGLISH.as_bytes(), &many);
    assert_eq!(home.speller(&["en_US"]).corrections("hht").len(), 5);
}

#[test]
fn cap_spelling__learned_words_are_right_here_and_after_a_restart() {
    let home = Home::english();
    let speller = home.speller(&["en_US"]);
    assert_eq!(wrong(&speller, "the shoalbot"), ["shoalbot"]);
    speller.learn("shoalbot").unwrap();
    speller.learn("shoalbot").unwrap();
    speller.learn("Tidewater’s").unwrap();
    let text = "Shoalbot is the shoalbot's shoalbot, Tidewater's Tidewater";
    assert_eq!(wrong(&speller, text), NOTHING);
    assert_eq!(wrong(&home.speller(&["en_US"]), text), NOTHING);
    assert_eq!(fs::read_to_string(home.list("en_US")).unwrap(), "shoalbot\nTidewater\n");
    for nonsense in ["", "  ", "#word", "two\nlines"] {
        speller.learn(nonsense).unwrap_err();
    }
    assert_eq!(fs::read_to_string(home.list("en_US")).unwrap(), "shoalbot\nTidewater\n");
}

#[test]
fn cap_spelling__learned_words_are_added_to_the_list_of_other_programs() {
    let home = Home::english();
    let list = home.list("en_US");
    fs::create_dir_all(list.parent().unwrap()).unwrap();
    // As another program may leave it: a mark at the start, a comment, no line end at the end.
    fs::write(&list, "\u{feff}gnomish\n# note\nlast").unwrap();
    let speller = home.speller(&["en_US"]);
    assert_eq!(wrong(&speller, "gnomish note last"), ["note"]);
    speller.learn("shoalbot").unwrap();
    assert_eq!(fs::read_to_string(&list).unwrap(), "\u{feff}gnomish\n# note\nlast\nshoalbot\n");

    // Somebody else adds and removes words in the meantime.
    fs::write(&list, "shoalbot\nelsewhere\n").unwrap();
    assert_eq!(wrong(&speller, "shoalbot elsewhere gnomish"), ["gnomish"]);
    fs::remove_file(&list).unwrap();
    assert_eq!(wrong(&speller, "shoalbot"), ["shoalbot"]);
}

#[test]
fn cap_spelling__learned_words_wait_for_the_lock_of_others() {
    let home = Home::english();
    let list = home.list("en_US");
    fs::create_dir_all(list.parent().unwrap()).unwrap();
    let other = fs::File::create(&list).unwrap();
    other.lock().unwrap();
    let speller = home.speller(&["en_US"]);
    std::thread::scope(|scope| {
        let learning = scope.spawn(|| speller.learn("shoalbot"));
        // Not proof that it waits, but it would fail now and then if it did not.
        std::io::Write::write_all(&mut &other, b"first\n").unwrap();
        assert_eq!(fs::read_to_string(&list).unwrap(), "first\n");
        other.unlock().unwrap();
        learning.join().unwrap().unwrap();
    });
    assert_eq!(fs::read_to_string(&list).unwrap(), "first\nshoalbot\n");
}

#[test]
fn cap_spelling__quiet_without_a_dictionary_until_there_is_one() {
    let home = Home::new();
    let speller = home.speller(&["en_US"]);
    assert_eq!(wrong(&speller, "wrod"), NOTHING);
    assert_eq!(speller.corrections("wrod"), Vec::<String>::new());
    speller.learn("wrod").unwrap_err();
    assert!(!home.list("en_US").exists());
    let state = speller.dictionaries();
    assert_eq!(state.in_use, Vec::<String>::new());
    assert_eq!(state.missing[0].language, "en_US");
    assert_eq!(state.missing[0].package.as_deref(), Some("hunspell-en-US"));

    home.dictionary("en_US", ENGLISH.as_bytes(), &["the", "word"]);
    let state = speller.dictionaries();
    assert_eq!((state.in_use, state.missing), (vec!["en_US".to_owned()], vec![]));
    assert_eq!(wrong(&speller, "the wrod"), ["wrod"]);
}

#[test]
fn cap_spelling__quiet_with_a_dictionary_that_cannot_be_read() {
    let home = Home::new();
    for (rules, why) in [("SET KLINGON\n", "KLINGON"), ("SET UTF-8\nFLAG what\n", "")] {
        home.dictionary("en_US", rules.as_bytes(), &["the"]);
        let speller = home.speller(&["en_US"]);
        assert_eq!(wrong(&speller, "wrod"), NOTHING);
        let missing = speller.dictionaries().missing;
        assert!(missing[0].problem.as_ref().unwrap().contains(why), "{missing:?}");
    }
}

/// Run by hand; see the top.
#[test]
#[ignore = "a measurement"]
fn speed() {
    let folder = std::env::var_os("HUNSPELL").map(PathBuf::from).unwrap();
    let home = TempDir::new().unwrap();
    let speller = Speller::new(Places {
        dictionaries: vec![folder.clone()],
        learned: home.path().to_owned(),
        languages: vec!["en_US".to_owned()],
    });
    let start = Instant::now();
    assert_eq!(speller.dictionaries().in_use, ["en_US"]);
    println!("measured: loading {:?}", start.elapsed());
    let words = words_of(&folder.join("en_US.dic"));
    let mut text = String::new();
    for (at, word) in words.iter().cycle().step_by(7).enumerate() {
        text.push_str(word);
        text.push_str(if at % 40 == 0 { "x qzwrod " } else { " " });
        if text.len() > 200_000 {
            break;
        }
    }
    let start = Instant::now();
    let wrong = speller.misspelled(&text, &Catalog::default()).len();
    println!("measured: checking {} bytes, {wrong} wrong: {:?}", text.len(), start.elapsed());
    for word in ["recieve", "calibartion", "teh", "Accomodate", "definately", "xqzzkwvv"] {
        let start = Instant::now();
        let found = speller.corrections(word);
        println!("measured: {word} -> {found:?}: {:?}", start.elapsed());
    }
}

fn words_of(path: &Path) -> Vec<String> {
    let text = fs::read_to_string(path).unwrap();
    text.lines().skip(1).map(|line| line.split('/').next().unwrap().to_owned()).collect()
}
