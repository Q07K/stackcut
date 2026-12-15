//! Cutting a tall image into slices (PNG slices and PDF pages), and the PNG slice exporter.

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use anyhow::{Context, Result};

use super::png::write_png_with_layout;
use super::{ExportOptions, ExportReport, PixelLayout, RowRange, check_cancel};
use crate::store::RowSource;

/// Splits `[0, height)` into contiguous, non-overlapping row ranges `(start, end)`
/// (end exclusive), each at most `max_rows` tall.
///
/// Where a cut is needed, the last `max_rows / 10` rows before the hard limit are searched
/// from the bottom up for a row whose pixels are all one colour, so cuts land in gaps
/// between content rather than through text. A uniform row whose next row is also
/// uniform (a cut inside a blank band) is preferred over a lone uniform row; if there is
/// neither, the cut falls at the hard limit.
pub fn plan_slices(src: &dyn RowSource, max_rows: u32) -> Vec<(u32, u32)> {
    let h = src.height();
    let max_rows = max_rows.max(1);
    let window = max_rows / 10;
    let mut scratch = vec![0u8; src.width() as usize * 4];
    let mut uniform = |y: u32| -> bool {
        src.read_row(y, &mut scratch);
        row_is_uniform(&scratch)
    };

    let mut out = Vec::new();
    let mut start = 0u32;
    while start < h {
        if h - start <= max_rows {
            out.push((start, h));
            break;
        }
        let hard_end = start + max_rows; // exclusive; always < h here
        // Candidate: cut after row r, i.e. this slice ends at r + 1. r + 1 > start always
        // holds because r >= hard_end - 1 - window >= start + max_rows*9/10 - 1 >= start.
        let lo = hard_end - 1 - window;
        // flags[i] = uniformity of row lo + i, for rows lo ..= hard_end (one past the
        // window, to judge the neighbour of the bottom candidate; hard_end < h).
        let flags: Vec<bool> = (lo..=hard_end).map(&mut uniform).collect();
        let mut lone = None;
        let mut pair = None;
        for r in (lo..hard_end).rev() {
            let i = (r - lo) as usize;
            if flags[i] {
                if flags[i + 1] {
                    pair = Some(r);
                    break;
                }
                lone.get_or_insert(r);
            }
        }
        let end = pair.or(lone).map_or(hard_end, |r| r + 1);
        out.push((start, end));
        start = end;
    }
    out
}

/// True when every pixel of the RGBA8 row equals the first.
fn row_is_uniform(row: &[u8]) -> bool {
    let (px, _) = row.as_chunks::<4>();
    let Some(first) = px.first() else { return true };
    px.iter().all(|p| p == first)
}

/// File name of slice `index` (0-based): `<stem>_0001.png`, ...
pub(crate) fn slice_file_name(stem: &str, index: usize) -> String {
    format!("{stem}_{:04}.png", index + 1)
}

/// Writes `src` as PNG slices into the folder `path` (created if missing).
pub(crate) fn export_slices(
    src: &dyn RowSource,
    path: &Path,
    opts: &ExportOptions,
    progress: &(dyn Fn(f32) + Sync),
    cancel: &AtomicBool,
) -> Result<ExportReport> {
    let stem = path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .context("the slice folder needs a name")?;
    check_cancel(cancel)?;

    let created_folder = !path.exists();
    std::fs::create_dir_all(path).with_context(|| format!("creating folder {}", path.display()))?;

    let mut report = ExportReport::default();
    let result = write_all_slices(src, path, &stem, opts, progress, cancel, &mut report);
    if let Err(e) = result {
        // Remove what this export wrote (the slice being written already removed itself).
        for f in &report.files {
            let _ = std::fs::remove_file(f);
        }
        if created_folder {
            let _ = std::fs::remove_dir(path);
        }
        return Err(e);
    }
    Ok(report)
}

