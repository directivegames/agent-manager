//! Pictures in transcripts: screenshots that tools returned and images the
//! user pasted. Agents store them as base64 inside the transcript.

use std::sync::Arc;

use base64::Engine as _;

/// Pictures larger than this, as base64, are left out of the transcript.
pub const MAX_BASE64: usize = 24 * 1024 * 1024;

/// The file formats the app can draw.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Png,
    Jpeg,
    Webp,
    Gif,
}

impl Format {
    /// The format for a MIME type such as `image/png`.
    pub fn from_media_type(media_type: &str) -> Option<Self> {
        match media_type.to_ascii_lowercase().as_str() {
            "image/png" => Some(Self::Png),
            "image/jpeg" | "image/jpg" => Some(Self::Jpeg),
            "image/webp" => Some(Self::Webp),
            "image/gif" => Some(Self::Gif),
            _ => None,
        }
    }
}

/// A picture in a transcript, with its size in pixels read from the file's
/// header, so the view can make room for it before it is decoded.
#[derive(Debug, Clone, PartialEq)]
pub struct Picture {
    pub format: Format,
    pub bytes: Arc<[u8]>,
    pub width: u32,
    pub height: u32,
}

/// Why a picture in a transcript cannot be shown.
#[derive(Debug, Clone, PartialEq)]
pub enum Unshown {
    /// Not a format the app draws, such as `image/svg+xml`.
    Format(String),
    TooLarge,
    /// The data is not base64, or not the picture it claims to be.
    Broken,
}

