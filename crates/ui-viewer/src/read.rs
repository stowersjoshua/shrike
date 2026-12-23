//! Turns texts into something to show. This takes time and runs away from the main thread.
//!
//! The files come from other people, so nothing here trusts them: a text is looked at before it is
//! taken for one. For pictures, see [`ui_kit::read_picture`].

use std::path::Path;

use ui_kit::{LARGEST_TEXT, Picture, PictureTrouble, read_picture};

/// Text is laid out line by line, and the time for one grows with the square of its length: a tenth
/// of a second for this one, more than half a second for 17 000 characters.
const LONGEST_LINE: usize = 5_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum NotShown {
    TooMuchText,
    LongLines,
    Binary,
    Unreadable(String),
    Picture(PictureTrouble),
}

impl NotShown {
    pub(crate) fn text(&self) -> String {
        match self {
            Self::TooMuchText => "This text is too long to be shown here.".to_owned(),
            Self::LongLines => "The lines of this text are too long to be shown here.".to_owned(),
            Self::Binary => "Its name says that it is a text, but its content is not.".to_owned(),
            Self::Unreadable(why) => format!("The file could not be read: {why}."),
            Self::Picture(trouble) => trouble.text(),
        }
    }
}

impl From<std::io::Error> for NotShown {
    fn from(error: std::io::Error) -> Self {
        Self::Unreadable(error.to_string())
    }
}

/// Also for a decoder that gave up in the middle.
pub(crate) const DAMAGED: NotShown = NotShown::Picture(PictureTrouble::Damaged);

pub(crate) fn picture(path: &Path) -> Result<Picture, NotShown> {
    read_picture(path, None).map_err(NotShown::Picture)
}

pub(crate) fn text(path: &Path) -> Result<String, NotShown> {
    if std::fs::metadata(path)?.len() > LARGEST_TEXT {
        return Err(NotShown::TooMuchText);
    }
    let text = decode(std::fs::read(path)?).ok_or(NotShown::Binary)?;
    if text.split(['\n', '\r']).any(|line| line.len() > LONGEST_LINE) {
        return Err(NotShown::LongLines);
    }
    Ok(text)
}

/// `None` if this is no text. Old files of Windows do not say what they are written in; the usual
/// one there also covers Western Europe on other systems.
fn decode(content: Vec<u8>) -> Option<String> {
    let units = |of: fn([u8; 2]) -> u16| -> Vec<u16> {
        content[2..].as_chunks::<2>().0.iter().map(|two| of(*two)).collect()
    };
    let text = if content.starts_with(b"\xff\xfe") {
        String::from_utf16_lossy(&units(u16::from_le_bytes))
    } else if content.starts_with(b"\xfe\xff") {
        String::from_utf16_lossy(&units(u16::from_be_bytes))
    } else {
        match String::from_utf8(content) {
            Ok(text) => text.strip_prefix('\u{feff}').map(str::to_owned).unwrap_or(text),
            Err(other) => other.as_bytes().iter().map(|byte| windows_1252(*byte)).collect(),
        }
    };
    let is_odd = |c: char| c.is_control() && !matches!(c, '\t' | '\n' | '\r' | '\u{c}' | '\u{1b}');
    let odd = text.chars().filter(|c| is_odd(*c)).count();
    // A stray character is no reason to hide the rest, but texts have no zeros.
    let is_text = !text.contains('\0') && odd * 50 <= text.chars().count();
    is_text.then_some(text)
}

fn windows_1252(byte: u8) -> char {
    const FROM_80: [char; 32] = [
        '€', '\u{81}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{8d}', 'Ž',
        '\u{8f}', '\u{90}', '‘', '’', '“', '”', '•', '–', '—', '˜', '™', 'š', '›', 'œ', '\u{9d}',
        'ž', 'Ÿ',
    ];
    match byte {
        0x80..=0x9f => FROM_80[usize::from(byte - 0x80)],
        _ => char::from(byte),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn texts_are_read_in_what_they_were_written_in() {
        let read = |content: &[u8]| decode(content.to_vec());
        assert_eq!(read("Tiefe: 3 m – gemäß".as_bytes()).unwrap(), "Tiefe: 3 m – gemäß");
        assert_eq!(read(b"\xef\xbb\xbfdepth").unwrap(), "depth");
        assert_eq!(read(b"\xff\xfed\0e\0\xe4\0").unwrap(), "deä");
        assert_eq!(read(b"\xfe\xff\0d\0e").unwrap(), "de");
        assert_eq!(read(b"gem\xe4\xdf \x80 5").unwrap(), "gemäß € 5");
        assert_eq!(read(b"\x1b[31mred\x1b[0m\r\n").unwrap(), "\u{1b}[31mred\u{1b}[0m\r\n");
        assert_eq!(read(b"").unwrap(), "");
        assert_eq!(read(b"PK\x03\x04\x14\0\0\0"), None);
        let noise: Vec<u8> = (1..=255).collect();
        assert_eq!(read(&noise), None);
    }
}
