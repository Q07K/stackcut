//! Lossless exporters: PNG, PNG slices, TIFF and PDF.
//!
//! Every exporter reads rows from a [`RowSource`] one strip at a time, so memory stays
//! bounded no matter how tall the image is. Pixels are written exactly as read: no
//! scaling, no lossy compression.
//!
//! Note: the submodules `png` and `tiff` shadow the crates of the same name inside this
//! module tree, so the crates are always referred to as `::png` / `::tiff`.

use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Context, Result, bail};

use crate::store::RowSource;

pub mod pdf;
pub mod png;
pub mod slices;
pub mod tiff;
mod zlib;

pub use self::png::write_png;
pub use self::slices::plan_slices;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    /// One PNG file.
    Png,
    /// A folder of PNG slices that stack back into the exact image.
    PngSlices,
    /// One TIFF file (Deflate, lossless; BigTIFF when classic TIFF would pass 4 GiB).
    Tiff,
    /// One PDF, one slice per page, Flate (lossless) images.
    Pdf,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Compression {
    Fast,
    Best,
}

#[derive(Clone, Debug)]
pub struct ExportOptions {
    pub compression: Compression,
    /// Maximum rows per slice (PNG slices) and per page (PDF).
    pub slice_rows: u32,
}

impl Default for ExportOptions {
    fn default() -> Self {
        Self {
            compression: Compression::Fast,
            slice_rows: 8192,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct ExportReport {
    /// Files written, in order.
    pub files: Vec<PathBuf>,
    /// Non-fatal warnings to show the user (e.g. "over 1,000,000 rows: some viewers refuse this PNG").
    pub warnings: Vec<String>,
}

/// Writes `src` to `path` in `format`. For [`Format::PngSlices`] `path` is a folder.
/// `progress` receives 0.0..=1.0; setting `cancel` stops early with an error.
///
/// On error or cancellation the partial output (file, or the slices written so far) is
/// deleted.
pub fn export(
    src: &dyn RowSource,
    format: Format,
    path: &Path,
    opts: &ExportOptions,
    progress: &(dyn Fn(f32) + Sync),
    cancel: &AtomicBool,
) -> Result<ExportReport> {
    if src.width() == 0 || src.height() == 0 {
        bail!(
            "nothing to export: image is {} x {}",
            src.width(),
            src.height()
        );
    }
    if opts.slice_rows == 0 && matches!(format, Format::PngSlices | Format::Pdf) {
        bail!("slice height must be at least 1 row");
    }
    // Checked before anything is created, so a cancelled export leaves no trace at all.
    check_cancel(cancel)?;
    let report = match format {
        Format::Png => png::export_png(src, path, opts, progress, cancel)?,
        Format::PngSlices => slices::export_slices(src, path, opts, progress, cancel)?,
        Format::Tiff => tiff::export_tiff(src, path, opts, progress, cancel)?,
        Format::Pdf => pdf::export_pdf(src, path, opts, progress, cancel)?,
    };
    progress(1.0);
    Ok(report)
}

// ---------------------------------------------------------------------------------------
// Shared helpers
// ---------------------------------------------------------------------------------------

/// Rows read per strip by the exporters (2,500 px wide RGBA: 2.5 MB per strip).
pub(crate) const STRIP_ROWS: u32 = 256;

/// Returns an error if the user asked to cancel.
pub(crate) fn check_cancel(cancel: &AtomicBool) -> Result<()> {
    if cancel.load(Ordering::Relaxed) {
        bail!("cancelled");
    }
    Ok(())
}

/// Creates `path` and hands the file to `f`; deletes the file if `f` fails.
///
/// `f` takes the `File` by value, so every handle is closed by the time it returns
/// (Windows refuses to delete an open file). If creating the file fails, nothing is
/// deleted: an existing file we could not open (e.g. locked by a viewer) is left alone.
pub(crate) fn with_new_file<T>(path: &Path, f: impl FnOnce(File) -> Result<T>) -> Result<T> {
    let file = File::create(path).with_context(|| format!("creating {}", path.display()))?;
    let result = f(file);
    if result.is_err() {
        let _ = std::fs::remove_file(path);
    }
    result
}

/// How a row of RGBA8 pixels is turned into output samples.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PixelLayout {
    /// Drop alpha (the source has none): 3 bytes per pixel.
    Rgb,
    /// Keep RGBA as is: 4 bytes per pixel.
    Rgba,
    /// Composite onto white and drop alpha (PDF with transparency): 3 bytes per pixel.
    RgbOnWhite,
}

impl PixelLayout {
    pub(crate) fn bytes_per_pixel(self) -> usize {
        match self {
            PixelLayout::Rgba => 4,
            PixelLayout::Rgb | PixelLayout::RgbOnWhite => 3,
        }
    }

    /// Appends the converted samples of one RGBA8 row to `out`.
    pub(crate) fn push_row(self, rgba: &[u8], out: &mut Vec<u8>) {
        match self {
            PixelLayout::Rgba => out.extend_from_slice(rgba),
            PixelLayout::Rgb => {
                out.reserve(rgba.len() / 4 * 3);
                for p in rgba.as_chunks::<4>().0 {
                    out.extend_from_slice(&p[..3]);
                }
            }
            PixelLayout::RgbOnWhite => {
                out.reserve(rgba.len() / 4 * 3);
                for p in rgba.as_chunks::<4>().0 {
                    let a = p[3] as u32;
                    for &c in &p[..3] {
                        // c*a + 255*(1-a), rounded; exact for a == 255 and a == 0.
                        let v = (c as u32 * a + 255 * (255 - a) + 127) / 255;
                        out.push(v as u8);
                    }
                }
            }
        }
    }
}

/// Reads rows `[y0, y1)` of `src` and appends them to `out` in `layout`.
/// `scratch` must be `width * 4` bytes.
pub(crate) fn read_rows(
    src: &dyn RowSource,
    y0: u32,
    y1: u32,
    layout: PixelLayout,
    scratch: &mut [u8],
    out: &mut Vec<u8>,
) {
    for y in y0..y1 {
        src.read_row(y, scratch);
        layout.push_row(scratch, out);
    }
}

/// A window of rows `[y0, y1)` of another source, seen as a source of its own.
pub(crate) struct RowRange<'a> {
    pub src: &'a dyn RowSource,
    pub y0: u32,
    pub y1: u32,
    /// Cached so the (possibly expensive) alpha scan of the parent runs only once.
    pub has_alpha: bool,
}

impl RowSource for RowRange<'_> {
    fn width(&self) -> u32 {
        self.src.width()
    }
    fn height(&self) -> u32 {
        self.y1 - self.y0
    }
    fn read_row(&self, y: u32, out: &mut [u8]) {
        self.src.read_row(self.y0 + y, out);
    }
    fn has_alpha(&self) -> bool {
        self.has_alpha
    }
}

