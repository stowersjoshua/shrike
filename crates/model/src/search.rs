//! Ranks titles for the command palette and other pickers.
//!
//! Searching descriptions and comments is the backend's job; see [`crate::Backend::search`].

use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::ops::Range;

use crate::text::{fold, fold_into};

/// Something that can be found: a task, a folder, a command.
#[derive(Clone, Copy, Debug)]
pub struct Candidate<'a> {
    pub title: &'a str,
    /// 0 for what was used last, 1 for the one before. `None` if not used recently.
    pub recent: Option<usize>,
}

/// How well a title matches. Smaller is better.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Match {
    kind: MatchKind,
    /// Words that do not begin where a word of the title begins cost more.
    cost: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum MatchKind {
    /// The text is the whole title.
    Whole,
    /// Every word of the text occurs in the title.
    Words,
    /// The letters begin words of the title, like "hdr" for "Harbor Drone".
    Initials,
}

/// Text to look for, prepared for many titles. Case and accents do not matter.
#[derive(Debug)]
pub struct Pattern {
    whole: String,
    words: Vec<String>,
    /// All words without spaces, for [`MatchKind::Initials`].
    letters: Vec<u8>,
    scratch: String,
}

/// The best `limit` candidates, best first, as positions in the order given.
///
/// An exact title is always first. Then come recent items, latest first, then the rest by how
/// well they match. Titles that match only by initials follow all others. Without a text, recent
/// items come first and the others keep their order.
pub fn rank<'a>(
    text: &str,
    candidates: impl IntoIterator<Item = Candidate<'a>>,
    limit: usize,
) -> Vec<usize> {
    let mut pattern = Pattern::new(text);
    // Holds the best ones found so far, with the worst of them on top.
    let mut best = BinaryHeap::with_capacity(limit.min(1_000) + 1);
    for (index, candidate) in candidates.into_iter().enumerate() {
        let Some(found) = pattern.find(candidate.title) else { continue };
        let recent = candidate.recent.unwrap_or(usize::MAX);
        let length = if pattern.is_empty() { 0 } else { candidate.title.len() };
        best.push((found.kind, recent, found.cost, length, index));
        if best.len() > limit {
            best.pop();
        }
    }
    best.into_sorted_vec().into_iter().map(|(.., index)| index).collect()
}

impl Pattern {
    pub fn new(text: &str) -> Self {
        let words: Vec<String> = text.split_whitespace().map(fold).collect();
        Self {
            whole: words.join(" "),
            letters: words.concat().into_bytes(),
            words,
            scratch: String::new(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.words.is_empty()
    }

    /// `None` if the title does not match. An empty pattern matches everything equally.
    pub fn find(&mut self, title: &str) -> Option<Match> {
        fold_into(title, &mut self.scratch);
        let title = self.scratch.as_str();
        if !self.is_empty() && title.trim() == self.whole {
            return Some(Match { kind: MatchKind::Whole, cost: 0 });
        }
        let mut cost = 0;
        for word in &self.words {
            match place(word, title) {
                Some(0) => {}
                Some(at) if starts_word(title, at) => cost += 1,
                Some(_) => cost += 4,
                None => {
                    let found = initials(&self.letters, title).is_some();
                    return found.then_some(Match { kind: MatchKind::Initials, cost: 0 });
                }
            }
        }
        Some(Match { kind: MatchKind::Words, cost })
    }

    /// The parts of the title to emphasise, in order and without overlaps.
    pub fn spans(&self, title: &str) -> Vec<Range<usize>> {
        // Folding changes lengths, so remember where every folded byte came from.
        let mut folded = String::new();
        let mut origin: Vec<Range<usize>> = Vec::new();
        for (at, char) in title.char_indices() {
            folded.push_str(&fold(char.encode_utf8(&mut [0; 4])));
            origin.resize(folded.len(), at..at + char.len_utf8());
        }
        let places: Option<Vec<Range<usize>>> = self
            .words
            .iter()
            .map(|word| place(word, &folded).map(|at| at..at + word.len()))
            .collect();
        let mut spans: Vec<Range<usize>> = places
            .or_else(|| initials(&self.letters, &folded))
            .unwrap_or_default()
            .into_iter()
            .filter(|span| !span.is_empty())
            .map(|span| origin[span.start].start..origin[span.end - 1].end)
            .collect();
        spans.sort_unstable_by_key(|span| (span.start, Reverse(span.end)));
        spans.dedup_by(|next, last| {
            let touches = next.start <= last.end;
            if touches {
                last.end = last.end.max(next.end);
            }
            touches
        });
        spans
    }
}

/// Where a word occurs, preferably at the start of a word of the title.
fn place(word: &str, title: &str) -> Option<usize> {
    let mut places = title.match_indices(word).map(|(at, _)| at);
    let first = places.next()?;
    if starts_word(title, first) {
        return Some(first);
    }
    places.find(|at| starts_word(title, *at)).or(Some(first))
}

fn starts_word(title: &str, at: usize) -> bool {
    title[..at].chars().next_back().is_none_or(|before| !before.is_alphanumeric())
}

/// Splits the letters into beginnings of words of the title, in order, and returns those parts.
/// "hdr" fits "Harbor Drone" as "h" and "dr".
fn initials(letters: &[u8], title: &str) -> Option<Vec<Range<usize>>> {
    // One letter is found by the plain search, and each needs a bit below.
    if !(2..64).contains(&letters.len()) {
        return None;
    }
    let words = title.split(|c: char| !c.is_alphanumeric()).filter(|word| !word.is_empty());
    // Bit n is set if the first n letters fit into the words so far.
    let mut reached = 1_u64;
    let mut steps: Vec<(u64, &str)> = Vec::new();
    for word in words {
        let before = reached;
        for from in (0..letters.len()).filter(|from| before >> from & 1 == 1) {
            for length in 1..=common(&letters[from..], word) {
                reached |= 1 << (from + length);
            }
        }
        if reached != before {
            steps.push((before, word));
        }
        if reached >> letters.len() & 1 == 1 {
            break;
        }
    }
    if reached >> letters.len() & 1 == 0 {
        return None;
    }
    // Walk back through the words to see which of them were needed.
    let mut end = letters.len();
    let mut spans = Vec::new();
    for (before, word) in steps.into_iter().rev() {
        if before >> end & 1 == 1 {
            continue;
        }
        let from = (0..end).find(|from| {
            before >> from & 1 == 1 && common(&letters[*from..], word) >= end - from
        })?;
        let start = word.as_ptr().addr() - title.as_ptr().addr();
        spans.push(start..start + end - from);
        end = from;
    }
    spans.reverse();
    Some(spans)
}

/// How many bytes both begin with, counting whole characters only.
fn common(letters: &[u8], word: &str) -> usize {
    let same = letters.iter().zip(word.as_bytes()).take_while(|(a, b)| a == b).count();
    (0..=same).rev().find(|at| word.is_char_boundary(*at)).unwrap_or(0)
}
