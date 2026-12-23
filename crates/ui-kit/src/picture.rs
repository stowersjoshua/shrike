//! Turns files into pictures.
//!
//! They come from other people, so nothing here trusts them: a picture says how large it is before
//! it is decoded.

use std::path::Path;

use gtk::gdk_pixbuf::{InterpType, Pixbuf};
use gtk::prelude::*;
use gtk::{gdk, gio, glib};

use crate::format::file_size;

/// Eight bytes for each of them pass through memory while a picture is decoded. Cameras in
/// phones make up to 50 million.
const MOST_PIXELS: u64 = 64_000_000;
/// The file is in memory as well. Pictures from cameras have up to 30 MB.
const LARGEST_PICTURE: u64 = 200_000_000;
/// Why a picture cannot be shown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PictureTrouble {
    /// Width and height.
    TooManyPixels(u64, u64),
    /// In bytes.
    TooLarge(u64),
    Damaged,
    Unreadable(String),
}

impl PictureTrouble {
    /// For the user.
    pub fn text(&self) -> String {
        match self {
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

impl From<std::io::Error> for PictureTrouble {
    fn from(error: std::io::Error) -> Self {
        Self::Unreadable(error.to_string())
    }
}

/// A decoded picture.
#[derive(Clone, Debug)]
pub struct Picture {
    pub texture: gdk::Texture,
    /// Something behind it can be seen through it.
    pub is_transparent: bool,
}

/// Reads a picture from a file. Takes time, so not for the main thread. With `widest`, a wider one is
/// made smaller, which saves memory.
pub fn read_picture(path: &Path, widest: Option<i32>) -> Result<Picture, PictureTrouble> {
    let bytes = std::fs::metadata(path)?.len();
    if bytes > LARGEST_PICTURE {
        return Err(PictureTrouble::TooLarge(bytes));
    }
    let content = std::fs::read(path)?;
    let known = size_in_header(&content);
    let size = known.or_else(|| {
        let (_, width, height) = Pixbuf::file_info(path)?;
        Some((u64::try_from(width).ok()?, u64::try_from(height).ok()?))
    });
    let (width, height) = size.ok_or(PictureTrouble::Damaged)?;
    if width.saturating_mul(height) > MOST_PIXELS {
        return Err(PictureTrouble::TooManyPixels(width, height));
    }
    // From memory, so that the content of a picture cannot name files that lie next to it.
    let stream = gio::MemoryInputStream::from_bytes(&glib::Bytes::from_owned(content));
    let decoded = Pixbuf::from_stream(&stream, gio::Cancellable::NONE);
    let decoded = decoded.map_err(|error| {
        tracing::debug!(%error, "a picture could not be decoded");
        PictureTrouble::Damaged
    })?;
    // Phones write pictures as the sensor sees them, and how they were held.
    let upright = decoded.apply_embedded_orientation().unwrap_or(decoded);
    let upright = match widest {
        Some(widest) if upright.width() > widest => {
            let part = f64::from(widest) / f64::from(upright.width());
            let height = (f64::from(upright.height()) * part).round().max(1.0) as i32;
            upright.scale_simple(widest, height, InterpType::Bilinear).unwrap_or(upright)
        }
        _ => upright,
    };
    let is_transparent = upright.has_alpha();
    let format = match is_transparent {
        true => gdk::MemoryFormat::R8g8b8a8,
        false => gdk::MemoryFormat::R8g8b8,
    };
    let stride = usize::try_from(upright.rowstride()).map_err(|_| PictureTrouble::Damaged)?;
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

#[cfg(test)]
mod tests {
    use super::*;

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

    #[test]
    fn a_gif_is_read_and_made_smaller() {
        // One black point and one that can be seen through.
        let gif = b"GIF89a\x02\0\x01\0\x80\0\0\0\0\0\xff\xff\xff!\xf9\x04\x01\0\0\x01\0,\0\0\0\0\x02\0\x01\0\0\x02\x02D\n\0;";
        let path = std::env::temp_dir().join(format!("ui-kit-{}.gif", std::process::id()));
        std::fs::write(&path, gif).unwrap();
        let (whole, small) = (read_picture(&path, None), read_picture(&path, Some(1)));
        std::fs::remove_file(&path).unwrap();
        let whole = whole.unwrap();
        assert_eq!((whole.texture.width(), whole.texture.height()), (2, 1));
        assert!(whole.is_transparent);
        assert_eq!(small.unwrap().texture.width(), 1);
    }
}
