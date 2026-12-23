//! Which parts of a text are wrong and which still have to be checked, while the text changes.
//!
//! Everything is counted in characters. There is no GTK in here.

use std::ops::Range;

type Place = Range<i32>;

#[derive(Debug, Default)]
pub(super) struct Marks {
    /// Wrong words, in order.
    wrong: Vec<Place>,
    /// What changed since it was checked, in order and apart from each other.
    dirty: Vec<Place>,
    /// What is being checked, and whether it is still the same text.
    asked: Option<(Place, bool)>,
    /// The word whose menu is open.
    held: Option<Place>,
}

/// Where a place is after a change next to it. `None` if the change touches it.
fn moved(place: &Place, at: i32, removed: i32, added: i32) -> Option<Place> {
    if place.end < at {
        Some(place.clone())
    } else if place.start > at + removed {
        Some(place.start - removed + added..place.end - removed + added)
    } else {
        None
    }
}

fn touch(a: &Place, b: &Place) -> bool {
    a.start <= b.end && b.start <= a.end
}

impl Marks {
    pub fn wrong(&self) -> &[Place] {
        &self.wrong
    }

    /// The wrong word that has a cursor in it, or at one of its ends.
    pub fn at(&self, cursor: i32) -> Option<Place> {
        self.wrong.iter().find(|word| word.start <= cursor && cursor <= word.end).cloned()
    }

    /// `text` was put in at a place where `removed` characters were.
    pub fn change(&mut self, at: i32, removed: i32, text: &str) {
        let added = i32::try_from(text.chars().count()).unwrap_or(i32::MAX);
        let goes_on = text.chars().all(char::is_alphanumeric);
        let wrong = std::mem::take(&mut self.wrong).into_iter();
        self.wrong = wrong
            .filter_map(|word| match moved(&word, at, removed, added) {
                Some(word) => Some(word),
                // Still marked until it is checked again, or it would flicker.
                None if word.end == at => Some(word.start..at + if goes_on { added } else { 0 }),
                None if word.start == at + removed => {
                    let end = word.end - removed + added;
                    Some(if goes_on { at..end } else { at + added..end })
                }
                None => None,
            })
            .collect();
        for place in &mut self.dirty {
            let after = |edge: i32| edge - removed + added;
            place.start = if place.start <= at { place.start } else { after(place.start).max(at) };
            place.end = if place.end <= at { place.end } else { after(place.end).max(at + added) };
        }
        if let Some((place, is_same)) = &mut self.asked {
            match moved(place, at, removed, added) {
                Some(new) => *place = new,
                None => {
                    let end = (place.end - removed + added).max(at + added);
                    *place = place.start.min(at)..end;
                    *is_same = false;
                }
            }
        }
        self.held = self.held.take().and_then(|word| moved(&word, at, removed, added));
        self.look_again(at..at + added);
    }

    /// Another text took the place of the whole.
    pub fn replace(&mut self, old: &str, new: &str) {
        if let Some((at, removed, added)) = difference(old, new) {
            self.change(at, removed, added);
        }
    }

    pub fn look_again(&mut self, place: Place) {
        let (touching, mut apart): (Vec<_>, Vec<_>) =
            std::mem::take(&mut self.dirty).into_iter().partition(|other| touch(other, &place));
        let start = touching.iter().map(|other| other.start).min().unwrap_or(place.start);
        let end = touching.iter().map(|other| other.end).max().unwrap_or(place.end);
        apart.push(start.min(place.start)..end.max(place.end));
        apart.sort_by_key(|place| place.start);
        self.dirty = apart;
    }

    /// The next part to check, `limit` characters at most. Say with [`Self::ask`] what of it is
    /// really looked at.
    pub fn next(&self, limit: i32) -> Option<Place> {
        let first = self.dirty.first().filter(|_| self.asked.is_none())?;
        Some(first.start..first.end.min(first.start.saturating_add(limit)))
    }

