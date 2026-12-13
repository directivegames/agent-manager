//! Copying a transcript's picture to the system clipboard.
//!
//! GPUI puts a picture on the Windows clipboard only as PNG, which programs
//! such as Paint cannot paste. On Windows this puts it there as a bitmap
//! too. Elsewhere GPUI's own copy works for every program, so the app uses
//! that instead.

use anyhow::{Context as _, Result};

use crate::image::{Format, Picture};

/// Copies a picture to the clipboard as PNG and as a bitmap. Returns false
/// where the app should copy it with GPUI instead. Decoding a large picture
/// takes a moment: call it off the UI thread.
pub fn copy_picture(picture: &Picture) -> Result<bool> {
    imp::copy_picture(picture)
}

/// The picture's pixels, as RGBA.
#[cfg_attr(not(windows), allow(dead_code))]
fn pixels(picture: &Picture) -> Result<::image::RgbaImage> {
    let format = match picture.format {
        Format::Png => ::image::ImageFormat::Png,
        Format::Jpeg => ::image::ImageFormat::Jpeg,
        Format::Webp => ::image::ImageFormat::WebP,
        Format::Gif => ::image::ImageFormat::Gif,
    };
    Ok(
        ::image::load_from_memory_with_format(&picture.bytes, format)
            .context("decoding the picture")?
            .to_rgba8(),
    )
}

/// A Windows device-independent bitmap (`CF_DIB`): a 40-byte header, then
/// the rows from the bottom up, each pixel blue, green, red, alpha.
#[cfg_attr(not(windows), allow(dead_code))]
fn bitmap(image: &::image::RgbaImage) -> Vec<u8> {
    let (width, height) = image.dimensions();
    let size = width as usize * height as usize * 4;
    let mut out = Vec::with_capacity(40 + size);
    out.extend_from_slice(&40u32.to_le_bytes()); // header size
    out.extend_from_slice(&(width as i32).to_le_bytes());
    out.extend_from_slice(&(height as i32).to_le_bytes()); // positive: bottom up
    out.extend_from_slice(&1u16.to_le_bytes()); // planes
    out.extend_from_slice(&32u16.to_le_bytes()); // bits per pixel
    out.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB, not compressed
    out.extend_from_slice(&(size as u32).to_le_bytes());
    out.extend_from_slice(&[0; 16]); // resolution and palette: unused
    for row in image.rows().rev() {
        for pixel in row {
            let [r, g, b, a] = pixel.0;
            out.extend_from_slice(&[b, g, r, a]);
        }
    }
    out
}

#[cfg(windows)]
mod imp {
    use std::ffi::c_void;
    use std::time::Duration;

    use anyhow::{Context as _, Result, bail};

    use crate::image::{Format, Picture};

    const CF_DIB: u32 = 8;
    const GMEM_MOVEABLE: u32 = 0x0002;

    #[link(name = "user32")]
    unsafe extern "system" {
        fn OpenClipboard(owner: *mut c_void) -> i32;
        fn CloseClipboard() -> i32;
        fn EmptyClipboard() -> i32;
        fn SetClipboardData(format: u32, memory: *mut c_void) -> *mut c_void;
        fn RegisterClipboardFormatW(name: *const u16) -> u32;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GlobalAlloc(flags: u32, bytes: usize) -> *mut c_void;
        fn GlobalLock(memory: *mut c_void) -> *mut c_void;
        fn GlobalUnlock(memory: *mut c_void) -> i32;
        fn GlobalFree(memory: *mut c_void) -> *mut c_void;
    }

    /// Closes the clipboard when dropped, so an error cannot leave it open
    /// and block every other program's copy and paste.
    struct Open;

    impl Drop for Open {
        fn drop(&mut self) {
            // SAFETY: the clipboard was opened by this thread.
            unsafe { CloseClipboard() };
        }
    }

