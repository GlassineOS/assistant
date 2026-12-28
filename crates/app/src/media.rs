// SPDX-License-Identifier: GPL-2.0-or-later
//! The images of a question: what the person picked through the system's dialogs (see
//! `portal`), decoded here to check them and to make the small greyscale picture shown beside
//! the question (spec 002 FR-003). The picture the service gets is the file itself, unless it
//! is too large for a request, then it is scaled down and sent as JPEG.

use image::{imageops::FilterType, DynamicImage, GenericImageView, ImageFormat};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

/// The longest side of the small picture, in window units.
pub const THUMB_PX: u32 = 96;
/// A file larger than this is scaled down before it is sent.
pub const MAX_SEND_BYTES: usize = 3 << 20;
/// The longest side of an image that is sent, when it has to be scaled down.
pub const MAX_SEND_SIDE: u32 = 1600;
/// What is read of a file at most (a bigger one is not an image to ask about).
pub const MAX_FILE_BYTES: u64 = 64 << 20;

/// The small greyscale picture of an image: 8 bit, `w * h`.
#[derive(Clone, Debug)]
pub struct Thumb {
    pub id: u64,
    pub w: u32,
    pub h: u32,
    pub grey: Arc<Vec<u8>>,
}

impl Thumb {
    pub fn new(w: u32, h: u32, grey: Vec<u8>) -> Thumb {
        Thumb { id: NEXT.fetch_add(1, Ordering::Relaxed), w, h, grey: Arc::new(grey) }
    }
}

impl PartialEq for Thumb {
    fn eq(&self, o: &Thumb) -> bool {
        self.id == o.id
    }
}

/// An image to send with a question.
#[derive(Clone, Debug)]
pub struct Picked {
    /// the file's name, for the person's eyes only
    pub name: String,
    /// `png` or `jpeg`
    pub format: &'static str,
    pub bytes: Arc<Vec<u8>>,
    pub thumb: Thumb,
}

#[derive(Debug, PartialEq, Eq)]
pub enum ImageError {
    /// not a PNG or JPEG the app can read
    NotImage,
    TooBig,
    Unreadable,
}

impl ImageError {
    pub fn plain(&self) -> &'static str {
        match self {
            ImageError::NotImage => {
                tr!("That file is not a picture the assistant can read. Choose a PNG or JPEG image.")
            }
            ImageError::TooBig => tr!("That image is too large. Choose a smaller one, or take a screenshot."),
            ImageError::Unreadable => tr!("The image could not be opened. Choose another one."),
        }
    }
}

static NEXT: AtomicU64 = AtomicU64::new(1);

fn thumb_of(img: &DynamicImage) -> Thumb {
    // never larger than the picture itself
    let t = if img.width().max(img.height()) <= THUMB_PX {
        img.to_luma8()
    } else {
        img.resize(THUMB_PX, THUMB_PX, FilterType::Triangle).to_luma8()
    };
    Thumb::new(t.width(), t.height(), t.into_raw())
}

/// Reads an image from bytes (a PNG or JPEG file).
pub fn load(name: &str, bytes: Vec<u8>) -> Result<Picked, ImageError> {
    let format = match image::guess_format(&bytes) {
        Ok(ImageFormat::Png) => "png",
        Ok(ImageFormat::Jpeg) => "jpeg",
        _ => return Err(ImageError::NotImage),
    };
    let img = image::load_from_memory(&bytes).map_err(|_| ImageError::Unreadable)?;
    let (w, h) = img.dimensions();
    if w == 0 || h == 0 {
        return Err(ImageError::Unreadable);
    }
    let thumb = thumb_of(&img);
    let (bytes, format) = if bytes.len() > MAX_SEND_BYTES || w.max(h) > MAX_SEND_SIDE * 2 {
        let small = img.resize(MAX_SEND_SIDE, MAX_SEND_SIDE, FilterType::Triangle).to_rgb8();
        let mut out = std::io::Cursor::new(Vec::new());
        small.write_to(&mut out, ImageFormat::Jpeg).map_err(|_| ImageError::TooBig)?;
        (out.into_inner(), "jpeg")
    } else {
        (bytes, format)
    };
    Ok(Picked { name: name.to_string(), format, bytes: Arc::new(bytes), thumb })
}

/// Reads an image file the portal returned.
pub fn load_file(path: &std::path::Path) -> Result<Picked, ImageError> {
    let meta = std::fs::metadata(path).map_err(|_| ImageError::Unreadable)?;
    if meta.len() > MAX_FILE_BYTES {
        return Err(ImageError::TooBig);
    }
    let bytes = std::fs::read(path).map_err(|_| ImageError::Unreadable)?;
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    load(&name, bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    pub fn png(w: u32, h: u32) -> Vec<u8> {
        let img = image::RgbImage::from_fn(w, h, |x, y| image::Rgb([(x * 255 / w) as u8, (y * 255 / h) as u8, 90]));
        let mut out = std::io::Cursor::new(Vec::new());
        img.write_to(&mut out, ImageFormat::Png).unwrap();
        out.into_inner()
    }

    #[test]
    fn a_png_gets_a_small_grey_picture() {
        let p = load("a.png", png(400, 200)).unwrap();
        assert_eq!(p.format, "png");
        assert_eq!((p.thumb.w, p.thumb.h), (96, 48));
        assert_eq!(p.thumb.grey.len(), 96 * 48);
        assert!(p.thumb.grey.iter().any(|v| *v != p.thumb.grey[0]));
    }

    #[test]
    fn what_is_not_an_image_is_refused_in_plain_words() {
        assert_eq!(load("x", b"hello".to_vec()).unwrap_err(), ImageError::NotImage);
        let mut cut = png(50, 50);
        cut.truncate(60);
        assert_eq!(load("x", cut).unwrap_err(), ImageError::Unreadable);
        for e in [ImageError::NotImage, ImageError::TooBig, ImageError::Unreadable] {
            assert!(e.plain().ends_with('.') && e.plain().len() > 25);
        }
    }

    #[test]
    fn a_huge_image_is_scaled_down_before_sending() {
        let p = load("big.png", png(4000, 3000)).unwrap();
        assert_eq!(p.format, "jpeg");
        let back = image::load_from_memory(&p.bytes).unwrap();
        assert_eq!(back.dimensions().0.max(back.dimensions().1), MAX_SEND_SIDE);
    }

    #[test]
    fn thumbs_of_different_images_differ() {
        let (a, b) = (load("a", png(10, 10)).unwrap(), load("b", png(10, 10)).unwrap());
        assert_ne!(a.thumb, b.thumb);
        assert_eq!(a.thumb, a.thumb.clone());
    }
}