/// Reads a base64 picture of the given MIME type.
pub fn decode(media_type: &str, base64: &str) -> Result<Picture, Unshown> {
    let format =
        Format::from_media_type(media_type).ok_or_else(|| Unshown::Format(media_type.into()))?;
    if base64.len() > MAX_BASE64 {
        return Err(Unshown::TooLarge);
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(base64.trim())
        .map_err(|_| Unshown::Broken)?;
    from_bytes(format, bytes)
}

/// A picture from a file's bytes, such as one an agent saved next to its
/// transcript.
pub fn from_bytes(format: Format, bytes: Vec<u8>) -> Result<Picture, Unshown> {
    if bytes.len() > MAX_BASE64 / 4 * 3 {
        return Err(Unshown::TooLarge);
    }
    let (width, height) = size(format, &bytes).ok_or(Unshown::Broken)?;
    Ok(Picture {
        format,
        bytes: bytes.into(),
        width,
        height,
    })
}

/// Reads a picture given as a `data:` URL (`data:image/png;base64,...`).
/// A link to a file or a web page is not shown.
pub fn decode_data_url(url: &str) -> Result<Picture, Unshown> {
    let Some((media_type, data)) = url
        .strip_prefix("data:")
        .and_then(|rest| rest.split_once(";base64,"))
    else {
        return Err(Unshown::Format("a link".into()));
    };
    decode(media_type, data)
}

/// The width and height a picture's header gives, if it is readable.
pub fn size(format: Format, b: &[u8]) -> Option<(u32, u32)> {
    let be16 = |i: usize| Some(u16::from_be_bytes([*b.get(i)?, *b.get(i + 1)?]) as u32);
    let le16 = |i: usize| Some(u16::from_le_bytes([*b.get(i)?, *b.get(i + 1)?]) as u32);
    let le24 = |i: usize| {
        Some(u32::from_le_bytes([
            *b.get(i)?,
            *b.get(i + 1)?,
            *b.get(i + 2)?,
            0,
        ]))
    };
    let be32 = |i: usize| Some(u32::from_be_bytes(b.get(i..i + 4)?.try_into().ok()?));
    let found = match format {
        Format::Png => {
            if !b.starts_with(b"\x89PNG\r\n\x1a\n") {
                return None;
            }
            (be32(16)?, be32(20)?)
        }
        Format::Gif => {
            if !b.starts_with(b"GIF8") {
                return None;
            }
            (le16(6)?, le16(8)?)
        }
        Format::Jpeg => {
            if !b.starts_with(&[0xFF, 0xD8]) {
                return None;
            }
            // Walk the segments to the frame header, which holds the size.
            let mut i = 2;
            loop {
                while *b.get(i)? != 0xFF {
                    i += 1;
                }
                while *b.get(i)? == 0xFF {
                    i += 1;
                }
                let marker = *b.get(i)?;
                i += 1;
                match marker {
                    0xC0..=0xCF if !matches!(marker, 0xC4 | 0xC8 | 0xCC) => {
                        break (be16(i + 5)?, be16(i + 3)?);
                    }
                    0x01 | 0xD0..=0xD9 => {}
                    _ => i += be16(i)? as usize,
                }
            }
        }
        Format::Webp => {
            if b.get(0..4)? != b"RIFF" || b.get(8..12)? != b"WEBP" {
                return None;
            }
            match b.get(12..16)? {
                b"VP8 " => (le16(26)? & 0x3FFF, le16(28)? & 0x3FFF),
                b"VP8L" => {
                    let bits = u32::from_le_bytes(b.get(21..25)?.try_into().ok()?);
                    ((bits & 0x3FFF) + 1, ((bits >> 14) & 0x3FFF) + 1)
                }
                b"VP8X" => (le24(24)? + 1, le24(27)? + 1),
                _ => return None,
            }
        }
    };
    (found.0 > 0 && found.1 > 0).then_some(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 3 × 2 PNG.
    const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAMAAAACCAIAAAASFvFNAAAAEElEQVR4nGP4z8AAQQxwFgBB0gX7h/C5SAAAAABJRU5ErkJggg==";

    #[test]
    fn a_png_reads_with_its_size() {
        let picture = decode("image/png", PNG).unwrap();
        assert_eq!(picture.format, Format::Png);
        assert_eq!((picture.width, picture.height), (3, 2));
    }

    #[test]
    fn jpeg_size_comes_from_the_frame_header() {
        // Start of image, an APP0 segment, then a baseline frame header.
        let mut jpeg = vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x04, 0x4A, 0x46];
        jpeg.extend([0xFF, 0xC0, 0x00, 0x11, 0x08, 0x01, 0xE0, 0x02, 0x80]);
        assert_eq!(size(Format::Jpeg, &jpeg), Some((640, 480)));
    }

    #[test]
    fn webp_size_comes_from_each_kind_of_header() {
        let riff = |chunk: &[u8], rest: &[u8]| {
            let mut b = b"RIFF\0\0\0\0WEBP".to_vec();
            b.extend(chunk);
            b.extend(rest);
            b
        };
        // Lossy: the size sits after the frame tag and start code.
        let mut lossy = vec![0; 10];
        lossy.extend(800u16.to_le_bytes());
        lossy.extend(600u16.to_le_bytes());
        assert_eq!(size(Format::Webp, &riff(b"VP8 ", &lossy)), Some((800, 600)));
        // Lossless: 14 bits each, less one.
        let bits: u32 = 99 | (49 << 14);
        let mut lossless = vec![0; 5];
        lossless.extend(bits.to_le_bytes());
        assert_eq!(
            size(Format::Webp, &riff(b"VP8L", &lossless)),
            Some((100, 50))
        );
        // Extended: 24 bits each, less one.
        let mut extended = vec![0; 8];
        extended.extend(&1999u32.to_le_bytes()[..3]);
        extended.extend(&961u32.to_le_bytes()[..3]);
        assert_eq!(
            size(Format::Webp, &riff(b"VP8X", &extended)),
            Some((2000, 962))
        );
    }

    #[test]
    fn unknown_formats_and_bad_data_are_not_shown() {
        assert_eq!(
            decode("image/svg+xml", PNG),
            Err(Unshown::Format("image/svg+xml".into()))
        );
        assert_eq!(decode("image/png", "not base64!"), Err(Unshown::Broken));
        assert_eq!(decode("image/jpeg", PNG), Err(Unshown::Broken));
    }

    #[test]
    fn a_data_url_reads_and_a_link_is_not_shown() {
        let picture = decode_data_url(&format!("data:image/png;base64,{PNG}")).unwrap();
        assert_eq!((picture.width, picture.height), (3, 2));
        assert_eq!(
            decode_data_url("https://example.com/a.png"),
            Err(Unshown::Format("a link".into()))
        );
    }
}
