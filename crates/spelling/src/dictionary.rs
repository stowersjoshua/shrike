//! A Hunspell dictionary: two files, often not in UTF-8.

use std::collections::HashSet;
use std::fmt;
use std::path::Path;

use encoding_rs::Encoding;

pub(crate) struct Dictionary {
    pub tag: String,
    words: spellbook::Dictionary,
    /// The letters of its words. It knows nothing about words in another script.
    letters: HashSet<char>,
}

impl fmt::Debug for Dictionary {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Dictionary").field("tag", &self.tag).finish_non_exhaustive()
    }
}

impl Dictionary {
    /// Takes a tenth of a second or so. The error is for the user.
    pub fn load(folder: &Path, tag: &str) -> Result<Self, String> {
        let read = |ending: &str| {
            let path = folder.join(format!("{tag}.{ending}"));
            std::fs::read(&path).map_err(|error| format!("{}: {error}", path.display()))
        };
        let (rules, words) = (read("aff")?, read("dic")?);
        let encoding = encoding(&rules)?;
        // One bad character is no reason to do without the rest.
        let (rules, words) = (encoding.decode(&rules).0, encoding.decode(&words).0);
        let letters = words
            .lines()
            .filter_map(|line| line.split(['/', '\t']).next())
            .flat_map(str::chars)
            .filter(|c| c.is_alphabetic())
            .collect();
        let words =
            spellbook::Dictionary::new(&rules, &words).map_err(|error| error.to_string())?;
        Ok(Self { tag: tag.to_owned(), words, letters })
    }

    /// Whether the word is in a script that the dictionary has.
    pub fn can_judge(&self, word: &str) -> bool {
        word.chars().any(|c| self.letters.contains(&c))
    }

    pub fn has(&self, word: &str) -> bool {
        self.words.check(word)
    }

    pub fn suggest(&self, word: &str) -> Vec<String> {
        let mut found = Vec::new();
        self.words.suggest(word, &mut found);
        found
    }
}

/// What the line `SET` says. Without one it is Latin-1, as in Hunspell.
fn encoding(rules: &[u8]) -> Result<&'static Encoding, String> {
    let rules = rules.strip_prefix(b"\xef\xbb\xbf").unwrap_or(rules);
    let name = rules.split(|byte| *byte == b'\n').find_map(|line| {
        let mut words = std::str::from_utf8(line).ok()?.split_whitespace();
        (words.next() == Some("SET")).then(|| words.next().unwrap_or_default().to_owned())
    });
    let name = name.unwrap_or_else(|| "ISO8859-1".to_owned());
    // Hunspell's own names for what everybody else calls differently.
    let usual = match name.as_str() {
        "TIS620" | "TIS620-2533" => "tis-620",
        other => other.strip_prefix("microsoft-cp").map_or(other, |_| &other["microsoft-".len()..]),
    };
    Encoding::for_label(usual.as_bytes()).ok_or(format!("its encoding {name} is not known"))
}

#[cfg(test)]
mod tests {
    use super::encoding;

    #[test]
    fn the_encodings_of_hunspell_are_known() {
        let name = |rules: &str| encoding(rules.as_bytes()).map(encoding_rs::Encoding::name);
        assert_eq!(name("# a comment\nSET UTF-8\r\nTRY abc"), Ok("UTF-8"));
        assert_eq!(name("\u{feff}SET ISO8859-2\n"), Ok("ISO-8859-2"));
        assert_eq!(name("SET ISO8859-1"), Ok("windows-1252"), "which has all of it");
        assert_eq!(name("SET ISO8859-15"), Ok("ISO-8859-15"));
        assert_eq!(name("SET KOI8-U"), Ok("KOI8-U"));
        assert_eq!(name("SET microsoft-cp1251"), Ok("windows-1251"));
        assert_eq!(name("SET TIS620-2533"), Ok("windows-874"));
        assert_eq!(name("TRY abc"), Ok("windows-1252"));
        assert!(name("SET ISCII-DEVANAGARI").unwrap_err().contains("ISCII-DEVANAGARI"));
    }
}