/// zlib / Deflate level for our own (flate2) compressors.
pub(crate) fn flate_level(c: Compression) -> u32 {
    match c {
        Compression::Fast => 3,
        Compression::Best => 9,
    }
}

#[cfg(test)]
pub(crate) mod test_util {
    use std::sync::atomic::AtomicBool;

    /// A noisy test image: every pixel differs, alpha optional, with a uniform band at
    /// `band` (inclusive range of rows) if given.
    pub fn test_image(w: u32, h: u32, alpha: bool, band: Option<(u32, u32)>) -> image::RgbaImage {
        image::RgbaImage::from_fn(w, h, |x, y| {
            if let Some((b0, b1)) = band {
                if y >= b0 && y <= b1 {
                    return image::Rgba([250, 250, 250, 255]);
                }
            }
            let v = x.wrapping_mul(31) ^ y.wrapping_mul(17) ^ (x * y);
            let a = if alpha {
                (v.wrapping_mul(7) % 256) as u8
            } else {
                255
            };
            image::Rgba([v as u8, (v >> 3) as u8, (y % 251) as u8, a])
        })
    }

    pub fn no_progress(_: f32) {}

    pub fn not_cancelled() -> AtomicBool {
        AtomicBool::new(false)
    }
}

#[cfg(test)]
mod tests {
    use super::test_util::*;
    use super::*;

    #[test]
    fn cancel_before_export_leaves_nothing() {
        let img = test_image(10, 40, false, None);
        let dir = tempfile::tempdir().unwrap();
        let cancel = AtomicBool::new(true);
        for (fmt, name) in [
            (Format::Png, "a.png"),
            (Format::PngSlices, "slices"),
            (Format::Tiff, "a.tif"),
            (Format::Pdf, "a.pdf"),
        ] {
            let p = dir.path().join(name);
            let r = export(
                &img,
                fmt,
                &p,
                &ExportOptions::default(),
                &no_progress,
                &cancel,
            );
            let err = r.expect_err("cancelled export must fail");
            assert!(err.to_string().contains("cancelled"), "{fmt:?}: {err}");
            assert!(!p.exists(), "{fmt:?} left {p:?}");
        }
    }

    #[test]
    fn cancel_mid_export_deletes_partial_file() {
        // Cancel from inside the progress callback after the first strip.
        // Tall enough for several parallel batches of strips (TIFF, PDF) and many slices.
        let img = test_image(16, STRIP_ROWS * 40 + 5, false, None);
        let dir = tempfile::tempdir().unwrap();
        for (fmt, name) in [
            (Format::Png, "a.png"),
            (Format::PngSlices, "slices"),
            (Format::Tiff, "a.tif"),
            (Format::Pdf, "a.pdf"),
        ] {
            let cancel = AtomicBool::new(false);
            let p = dir.path().join(name);
            let opts = ExportOptions {
                compression: Compression::Fast,
                slice_rows: 300,
            };
            let progress = |f: f32| {
                if f > 0.0 {
                    cancel.store(true, Ordering::Relaxed);
                }
            };
            let r = export(&img, fmt, &p, &opts, &progress, &cancel);
            assert!(r.is_err(), "{fmt:?} should have been cancelled");
            assert!(!p.exists(), "{fmt:?} left {p:?}");
        }
    }

