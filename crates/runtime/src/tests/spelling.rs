//! Dictionaries by way of the backend. What counts as wrong is tested in `spelling`.
#![expect(non_snake_case, reason = "capability tests are named cap_<capability>__<criterion>")]

use std::fs;

use model::{Backend, BackendError};

use super::{Bench, wait};

const RULES: &str = "SET UTF-8\nREP 1\nREP ie ei\n";

fn install(bench: &Bench) {
    let folder = bench.dir.path().join("hunspell");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("en_US.aff"), RULES).unwrap();
    fs::write(folder.join("en_US.dic"), "3\nwe\nreceive\nit\n").unwrap();
}

#[test]
fn cap_spelling__learned_words_survive_a_restart() {
    let bench = Bench::new();
    install(&bench);
    let (accounts, backend) = bench.start();
    let text = "We recieve it weirdly";
    let wrong = || wait(backend.misspelled(text.to_owned())).unwrap();
    assert_eq!(wrong(), [3..10, 14..21]);
    assert_eq!(wait(backend.corrections("recieve".to_owned())).unwrap()[0], "receive");
    wait(backend.learn_word("weirdly".to_owned())).unwrap();
    assert_eq!(wrong().len(), 1);
    let list = bench.dir.path().join("enchant/en_US.dic");
    assert_eq!(fs::read_to_string(list).unwrap(), "weirdly\n");
    drop(backend);
    wait(accounts.close()).unwrap();

    let (_accounts, backend) = bench.start();
    assert_eq!(wait(backend.misspelled(text.to_owned())).unwrap().len(), 1);
}

#[test]
fn cap_spelling__quiet_without_a_dictionary() {
    let bench = Bench::new();
    let (_accounts, backend) = bench.start();
    assert_eq!(wait(backend.misspelled("We recieve it".to_owned())).unwrap().len(), 0);
    let state = wait(backend.dictionaries()).unwrap();
    assert_eq!(state.missing[0].package.as_deref(), Some("hunspell-en-US"));
    let refused = wait(backend.learn_word("weirdly".to_owned()));
    assert!(matches!(refused, Err(BackendError::Storage(_))), "{refused:?}");
    install(&bench);
    assert_eq!(wait(backend.dictionaries()).unwrap().in_use, ["en_US"]);
    assert_eq!(wait(backend.misspelled("We recieve it".to_owned())).unwrap().len(), 1);
}
