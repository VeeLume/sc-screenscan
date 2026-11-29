use std::ops::Deref;
use std::path::Path;

use image::RgbaImage;

/// An RGBA image: a capture or a screenshot file. A thin wrapper over the
/// `RgbaImage` sc-nav's tools take: it derefs to it (`frame.width()`, and
/// `&frame` passes as `&RgbaImage`), so nothing is copied at the boundary.
#[derive(Clone)]
pub struct Frame(pub RgbaImage);

impl Deref for Frame {
    type Target = RgbaImage;
    fn deref(&self) -> &RgbaImage {
        &self.0
    }
}

impl From<RgbaImage> for Frame {
    fn from(img: RgbaImage) -> Self {
        Self(img)
    }
}

impl std::fmt::Debug for Frame {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Frame({}x{})", self.width(), self.height())
    }
}

/// A pixel rectangle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

#[derive(Debug, thiserror::Error)]
pub enum FrameError {
    #[error("can't read the image: {0}")]
    Decode(String),
}

impl Frame {
    /// A screenshot file (PNG or JPEG).
    pub fn open(path: &Path) -> Result<Self, FrameError> {
        let img = image::open(path).map_err(|e| FrameError::Decode(e.to_string()))?;
        Ok(Self(img.into_rgba8()))
    }

    /// An encoded image in memory (PNG or JPEG).
    pub fn decode(bytes: &[u8]) -> Result<Self, FrameError> {
        let img = image::load_from_memory(bytes).map_err(|e| FrameError::Decode(e.to_string()))?;
        Ok(Self(img.into_rgba8()))
    }

    /// Raw RGBA bytes, row-major (a video decoder's output); `None` when the
    /// buffer doesn't match the size.
    pub fn from_rgba(width: u32, height: u32, rgba: Vec<u8>) -> Option<Self> {
        RgbaImage::from_raw(width, height, rgba).map(Self)
    }

    /// The pixel at (x, y) as [r, g, b].
    pub fn rgb(&self, x: u32, y: u32) -> [u8; 3] {
        let p = self.0.get_pixel(x, y).0;
        [p[0], p[1], p[2]]
    }

    /// A copy of `r`, clamped to the frame.
    pub fn crop(&self, r: Rect) -> Frame {
        let x0 = r.x.min(self.width());
        let y0 = r.y.min(self.height());
        let x1 = (r.x + r.w).min(self.width());
        let y1 = (r.y + r.h).min(self.height());
        Frame(image::imageops::crop_imm(&self.0, x0, y0, x1 - x0, y1 - y0).to_image())
    }

    /// PNG bytes (debug views, saved captures).
    pub fn to_png(&self) -> Vec<u8> {
        let mut out = Vec::new();
        self.0
            .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
            .expect("PNG encoding into memory");
        out
    }
}
