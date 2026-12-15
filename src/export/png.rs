//! Streaming PNG writer.
//!
//! Rows go through the `png` crate's `StreamWriter` a strip at a time; the encoder keeps
//! only a couple of scanlines plus its deflate state, so memory does not grow with height.

use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;
use std::sync::atomic::AtomicBool;

use anyhow::{Context, Result};

use super::{
    Compression, ExportOptions, ExportReport, PixelLayout, STRIP_ROWS, check_cancel, read_rows,
    with_new_file,
};
use crate::store::RowSource;

/// libpng (and so many viewers built on it) rejects images taller than this by default.
pub const LIBPNG_DEFAULT_MAX_ROWS: u32 = 1_000_000;

pub(crate) fn tall_png_warning(height: u32) -> Option<String> {
    (height > LIBPNG_DEFAULT_MAX_ROWS).then(|| {
        format!(
            "The PNG is {height} rows tall: libpng-based viewers refuse PNGs over 1,000,000 rows \
             by default. Consider PNG slices."
        )
    })
}

pub(crate) fn export_png(
    src: &dyn RowSource,
    path: &Path,
    opts: &ExportOptions,
    progress: &(dyn Fn(f32) + Sync),
    cancel: &AtomicBool,
) -> Result<ExportReport> {
    write_png(src, path, opts.compression, progress, cancel)?;
    let mut report = ExportReport {
        files: vec![path.to_path_buf()],
        warnings: vec![],
    };
    report.warnings.extend(tall_png_warning(src.height()));
    Ok(report)
}

/// Writes `src` as one PNG at `path` (RGB8, or RGBA8 if `src.has_alpha()`), streaming.
/// The file is deleted if writing fails or is cancelled.
pub fn write_png(
    src: &dyn RowSource,
    path: &Path,
    compression: Compression,
    progress: &(dyn Fn(f32) + Sync),
    cancel: &AtomicBool,
) -> Result<()> {
    let layout = if src.has_alpha() {
        PixelLayout::Rgba
    } else {
        PixelLayout::Rgb
    };
    write_png_with_layout(src, path, compression, layout, progress, cancel)
}

/// Like [`write_png`] with the colour layout already decided (slices share one layout and
/// must not re-scan the source for alpha).
pub(crate) fn write_png_with_layout(
    src: &dyn RowSource,
    path: &Path,
    compression: Compression,
    layout: PixelLayout,
    progress: &(dyn Fn(f32) + Sync),
    cancel: &AtomicBool,
) -> Result<()> {
    check_cancel(cancel)?;
    let (w, h) = (src.width(), src.height());
    anyhow::ensure!(w > 0 && h > 0, "image is empty ({w} x {h})");
    with_new_file(path, |file| {
        write_png_inner(src, file, compression, layout, progress, cancel)
    })
    .with_context(|| format!("writing PNG {}", path.display()))
}

fn write_png_inner(
    src: &dyn RowSource,
    file: File,
    compression: Compression,
    layout: PixelLayout,
    progress: &(dyn Fn(f32) + Sync),
    cancel: &AtomicBool,
) -> Result<()> {
    let (w, h) = (src.width(), src.height());
    debug_assert!(
        layout != PixelLayout::RgbOnWhite,
        "PNG keeps alpha; never flatten"
    );

    let mut out = BufWriter::with_capacity(1 << 20, file);
    {
        let mut enc = ::png::Encoder::new(&mut out, w, h);
        enc.set_color(match layout {
            PixelLayout::Rgba => ::png::ColorType::Rgba,
            _ => ::png::ColorType::Rgb,
        });
        enc.set_depth(::png::BitDepth::Eight);
        enc.set_compression(match compression {
            Compression::Fast => ::png::Compression::Fast,
            Compression::Best => ::png::Compression::High,
        });
        let mut writer = enc.write_header().context("writing PNG header")?;
        // Larger IDAT chunks than the 4 KiB default: fewer chunk headers, same pixels.
        let mut stream = writer
            .stream_writer_with_size(1 << 20)
            .context("starting PNG stream")?;

        let mut scratch = vec![0u8; w as usize * 4];
        let mut buf =
            Vec::with_capacity(STRIP_ROWS as usize * w as usize * layout.bytes_per_pixel());
        let mut y = 0;
        while y < h {
            check_cancel(cancel)?;
            let y1 = (y + STRIP_ROWS).min(h);
            buf.clear();
            read_rows(src, y, y1, layout, &mut scratch, &mut buf);
            stream.write_all(&buf).context("writing PNG rows")?;
            y = y1;
            progress(y as f32 / h as f32);
        }
        stream.finish().context("finishing PNG stream")?;
        writer.finish().context("finishing PNG")?;
    }
    out.flush().context("flushing file")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::test_util::*;
    use super::*;

    fn round_trip(alpha: bool, compression: Compression) {
        let img = test_image(37, 600, alpha, None);
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("x.png");
        let cancel = not_cancelled();
        write_png(&img, &p, compression, &no_progress, &cancel).unwrap();
        let back = image::open(&p).unwrap();
        if alpha {
            assert_eq!(back.color(), image::ColorType::Rgba8);
            assert_eq!(back.to_rgba8().as_raw(), img.as_raw());
        } else {
            assert_eq!(back.color(), image::ColorType::Rgb8);
            let expected = image::DynamicImage::ImageRgba8(img).to_rgb8();
            assert_eq!(back.to_rgb8().as_raw(), expected.as_raw());
        }
    }

    #[test]
    fn png_round_trip_rgb() {
        round_trip(false, Compression::Fast);
        round_trip(false, Compression::Best);
    }

    #[test]
    fn png_round_trip_rgba() {
        round_trip(true, Compression::Fast);
        round_trip(true, Compression::Best);
    }

    #[test]
    fn tall_warning_threshold() {
        assert!(tall_png_warning(1_000_000).is_none());
        assert!(tall_png_warning(1_000_001).is_some());
    }
}