    pub fn copy_picture(picture: &Picture) -> Result<bool> {
        let image = super::pixels(picture)?;
        let png = if picture.format == Format::Png {
            picture.bytes.to_vec()
        } else {
            let mut png = Vec::new();
            image
                .write_to(
                    &mut std::io::Cursor::new(&mut png),
                    ::image::ImageFormat::Png,
                )
                .context("making a PNG of the picture")?;
            png
        };
        let bitmap = super::bitmap(&image);

        let name: Vec<u16> = "PNG".encode_utf16().chain(Some(0)).collect();
        // SAFETY: a zero-terminated UTF-16 name.
        let png_format = unsafe { RegisterClipboardFormatW(name.as_ptr()) };
        if png_format == 0 {
            bail!("registering the PNG clipboard format");
        }

        // Another program may hold the clipboard for a moment.
        let mut tries = 0;
        // SAFETY: no owner window; the guard closes it again.
        while unsafe { OpenClipboard(std::ptr::null_mut()) } == 0 {
            tries += 1;
            if tries == 20 {
                bail!("the clipboard is in use by another program");
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        let _open = Open;
        // SAFETY: the clipboard is open.
        if unsafe { EmptyClipboard() } == 0 {
            bail!("emptying the clipboard");
        }
        put(CF_DIB, &bitmap).context("putting the bitmap on the clipboard")?;
        put(png_format, &png).context("putting the PNG on the clipboard")?;
        Ok(true)
    }

    /// Copies bytes into memory the clipboard takes over.
    fn put(format: u32, bytes: &[u8]) -> Result<()> {
        // SAFETY: the memory is allocated, filled within its size, unlocked,
        // and then either owned by the clipboard or freed here.
        unsafe {
            let memory = GlobalAlloc(GMEM_MOVEABLE, bytes.len());
            if memory.is_null() {
                bail!("allocating {} bytes", bytes.len());
            }
            let target = GlobalLock(memory);
            if target.is_null() {
                GlobalFree(memory);
                bail!("locking the clipboard memory");
            }
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), target.cast::<u8>(), bytes.len());
            GlobalUnlock(memory);
            if SetClipboardData(format, memory).is_null() {
                GlobalFree(memory);
                bail!("handing the data to the clipboard");
            }
        }
        Ok(())
    }
}

#[cfg(not(windows))]
mod imp {
    use anyhow::Result;

    use crate::image::Picture;

    pub fn copy_picture(_: &Picture) -> Result<bool> {
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bitmaps_hold_the_rows_bottom_up_in_blue_green_red_order() {
        // Two rows: red on top, blue at the bottom.
        let image = ::image::RgbaImage::from_fn(1, 2, |_, y| {
            if y == 0 {
                ::image::Rgba([255, 0, 0, 255])
            } else {
                ::image::Rgba([0, 0, 255, 255])
            }
        });
        let dib = bitmap(&image);
        assert_eq!(dib.len(), 40 + 8);
        assert_eq!(&dib[0..4], &40u32.to_le_bytes());
        assert_eq!(&dib[4..8], &1i32.to_le_bytes());
        assert_eq!(&dib[8..12], &2i32.to_le_bytes());
        assert_eq!(&dib[14..16], &32u16.to_le_bytes());
        // The bottom row (blue) comes first.
        assert_eq!(&dib[40..44], &[255, 0, 0, 255]);
        assert_eq!(&dib[44..48], &[0, 0, 255, 255]);
    }

    #[test]
    fn pictures_decode_to_their_pixels() {
        let mut png = Vec::new();
        ::image::RgbaImage::from_pixel(3, 2, ::image::Rgba([1, 2, 3, 255]))
            .write_to(
                &mut std::io::Cursor::new(&mut png),
                ::image::ImageFormat::Png,
            )
            .unwrap();
        let picture = Picture {
            format: Format::Png,
            bytes: png.into(),
            width: 3,
            height: 2,
        };
        let image = pixels(&picture).unwrap();
        assert_eq!(image.dimensions(), (3, 2));
        assert_eq!(image.get_pixel(2, 1).0, [1, 2, 3, 255]);
    }
}