fn write_all_slices(
    src: &dyn RowSource,
    folder: &Path,
    stem: &str,
    opts: &ExportOptions,
    progress: &(dyn Fn(f32) + Sync),
    cancel: &AtomicBool,
    report: &mut ExportReport,
) -> Result<()> {
    let has_alpha = src.has_alpha();
    let layout = if has_alpha {
        PixelLayout::Rgba
    } else {
        PixelLayout::Rgb
    };
    let plan = plan_slices(src, opts.slice_rows);
    let h = src.height() as f32;

    if let Some(w) = super::png::tall_png_warning(opts.slice_rows.min(src.height())) {
        report.warnings.push(w);
    }

    for (i, &(y0, y1)) in plan.iter().enumerate() {
        check_cancel(cancel)?;
        let file: PathBuf = folder.join(slice_file_name(stem, i));
        let part = RowRange {
            src,
            y0,
            y1,
            has_alpha,
        };
        let slice_progress = |f: f32| progress((y0 as f32 + f * (y1 - y0) as f32) / h);
        write_png_with_layout(
            &part,
            &file,
            opts.compression,
            layout,
            &slice_progress,
            cancel,
        )?;
        report.files.push(file);
    }

    // Slices left over from an earlier, longer export would look like part of this one.
    let next = folder.join(slice_file_name(stem, plan.len()));
    if next.exists() {
        report.warnings.push(format!(
            "The folder already contained more slices from an earlier export (starting at {}); \
             they are not part of this image.",
            next.file_name().unwrap_or_default().to_string_lossy()
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::test_util::*;
    use super::super::{Compression, Format, export};
    use super::*;

    fn assert_cover(plan: &[(u32, u32)], h: u32, max_rows: u32) {
        assert_eq!(plan.first().unwrap().0, 0);
        assert_eq!(plan.last().unwrap().1, h);
        for w in plan.windows(2) {
            assert_eq!(w[0].1, w[1].0, "slices must be contiguous");
        }
        for &(a, b) in plan {
            assert!(
                b > a && b - a <= max_rows,
                "slice {a}..{b} breaks max {max_rows}"
            );
        }
    }

    #[test]
    fn plan_covers_every_row_without_uniform_rows() {
        let img = test_image(20, 1000, false, None);
        for max in [1, 7, 100, 999, 1000, 5000] {
            let plan = plan_slices(&img, max);
            assert_cover(&plan, 1000, max);
        }
        // Noisy image: every cut falls at the hard limit.
        assert_eq!(
            plan_slices(&img, 300),
            vec![(0, 300), (300, 600), (600, 900), (900, 1000)]
        );
    }

    #[test]
    fn plan_prefers_uniform_band_in_window() {
        // max 300 -> window of 30 rows: candidate rows 269..=299. Uniform band 280..=284.
        let img = test_image(20, 700, false, Some((280, 284)));
        let plan = plan_slices(&img, 300);
        assert_cover(&plan, 700, 300);
        // Bottom-most row r of the band whose next row is also uniform is 283 -> end 284.
        assert_eq!(plan[0], (0, 284));
    }

    #[test]
    fn plan_uses_lone_uniform_row() {
        let mut img = test_image(20, 700, false, None);
        for x in 0..20 {
            img.put_pixel(x, 275, image::Rgba([1, 2, 3, 255]));
        }
        let plan = plan_slices(&img, 300);
        assert_eq!(plan[0], (0, 276));
        assert_cover(&plan, 700, 300);
    }

    #[test]
    fn plan_ignores_uniform_rows_outside_window() {
        let img = test_image(20, 700, false, Some((100, 200)));
        assert_eq!(plan_slices(&img, 300)[0], (0, 300));
    }

    #[test]
    fn exported_slices_stack_to_source() {
        for alpha in [false, true] {
            let img = test_image(23, 1000, alpha, Some((560, 565)));
            let dir = tempfile::tempdir().unwrap();
            let folder = dir.path().join("page");
            let opts = ExportOptions {
                compression: Compression::Fast,
                slice_rows: 300,
            };
            let cancel = not_cancelled();
            let report = export(
                &img,
                Format::PngSlices,
                &folder,
                &opts,
                &no_progress,
                &cancel,
            )
            .unwrap();
            assert!(report.files.len() >= 4);
            assert_eq!(report.files[0], folder.join("page_0001.png"));
            let mut stacked = Vec::new();
            for f in &report.files {
                let d = image::open(f).unwrap();
                let expect = if alpha {
                    image::ColorType::Rgba8
                } else {
                    image::ColorType::Rgb8
                };
                assert_eq!(d.color(), expect);
                assert!(d.height() <= 300);
                stacked.extend_from_slice(d.to_rgba8().as_raw());
            }
            assert_eq!(stacked, *img.as_raw(), "alpha={alpha}");
        }
    }
}