    /// A procedurally generated 2,500 x 150,000 "page" that occupies no memory itself, so
    /// the process's peak memory measures the exporter alone.
    struct SyntheticPage;

    impl RowSource for SyntheticPage {
        fn width(&self) -> u32 {
            2500
        }
        fn height(&self) -> u32 {
            150_000
        }
        fn read_row(&self, y: u32, out: &mut [u8]) {
            for (x, p) in out.chunks_exact_mut(4).enumerate() {
                let x = x as u32;
                // White background with "text lines" of noisy pixels.
                let v = if y % 40 < 12 && x % 600 < 500 {
                    (x.wrapping_mul(2_654_435_761) ^ y.wrapping_mul(40_503)) >> 24
                } else {
                    255
                };
                p.copy_from_slice(&[v as u8, v as u8, (v / 2 + 100) as u8, 255]);
            }
        }
    }

    /// Peak private bytes (commit) and peak working set of this process, in MB.
    fn peak_memory_mb() -> (f64, f64) {
        use windows::Win32::System::ProcessStatus::{
            GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
        };
        use windows::Win32::System::Threading::GetCurrentProcess;
        let mut c = PROCESS_MEMORY_COUNTERS::default();
        let cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
        // SAFETY: plain out-parameter of the right size.
        unsafe { GetProcessMemoryInfo(GetCurrentProcess(), &mut c, cb) }.unwrap();
        let mb = |b: usize| b as f64 / (1024.0 * 1024.0);
        (mb(c.PeakPagefileUsage), mb(c.PeakWorkingSetSize))
    }

    /// Run one at a time in release mode, e.g.
    /// `cargo test --release --lib export::tests::memory_tiff -- --ignored --nocapture`
    fn memory_check(format: Format, name: &str) {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join(name);
        let cancel = not_cancelled();
        let t = std::time::Instant::now();
        let r = export(
            &SyntheticPage,
            format,
            &p,
            &ExportOptions::default(),
            &no_progress,
            &cancel,
        )
        .unwrap();
        let size: u64 = r
            .files
            .iter()
            .map(|f| std::fs::metadata(f).unwrap().len())
            .sum();
        let (private, ws) = peak_memory_mb();
        println!(
            "{format:?}: 2500x150000 in {:.1?}, {} file(s), {:.1} MB on disk; peak private {private:.0} MB, \
             peak working set {ws:.0} MB",
            t.elapsed(),
            r.files.len(),
            size as f64 / 1e6
        );
        assert!(private < 300.0 && ws < 300.0);
        if format == Format::Png {
            verify_png_streaming(&SyntheticPage, &p);
        }
    }

    /// Decodes a (huge) PNG row by row and compares it to the source.
    fn verify_png_streaming(src: &dyn RowSource, p: &Path) {
        let f = std::io::BufReader::new(std::fs::File::open(p).unwrap());
        let mut reader = ::png::Decoder::new_with_limits(f, ::png::Limits { bytes: 1 << 30 })
            .read_info()
            .unwrap();
        assert_eq!(reader.info().color_type, ::png::ColorType::Rgb);
        let mut want = vec![0u8; src.width() as usize * 4];
        let mut y = 0;
        while let Some(row) = reader.next_row().unwrap() {
            src.read_row(y, &mut want);
            let rgb: Vec<u8> = want
                .chunks_exact(4)
                .flat_map(|p| [p[0], p[1], p[2]])
                .collect();
            assert_eq!(row.data(), &rgb[..], "row {y}");
            y += 1;
        }
        assert_eq!(y, src.height());
        println!("PNG verified row by row: {y} rows identical");
    }

    #[test]
    #[ignore]
    fn memory_png() {
        memory_check(Format::Png, "m.png");
    }

    #[test]
    #[ignore]
    fn memory_slices() {
        memory_check(Format::PngSlices, "m");
    }

    #[test]
    #[ignore]
    fn memory_tiff() {
        memory_check(Format::Tiff, "m.tif");
    }

    #[test]
    #[ignore]
    fn memory_pdf() {
        memory_check(Format::Pdf, "m.pdf");
    }

    #[test]
    fn pixel_layouts() {
        let row = [10u8, 20, 30, 255, 100, 150, 200, 0, 0, 0, 0, 128];
        let mut out = Vec::new();
        PixelLayout::Rgb.push_row(&row, &mut out);
        assert_eq!(out, [10, 20, 30, 100, 150, 200, 0, 0, 0]);
        out.clear();
        PixelLayout::RgbOnWhite.push_row(&row, &mut out);
        assert_eq!(out, [10, 20, 30, 255, 255, 255, 127, 127, 127]);
        out.clear();
        PixelLayout::Rgba.push_row(&row, &mut out);
        assert_eq!(out, row);
    }
}