    pub fn ask(&mut self, place: Place) {
        let dirty = std::mem::take(&mut self.dirty).into_iter();
        self.dirty = dirty
            .flat_map(|other| {
                if place.start <= other.start && other.end <= place.end {
                    return [None, None];
                }
                if !touch(&other, &place) {
                    return [Some(other), None];
                }
                let before = other.start..place.start;
                let behind = place.end..other.end;
                [before, behind].map(|rest| Some(rest).filter(|rest| rest.start < rest.end))
            })
            .flatten()
            .collect();
        self.asked = Some((place, true));
    }

    /// Takes the wrong words, counted from the start of what was asked. Whether the marks changed.
    pub fn answer(&mut self, words: &[Place]) -> bool {
        let Some((place, is_same)) = self.asked.take() else { return false };
        if !is_same {
            self.look_again(place);
            return false;
        }
        let is_outside = |word: &Place| word.end <= place.start || word.start >= place.end;
        let mut wrong: Vec<_> =
            self.wrong.iter().filter(|word| is_outside(word)).cloned().collect();
        wrong.extend(words.iter().map(|word| word.start + place.start..word.end + place.start));
        wrong.sort_by_key(|word| word.start);
        let is_new = wrong != self.wrong;
        self.wrong = wrong;
        is_new
    }

    pub fn is_asking(&self) -> bool {
        self.asked.is_some()
    }

    /// Forgets all marks. Whether there were any. An answer on its way will not count.
    pub fn clear(&mut self) -> bool {
        self.dirty.clear();
        if let Some((_, is_same)) = &mut self.asked {
            *is_same = false;
        }
        !std::mem::take(&mut self.wrong).is_empty()
    }

    /// Follows this word until its menu has closed.
    pub fn hold(&mut self, word: Place) {
        self.held = Some(word);
    }

    /// Where the word is now, if nobody changed it.
    pub fn held(&self) -> Option<Place> {
        self.held.clone()
    }
}

/// What is between the same start and the same end of two texts: where it is, how long it was,
/// and what it is now.
pub(super) fn difference<'a>(old: &str, new: &'a str) -> Option<(i32, i32, &'a str)> {
    let same = |(a, b): &(char, char)| a == b;
    let start = old.chars().zip(new.chars()).take_while(same).count();
    let (old, new) = (after(old, start), after(new, start));
    let end = old.chars().rev().zip(new.chars().rev()).take_while(same).count();
    let removed = old.chars().count() - end;
    let added = &new[..new.len() - after(new, new.chars().count() - end).len()];
    let count = |count: usize| i32::try_from(count).unwrap_or(i32::MAX);
    (removed > 0 || !added.is_empty()).then(|| (count(start), count(removed), added))
}

