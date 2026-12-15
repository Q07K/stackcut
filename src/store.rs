//! Row storage for very tall images.
//!
//! A stitched page can be 2,500 x 150,000 px (1.5 GB as RGBA), so pixels live in a
//! memory-mapped temporary file instead of a `Vec` on the heap. The OS pages rows in
//! and out as the viewer and exporters touch them.

use anyhow::{Context, Result, bail};
use memmap2::MmapMut;

/// Anything that can hand out RGBA8 rows: a stored image, or an edited view of one.
pub trait RowSource: Sync {
    fn width(&self) -> u32;
    fn height(&self) -> u32;
    /// Copies row `y` as RGBA8 into `out`, which must be exactly `width * 4` bytes.
    fn read_row(&self, y: u32, out: &mut [u8]);
    /// True when some pixel may have alpha below 255.
    fn has_alpha(&self) -> bool {
        false
    }
}

/// An RGBA8 image backed by a memory-mapped temporary file (deleted on drop).
pub struct RowStore {
    width: u32,
    height: u32,
    has_alpha: bool,
    mmap: MmapMut,
    _file: std::fs::File,
}

impl RowStore {
    /// Creates a zero-filled (transparent black) image.
    pub fn create(width: u32, height: u32) -> Result<Self> {
        if width == 0 || height == 0 {
            bail!("image size must be at least 1 x 1 (got {width} x {height})");
        }
        let len = width as u64 * height as u64 * 4;
        let file = tempfile::tempfile().context("creating temporary pixel file")?;
        file.set_len(len).context("sizing temporary pixel file")?;
        // SAFETY: the file is private to this process (anonymous temp file) and lives as long as the map.
        let mmap = unsafe { MmapMut::map_mut(&file) }.context("memory-mapping pixel file")?;
        Ok(Self { width, height, has_alpha: false, mmap, _file: file })
    }

    /// Copies an in-memory RGBA image into a new store.
    pub fn from_rgba(img: &image::RgbaImage) -> Result<Self> {
        let mut s = Self::create(img.width(), img.height())?;
        s.mmap.copy_from_slice(img.as_raw());
        s.has_alpha = img.pixels().any(|p| p.0[3] != 255);
        Ok(s)
    }

    pub fn row_bytes(&self) -> usize {
        self.width as usize * 4
    }

    pub fn row(&self, y: u32) -> &[u8] {
        let n = self.row_bytes();
        let start = y as usize * n;
        &self.mmap[start..start + n]
    }

    pub fn row_mut(&mut self, y: u32) -> &mut [u8] {
        let n = self.row_bytes();
        let start = y as usize * n;
        &mut self.mmap[start..start + n]
    }

    /// Contiguous bytes of rows `[y0, y1)`.
    pub fn rows(&self, y0: u32, y1: u32) -> &[u8] {
        let n = self.row_bytes();
        &self.mmap[y0 as usize * n..y1 as usize * n]
    }

    pub fn set_has_alpha(&mut self, v: bool) {
        self.has_alpha = v;
    }

    /// Copies rows `[y0, y1)` into an in-memory image (used for small crops and tests).
    pub fn to_rgba(&self, y0: u32, y1: u32) -> image::RgbaImage {
        image::RgbaImage::from_raw(self.width, y1 - y0, self.rows(y0, y1).to_vec())
            .expect("row slice has the right length")
    }
}

impl RowSource for RowStore {
    fn width(&self) -> u32 {
        self.width
    }
    fn height(&self) -> u32 {
        self.height
    }
    fn read_row(&self, y: u32, out: &mut [u8]) {
        out.copy_from_slice(self.row(y));
    }
    fn has_alpha(&self) -> bool {
        self.has_alpha
    }
}

/// An in-memory image as a row source (handy for tests and small inputs).
impl RowSource for image::RgbaImage {
    fn width(&self) -> u32 {
        image::RgbaImage::width(self)
    }
    fn height(&self) -> u32 {
        image::RgbaImage::height(self)
    }
    fn read_row(&self, y: u32, out: &mut [u8]) {
        let n = self.width() as usize * 4;
        let start = y as usize * n;
        out.copy_from_slice(&self.as_raw()[start..start + n]);
    }
    fn has_alpha(&self) -> bool {
        self.pixels().any(|p| p.0[3] != 255)
    }
}

/// Shared stores (the editor hands them to background threads).
impl<T: RowSource + Send> RowSource for std::sync::Arc<T> {
    fn width(&self) -> u32 {
        (**self).width()
    }
    fn height(&self) -> u32 {
        (**self).height()
    }
    fn read_row(&self, y: u32, out: &mut [u8]) {
        (**self).read_row(y, out)
    }
    fn has_alpha(&self) -> bool {
        (**self).has_alpha()
    }
}

/// Reads every row of a source into a `Vec` (tests and small images only).
pub fn collect_rows(src: &dyn RowSource) -> Vec<u8> {
    let n = src.width() as usize * 4;
    let mut out = vec![0u8; n * src.height() as usize];
    for (y, chunk) in out.chunks_mut(n).enumerate() {
        src.read_row(y as u32, chunk);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn store_round_trips_rows() {
        let img = image::RgbaImage::from_fn(7, 5, |x, y| image::Rgba([x as u8, y as u8, 3, 255]));
        let s = RowStore::from_rgba(&img).unwrap();
        assert_eq!(s.width(), 7);
        assert_eq!(s.height(), 5);
        assert_eq!(collect_rows(&s), img.as_raw().clone());
        assert!(!s.has_alpha());
    }

    #[test]
    fn zero_size_is_rejected() {
        assert!(RowStore::create(0, 10).is_err());
    }
}
