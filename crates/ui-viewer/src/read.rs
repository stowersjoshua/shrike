//! Turns files into something to show. All of this takes time and runs away from the main thread.
//!
//! The files come from other people, so nothing here trusts them: a picture says how large it is
//! before it is decoded, and a text is looked at before it is taken for one.

use std::path::Path;

use gtk::gdk_pixbuf::Pixbuf;
use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use ui_kit::LARGEST_TEXT;
use ui_kit::format::file_size;

/// Eight bytes for each of them pass through memory while a picture is decoded. Cameras in
/// phones make up to 50 million.
const MOST_PIXELS: u64 = 64_000_000;
/// The file is in memory as well. Pictures from cameras have up to 30 MB.
const LARGEST_PICTURE: u64 = 200_000_000;
/// Text is laid out line by line, and the time for one grows with the square of its length: a tenth
/// of a second for this one, more than half a second for 17 000 characters.
const LONGEST_LINE: usize = 5_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum NotShown {
    TooMuchText,
    LongLines,
    Binary,
    TooManyPixels(u64, u64),
    TooLarge(u64),
    Damaged,
    Unreadable(String),
}

impl NotShown {
    pub(crate) fn text(&self) -> String {
        match self {
            Self::TooMuchText => "This text is too long to be shown here.".to_owned(),
            Self::LongLines => "The lines of this text are too long to be shown here.".to_owned(),
            Self::Binary => "Its name says that it is a text, but its content is not.".to_owned(),
            Self::TooManyPixels(width, height) => {
                format!("With {width} × {height} pixels, it is too large to be shown here.")
            }
            Self::TooLarge(bytes) => {
                format!("With {}, this picture is too large to be shown here.", file_size(*bytes))
            }
            Self::Damaged => {
                "The picture is damaged, or of a kind that cannot be shown here.".to_owned()
            }
            Self::Unreadable(why) => format!("The file could not be read: {why}."),
        }
    }
}

impl From<std::io::Error> for NotShown {
    fn from(error: std::io::Error) -> Self {
        Self::Unreadable(error.to_string())
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Picture {
    pub(crate) texture: gdk::Texture,
    /// Something behind it can be seen through it.
    pub(crate) is_transparent: bool,
}

pub(crate) fn picture(path: &Path) -> Result<Picture, NotShown> {
    let bytes = std::fs::metadata(path)?.len();
    if bytes > LARGEST_PICTURE {
        return Err(NotShown::TooLarge(bytes));
    }
    let content = std::fs::read(path)?;
    let known = size_in_header(&content);
    let size = known.or_else(|| {
        let (_, width, height) = Pixbuf::file_info(path)?;
        Some((u64::try_from(width).ok()?, u64::try_from(height).ok()?))
    });
    let (width, height) = size.ok_or(NotShown::Damaged)?;
    if width.saturating_mul(height) > MOST_PIXELS {
        return Err(NotShown::TooManyPixels(width, height));
    }
    // From memory, so that the content of a picture cannot name files that lie next to it.
    let stream = gio::MemoryInputStream::from_bytes(&glib::Bytes::from_owned(content));
    let decoded = Pixbuf::from_stream(&stream, gio::Cancellable::NONE);
    let decoded = decoded.map_err(|error| {
        tracing::debug!(%error, "a picture could not be decoded");
        NotShown::Damaged
    })?;
    // Phones write pictures as the sensor sees them, and how they were held.
    let upright = decoded.apply_embedded_orientation().unwrap_or(decoded);
    let is_transparent = upright.has_alpha();
    let format = match is_transparent {
        true => gdk::MemoryFormat::R8g8b8a8,
        false => gdk::MemoryFormat::R8g8b8,
    };
    let stride = usize::try_from(upright.rowstride()).map_err(|_| NotShown::Damaged)?;
    let (width, height) = (upright.width(), upright.height());
    let pixels = upright.read_pixel_bytes();
    let texture = gdk::MemoryTexture::new(width, height, format, &pixels, stride).upcast();
    Ok(Picture { texture, is_transparent })
}

/// Width and height, for the kinds that people send most. They are read here because the usual way
/// to ask for them decodes the picture.
fn size_in_header(content: &[u8]) -> Option<(u64, u64)> {
    let two = |at: usize| {
        let bytes = content.get(at..at + 2)?.try_into().ok()?;
        Some(u64::from(u16::from_be_bytes(bytes)))
    };
    let four = |at: usize| {
        let bytes = content.get(at..at + 4)?.try_into().ok()?;
        Some(u64::from(u32::from_be_bytes(bytes)))
    };
    if content.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Some((four(16)?, four(20)?));
    }
    if content.starts_with(b"GIF8") {
        let turned = |at| two(at).map(|n| n >> 8 | (n & 0xff) << 8);
        return Some((turned(6)?, turned(8)?));
    }
    if !content.starts_with(b"\xff\xd8") {
        return None;
    }
    // JPEG: segments with their length, until the one that begins the picture.
    let mut at = 2;
    loop {
        if *content.get(at)? != 0xff {
            return None;
        }
        let marker = *content.get(at + 1)?;
        match marker {
            0xff => at += 1,
            0xc0..=0xcf if ![0xc4, 0xc8, 0xcc].contains(&marker) => {
                return Some((two(at + 7)?, two(at + 5)?));
            }
            0x01 | 0xd0..=0xd8 => at += 2,
            0xd9 | 0xda => return None,
            _ => at += 2 + usize::try_from(two(at + 2)?).ok()?,
        }
    }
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

    #[test]
    fn pictures_say_how_large_they_are() {
        let png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\x4e\x20\0\0\x4e\x21";
        assert_eq!(size_in_header(png), Some((20_000, 20_001)));
        assert_eq!(size_in_header(b"GIF89a\x40\x01\xf0\0"), Some((320, 240)));
        let jpeg = b"\xff\xd8\xff\xe0\0\x04ab\xff\xff\xc0\0\x11\x08\x01\x00\x02\x00";
        assert_eq!(size_in_header(jpeg), Some((512, 256)));
        assert_eq!(size_in_header(b"\xff\xd8\xff\xe0\0"), None);
        assert_eq!(size_in_header(b"\xff\xd8\xff\xda\0\x02"), None);
    }
}