/// The text without its first characters.
fn after(text: &str, count: usize) -> &str {
    text.char_indices().nth(count).map_or("", |(at, _)| &text[at..])
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A text with its marks. What has an `x` in it is wrong.
    #[derive(Default)]
    struct Text {
        text: String,
        marks: Marks,
    }

    impl Text {
        fn new(text: &str) -> Self {
            let mut this = Self::default();
            this.change(0, 0, text);
            this.check();
            this
        }

        fn change(&mut self, at: usize, removed: usize, text: &str) {
            let end = after(&self.text, at + removed).to_owned();
            let start = self.text.len() - after(&self.text, at).len();
            self.text.truncate(start);
            self.text.push_str(text);
            self.text.push_str(&end);
            self.marks.change(at as i32, removed as i32, text);
        }

        fn part(&self, place: &Place) -> String {
            let count = (place.end - place.start) as usize;
            self.text.chars().skip(place.start as usize).take(count).collect()
        }

        /// Asks for the next part, widened to whole words as a field does.
        fn ask(&mut self, limit: i32) -> Option<Vec<Place>> {
            let mut place = self.marks.next(limit)?;
            let chars: Vec<_> = self.text.chars().collect();
            while place.start > 0 && chars[place.start as usize - 1] != ' ' {
                place.start -= 1;
            }
            while (place.end as usize) < chars.len() && chars[place.end as usize] != ' ' {
                place.end += 1;
            }
            let part = self.part(&place);
            self.marks.ask(place);
            let mut at = 0;
            let words = part.split(' ').map(|word| {
                let start = at;
                at += word.chars().count() as i32 + 1;
                (word.contains('x'), start..at - 1)
            });
            Some(words.filter(|(wrong, _)| *wrong).map(|(_, place)| place).collect())
        }

        fn check(&mut self) {
            while let Some(words) = self.ask(4) {
                self.marks.answer(&words);
            }
        }

        fn wrong(&self) -> Vec<String> {
            self.marks.wrong().iter().map(|place| self.part(place)).collect()
        }
    }

    #[test]
    fn marks_go_with_their_words() {
        let mut text = Text::new("größe exe is box");
        assert_eq!(text.wrong(), ["exe", "box"]);
        text.change(0, 5, "a");
        assert_eq!(text.wrong(), ["exe", "box"]);
        text.change(5, 0, " so");
        assert_eq!(text.text, "a exe so is box");
        assert_eq!(text.wrong(), ["exe", "box"], "a space behind it changes nothing");
        text.change(5, 0, "s");
        assert_eq!(text.wrong(), ["exes", "box"], "the word goes on");
        text.change(3, 1, "");
        assert_eq!(text.wrong(), ["box"]);
        text.check();
        assert_eq!(text.wrong(), ["box"]);
    }

    #[test]
    fn a_late_answer_marks_no_wrong_place() {
        let mut text = Text::new("one two");
        text.change(7, 0, " box");
        let answer = text.ask(100).unwrap();
        text.change(0, 0, "far more ");
        assert!(text.marks.answer(&answer), "it moved, but is the same");
        assert_eq!(text.wrong(), ["box"]);

        text.change(16, 0, " xyz exe");
        let answer = text.ask(100).unwrap();
        text.change(18, 2, "");
        text.marks.answer(&answer);
        assert!(text.wrong().iter().all(|word| word != "xe"), "{:?}", text.wrong());
        text.check();
        assert_eq!(text.marks.wrong(), Text::new(&text.text).marks.wrong(), "{}", text.text);
    }

    #[test]
    fn another_text_keeps_the_marks_of_what_is_the_same() {
        let mut text = Text::new("fix the box and exes");
        let new = "fix the small box and exes";
        text.marks.replace(&text.text.clone(), new);
        text.text = new.to_owned();
        assert_eq!(text.wrong(), ["fix", "box", "exes"]);
        assert!(text.marks.next(100).is_some_and(|place| place.end - place.start < 8));
        text.check();
        text.marks.replace(new, new);
        assert_eq!(text.marks.next(100), None);
        text.marks.replace(new, "");
        assert_eq!(text.marks.wrong(), []);
    }

    #[test]
    fn a_held_word_is_let_go_when_it_changes() {
        let mut text = Text::new("the box");
        text.marks.hold(4..7);
        text.change(0, 3, "a");
        assert_eq!(text.marks.held(), Some(2..5));
        text.change(3, 1, "");
        assert_eq!(text.marks.held(), None);
    }

    /// Many small random changes, with answers that come late, end up like a check from scratch.
    #[test]
    fn in_the_end_everything_is_right() {
        let mut state = 7_u64;
        let mut random = |below: usize| {
            state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888);
            (state >> 33) as usize % below
        };
        let mut text = Text::new("a box of äxes and ox");
        let mut answer: Option<Vec<Place>> = None;
        for round in 0..4000 {
            let length = text.text.chars().count();
            let at = random(length + 1);
            let removed = random(4).min(length - at);
            let new = ["", " ", "x", "a", "ö x", " xa ", "b"][random(7)];
            text.change(at, removed, new);
            match answer.take() {
                Some(words) => {
                    text.marks.answer(&words);
                }
                None => answer = text.ask(1 + random(20) as i32),
            }
            if round % 10 == 9 {
                if let Some(words) = answer.take() {
                    text.marks.answer(&words);
                }
                text.check();
                let whole = Text::new(&text.text);
                assert_eq!(text.marks.wrong(), whole.marks.wrong(), "{:?}", text.text);
            }
        }
    }
}
