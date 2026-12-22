//! Ranking titles in the palette.
#![expect(non_snake_case, reason = "capability tests are named cap_<capability>__<criterion>")]

use model::search::{Candidate, Pattern, rank};
use proptest::prelude::*;

fn found<'a>(text: &str, titles: &[&'a str]) -> Vec<&'a str> {
    let candidates = titles.iter().map(|title| Candidate { title, recent: None });
    rank(text, candidates, 10).into_iter().map(|i| titles[i]).collect()
}

#[test]
fn better_matches_come_first() {
    let titles =
        ["Resonar", "Old sonar", "Sonar driver port", "Sonar", "Son of a radio", "Hull", "SONAR 2"];
    assert_eq!(
        found("sonar", &titles),
        ["Sonar", "SONAR 2", "Sonar driver port", "Old sonar", "Resonar", "Son of a radio"]
    );
    assert_eq!(found("port son", &titles), ["Sonar driver port"]);
    assert_eq!(found("hdr", &["Hydra", "Harbor Drone", "Hard"]), ["Harbor Drone"]);
    assert_eq!(found("elan", &["Villa Élan"]), ["Villa Élan"]);
}

#[test]
fn cap_navigation__palette_shows_recent_items_first() {
    let titles = ["Hull", "Hull paint", "Old hull", "Harbor hull", "Keel"];
    let recent = [None, Some(1), Some(0), None, Some(2)];
    let run = |text: &str, limit| {
        let all = titles.iter().zip(recent);
        let ranked = rank(text, all.map(|(title, recent)| Candidate { title, recent }), limit);
        ranked.into_iter().map(|i| titles[i]).collect::<Vec<_>>()
    };
    // What was typed in full wins, so that Enter opens it.
    assert_eq!(run("hull", 9), ["Hull", "Old hull", "Hull paint", "Harbor hull"]);
    assert_eq!(run("", 9), ["Old hull", "Hull paint", "Keel", "Hull", "Harbor hull"]);
    assert_eq!(run("hull", 2), ["Hull", "Old hull"]);
    assert!(run("hull", 0).is_empty());
}

#[test]
fn spans_mark_what_matched() {
    let marked = |text: &str, title: &str| -> Vec<String> {
        Pattern::new(text).spans(title).into_iter().map(|span| title[span].to_owned()).collect()
    };
    assert_eq!(marked("elan son", "Villa Élan: sonar"), ["Élan", "son"]);
    assert_eq!(marked("hdr", "Harbor Drone"), ["H", "Dr"]);
    assert_eq!(marked("son sonar", "Sonar"), ["Sonar"]);
    assert!(marked("keel", "Sonar").is_empty());
    assert!(marked("", "Sonar").is_empty());
}

proptest! {
    #[test]
    fn spans_agree_with_matching(text in "[abÉé ]{0,6}", title in "[abÉé -]{0,14}") {
        let mut pattern = Pattern::new(&text);
        let spans = pattern.spans(&title);
        prop_assert!(spans.iter().all(|span| title.get(span.clone()).is_some_and(|t| !t.is_empty())));
        prop_assert!(spans.is_sorted_by(|a, b| a.end < b.start));
        prop_assert_eq!(!spans.is_empty(), !pattern.is_empty() && pattern.find(&title).is_some());
    }

    #[test]
    fn no_text_panics(text in "\\PC{0,20}", title in "\\PC{0,40}") {
        let mut pattern = Pattern::new(&text);
        pattern.find(&title);
        pattern.spans(&title);
    }

    #[test]
    fn a_limit_cuts_the_same_list_short(
        titles in prop::collection::vec("[ab ]{0,6}", 0..30),
        limit in 0_usize..30,
    ) {
        let all = || titles.iter().map(|title| Candidate { title, recent: None });
        let mut whole = rank("a", all(), usize::MAX);
        whole.truncate(limit);
        prop_assert_eq!(rank("a", all(), limit), whole);
    }
}
