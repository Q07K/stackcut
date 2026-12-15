//! Hand-written, streaming PDF writer: one image slice per page, Flate (lossless).
//!
//! Layout of the file (object numbers are fixed up front from the slice plan, so the
//! page tree can be written first):
//!
//! ```text
//! 1 0 obj  Catalog
//! 2 0 obj  Pages (Kids = every page)
//! 3 0 obj  Info
//! for page i (k = 4 + 4i):
//!   k   0 obj  Page        (MediaBox in points, 1 px = 1 pt unless scaled down)
//!   k+1 0 obj  Contents    ("q W 0 0 H 0 0 cm /Im0 Do Q")
//!   k+2 0 obj  Image       (DeviceRGB, 8 bpc, FlateDecode, /Length k+3 0 R)
//!   k+3 0 obj  the image stream's length (written after the stream, once known)
//! xref, trailer
//! ```
//!
//! Image data is compressed strip by strip and written straight to the file, so not even
//! one page is held in memory; the stream length is an indirect object for that reason.

use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::path::Path;
use std::sync::atomic::AtomicBool;

use anyhow::{Context, Result};

use super::zlib::ParallelZlib;
use super::{
    ExportOptions, ExportReport, PixelLayout, STRIP_ROWS, check_cancel, flate_level, read_rows,
    with_new_file,
};
use crate::store::RowSource;

/// Largest page side allowed by PDF viewers (Acrobat's implementation limit), in units.
pub const MAX_PAGE_UNITS: f64 = 14_400.0;
/// Smallest page side allowed, in units.
pub const MIN_PAGE_UNITS: f64 = 3.0;

/// Page geometry: points per pixel, and the most rows a page may hold.
pub(crate) fn page_geometry(width: u32) -> (f64, u32) {
    if width as f64 > MAX_PAGE_UNITS {
        let scale = MAX_PAGE_UNITS / width as f64;
        // rows * scale <= 14,400  <=>  rows <= width
        (scale, width)
    } else {
        (1.0, MAX_PAGE_UNITS as u32)
    }
}

pub(crate) fn export_pdf(
    src: &dyn RowSource,
    path: &Path,
    opts: &ExportOptions,
    progress: &(dyn Fn(f32) + Sync),
    cancel: &AtomicBool,
) -> Result<ExportReport> {
    let mut report = ExportReport {
        files: vec![path.to_path_buf()],
        warnings: vec![],
    };
    let layout = if src.has_alpha() {
        report.warnings.push(
            "PDF images here have no transparency: transparent pixels were flattened onto white."
                .into(),
        );
        PixelLayout::RgbOnWhite
    } else {
        PixelLayout::Rgb
    };
    let (scale, max_rows) = page_geometry(src.width());
    if scale < 1.0 {
        report.warnings.push(format!(
            "The image is {} px wide, more than a PDF page allows (14,400), so pages are scaled \
             down to fit; the embedded pixels are unchanged.",
            src.width()
        ));
    }
    check_cancel(cancel)?;
    let plan = super::plan_slices(src, opts.slice_rows.min(max_rows));
    let level = flate_level(opts.compression);
    write_pdf_file(
        src, path, &plan, layout, scale, level, STRIP_ROWS, progress, cancel,
    )
    .with_context(|| format!("writing PDF {}", path.display()))?;
    Ok(report)
}

/// A writer that counts the bytes written, for the xref table.
struct Counting<W> {
    inner: W,
    pos: u64,
}

impl<W: Write> Write for Counting<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.inner.write(buf)?;
        self.pos += n as u64;
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

/// Formats a PDF number: integers plainly, otherwise up to 4 decimals (never exponent
/// notation, which PDF does not allow).
fn num(v: f64) -> String {
    if (v - v.round()).abs() < 1e-9 {
        format!("{}", v.round() as i64)
    } else {
        let s = format!("{v:.4}");
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

#[allow(clippy::too_many_arguments)]
fn write_pdf_file(
    src: &dyn RowSource,
    path: &Path,
    plan: &[(u32, u32)],
    layout: PixelLayout,
    scale: f64,
    level: u32,
    strip_rows: u32,
    progress: &(dyn Fn(f32) + Sync),
    cancel: &AtomicBool,
) -> Result<()> {
    with_new_file(path, |file| {
        write_pdf_to(
            file, src, plan, layout, scale, level, strip_rows, progress, cancel,
        )
    })
}

#[allow(clippy::too_many_arguments)]
fn write_pdf_to(
    file: File,
    src: &dyn RowSource,
    plan: &[(u32, u32)],
    layout: PixelLayout,
    scale: f64,
    level: u32,
    strip_rows: u32,
    progress: &(dyn Fn(f32) + Sync),
    cancel: &AtomicBool,
) -> Result<()> {
    let w = src.width();
    let total_rows = src.height() as f32;
    let n_pages = plan.len();
    let size = 4 + 4 * n_pages; // xref entries, including object 0
    let mut offsets = vec![0u64; size];
    let page_obj = |i: usize| 4 + 4 * i;

    let mut out = Counting {
        inner: BufWriter::with_capacity(1 << 20, file),
        pos: 0,
    };

    // Header; the second line marks the file as binary for transfer tools.
    out.write_all(b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n")?;

    offsets[1] = out.pos;
    out.write_all(b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n")?;

    offsets[2] = out.pos;
    let kids: Vec<String> = (0..n_pages)
        .map(|i| format!("{} 0 R", page_obj(i)))
        .collect();
    write!(
        out,
        "2 0 obj\n<< /Type /Pages /Kids [{}] /Count {} >>\nendobj\n",
        kids.join(" "),
        n_pages
    )?;

    offsets[3] = out.pos;
    out.write_all(b"3 0 obj\n<< /Producer (scrollcap) /Creator (scrollcap) >>\nendobj\n")?;

    let mut scratch = vec![0u8; w as usize * 4];
    let row_len = w as usize * layout.bytes_per_pixel();
    let strip_rows = strip_rows.max(1);
    let batch = rayon::current_num_threads().clamp(1, 16) as u32;

    for (i, &(y0, y1)) in plan.iter().enumerate() {
        check_cancel(cancel)?;
        let k = page_obj(i);
        let rows = y1 - y0;
        let (img_w, img_h) = (w as f64 * scale, rows as f64 * scale);
        // Pages must be at least 3 x 3 units; a thinner image sits at the top of the page.
        let (box_w, box_h) = (img_w.max(MIN_PAGE_UNITS), img_h.max(MIN_PAGE_UNITS));
        let (pw, ph, bw, bh) = (num(img_w), num(img_h), num(box_w), num(box_h));
        let ty = num(box_h - img_h);

        offsets[k] = out.pos;
        write!(
            out,
            "{k} 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {bw} {bh}] \
             /Resources << /XObject << /Im0 {} 0 R >> >> /Contents {} 0 R >>\nendobj\n",
            k + 2,
            k + 1
        )?;

        // The image is drawn top row first: the unit square maps its first row to the top.
        let content = format!("q\n{pw} 0 0 {ph} 0 {ty} cm\n/Im0 Do\nQ");
        offsets[k + 1] = out.pos;
        write!(
            out,
            "{} 0 obj\n<< /Length {} >>\nstream\n{content}\nendstream\nendobj\n",
            k + 1,
            content.len()
        )?;

        offsets[k + 2] = out.pos;
        write!(
            out,
            "{} 0 obj\n<< /Type /XObject /Subtype /Image /Width {w} /Height {rows} \
             /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /FlateDecode /Length {} 0 R >>\n\
             stream\n",
            k + 2,
            k + 3
        )?;
        let stream_start = out.pos;
        let mut z = ParallelZlib::start(&mut out, level)?;
        let mut y = y0;
        while y < y1 {
            check_cancel(cancel)?;
            let batch_end = (y + strip_rows * batch).min(y1);
            let mut chunks = Vec::new();
            let mut s = y;
            while s < batch_end {
                check_cancel(cancel)?;
                let e = (s + strip_rows).min(batch_end);
                let mut buf = Vec::with_capacity((e - s) as usize * row_len);
                read_rows(src, s, e, layout, &mut scratch, &mut buf);
                chunks.push(buf);
                s = e;
            }
            z.write_chunks(&mut out, &chunks, batch_end == y1)?;
            y = batch_end;
            progress(y as f32 / total_rows);
        }
        z.finish(&mut out)?;
        let stream_len = out.pos - stream_start;
        out.write_all(b"\nendstream\nendobj\n")?;

        offsets[k + 3] = out.pos;
        write!(out, "{} 0 obj\n{stream_len}\nendobj\n", k + 3)?;
    }

    // Cross-reference table: every entry is exactly 20 bytes ("nnnnnnnnnn ggggg n\r\n").
    let xref_pos = out.pos;
    write!(out, "xref\n0 {size}\n0000000000 65535 f\r\n")?;
    for &o in &offsets[1..] {
        write!(out, "{o:010} 00000 n\r\n")?;
    }
    write!(
        out,
        "trailer\n<< /Size {size} /Root 1 0 R /Info 3 0 R >>\nstartxref\n{xref_pos}\n%%EOF\n"
    )?;
    out.flush().context("flushing file")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::test_util::*;
    use super::super::{Compression, Format, export, plan_slices};
    use super::*;
    use std::io::Read;

    fn find(hay: &[u8], needle: &[u8], from: usize) -> Option<usize> {
        hay[from..]
            .windows(needle.len())
            .position(|w| w == needle)
            .map(|p| p + from)
    }

    fn rfind(hay: &[u8], needle: &[u8]) -> Option<usize> {
        hay.windows(needle.len()).rposition(|w| w == needle)
    }

    /// Reads the integer right after `key` in `text`.
    fn int_after(text: &str, key: &str) -> u64 {
        let i = text
            .find(key)
            .unwrap_or_else(|| panic!("{key} missing in {text}"))
            + key.len();
        text[i..]
            .trim_start()
            .split(|c: char| !c.is_ascii_digit())
            .next()
            .unwrap()
            .parse()
            .unwrap()
    }

    struct Parsed {
        /// Object number -> byte offset.
        offsets: Vec<u64>,
        pages: usize,
        /// (width, height, inflated RGB) of each image, in page order.
        images: Vec<(u32, u32, Vec<u8>)>,
        media_boxes: Vec<String>,
    }

    /// Minimal parser for the PDFs this module writes; checks structure as it goes.
    fn parse(pdf: &[u8]) -> Parsed {
        assert!(pdf.starts_with(b"%PDF-1.4\n"));
        assert!(pdf.ends_with(b"%%EOF\n"));
        let sx = rfind(pdf, b"startxref\n").unwrap() + 10;
        let xref_pos: usize = std::str::from_utf8(&pdf[sx..])
            .unwrap()
            .lines()
            .next()
            .unwrap()
            .parse()
            .unwrap();
        assert!(pdf[xref_pos..].starts_with(b"xref\n0 "));
        let header_end = find(pdf, b"\n", xref_pos + 5).unwrap() + 1;
        let size: usize = std::str::from_utf8(&pdf[xref_pos + 7..header_end - 1])
            .unwrap()
            .parse()
            .unwrap();
        let table = &pdf[header_end..header_end + 20 * size];
        assert_eq!(&table[..20], b"0000000000 65535 f\r\n");
        let mut offsets = vec![0u64];
        for i in 1..size {
            let e = &table[20 * i..20 * i + 20];
            assert_eq!(&e[10..], b" 00000 n\r\n", "entry {i}");
            let o: u64 = std::str::from_utf8(&e[..10]).unwrap().parse().unwrap();
            let tag = format!("{i} 0 obj\n");
            assert!(
                pdf[o as usize..].starts_with(tag.as_bytes()),
                "xref entry {i} -> {o} is not '{i} 0 obj'"
            );
            offsets.push(o);
        }
        assert!(pdf[header_end + 20 * size..].starts_with(b"trailer\n"));

        let obj_text = |n: usize| -> String {
            let o = offsets[n] as usize;
            let end = find(pdf, b"endobj", o).unwrap();
            let stream = find(pdf, b"stream\n", o).filter(|&s| s < end);
            String::from_utf8_lossy(&pdf[o..stream.unwrap_or(end)]).into_owned()
        };
        let pages_obj = obj_text(2);
        let count = int_after(&pages_obj, "/Count") as usize;

        let mut pages = 0;
        let mut images = Vec::new();
        let mut media_boxes = Vec::new();
        for n in 1..size {
            let t = obj_text(n);
            if t.contains("/Type /Page ") {
                pages += 1;
                let mb = t.find("/MediaBox [").unwrap() + 11;
                media_boxes.push(t[mb..mb + t[mb..].find(']').unwrap()].to_string());
            }
            if t.contains("/Subtype /Image") {
                assert!(
                    t.contains("/ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /FlateDecode")
                );
                let w = int_after(&t, "/Width") as u32;
                let h = int_after(&t, "/Height") as u32;
                let len_obj = int_after(&t, "/Length") as usize;
                let len: usize = obj_text(len_obj)
                    .lines()
                    .nth(1)
                    .unwrap()
                    .trim()
                    .parse()
                    .unwrap();
                let s = find(pdf, b"stream\n", offsets[n] as usize).unwrap() + 7;
                assert!(
                    pdf[s + len..].starts_with(b"\nendstream"),
                    "/Length of obj {n} is wrong"
                );
                let mut rgb = Vec::new();
                flate2::read::ZlibDecoder::new(&pdf[s..s + len])
                    .read_to_end(&mut rgb)
                    .unwrap();
                images.push((w, h, rgb));
            }
        }
        assert_eq!(count, pages);
        Parsed {
            offsets,
            pages,
            images,
            media_boxes,
        }
    }

    fn expected_rgb(img: &image::RgbaImage, y0: u32, y1: u32, layout: PixelLayout) -> Vec<u8> {
        let mut out = Vec::new();
        let mut scratch = vec![0u8; img.width() as usize * 4];
        read_rows(img, y0, y1, layout, &mut scratch, &mut out);
        out
    }

    #[test]
    fn three_page_pdf_round_trip() {
        let img = test_image(41, 700, false, Some((290, 295)));
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("x.pdf");
        let plan = plan_slices(&img, 300);
        assert_eq!(plan.len(), 3);
        let cancel = not_cancelled();
        // Tiny strips so each page stream is many parallel chunks spliced together.
        write_pdf_file(
            &img,
            &p,
            &plan,
            PixelLayout::Rgb,
            1.0,
            6,
            13,
            &no_progress,
            &cancel,
        )
        .unwrap();

        let pdf = std::fs::read(&p).unwrap();
        let parsed = parse(&pdf);
        assert_eq!(parsed.pages, 3);
        assert_eq!(parsed.offsets.len(), 4 + 4 * 3);
        for (i, &(y0, y1)) in plan.iter().enumerate() {
            let (w, h, rgb) = &parsed.images[i];
            assert_eq!((*w, *h), (41, y1 - y0));
            assert_eq!(
                *rgb,
                expected_rgb(&img, y0, y1, PixelLayout::Rgb),
                "page {i}"
            );
            assert_eq!(parsed.media_boxes[i], format!("0 0 41 {}", y1 - y0));
        }
    }

    #[test]
    fn pdf_export_api_flattens_alpha_with_warning() {
        let img = test_image(17, 500, true, None);
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a.pdf");
        let cancel = not_cancelled();
        let opts = ExportOptions {
            compression: Compression::Best,
            slice_rows: 200,
        };
        let r = export(&img, Format::Pdf, &p, &opts, &no_progress, &cancel).unwrap();
        assert_eq!(r.warnings.len(), 1, "{:?}", r.warnings);
        let parsed = parse(&std::fs::read(&p).unwrap());
        assert_eq!(parsed.pages, 3);
        let all: Vec<u8> = parsed
            .images
            .iter()
            .flat_map(|(_, _, d)| d.clone())
            .collect();
        assert_eq!(all, expected_rgb(&img, 0, 500, PixelLayout::RgbOnWhite));
    }

    #[test]
    fn wide_image_scales_page_not_pixels() {
        let img = test_image(20_000, 30, false, None);
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("wide.pdf");
        let cancel = not_cancelled();
        let r = export(
            &img,
            Format::Pdf,
            &p,
            &ExportOptions::default(),
            &no_progress,
            &cancel,
        )
        .unwrap();
        assert_eq!(r.warnings.len(), 1);
        let parsed = parse(&std::fs::read(&p).unwrap());
        assert_eq!(parsed.media_boxes, vec!["0 0 14400 21.6".to_string()]);
        assert_eq!(parsed.images[0].0, 20_000);
        assert_eq!(
            parsed.images[0].2,
            expected_rgb(&img, 0, 30, PixelLayout::Rgb)
        );
    }

    #[test]
    fn thin_page_gets_minimum_size_and_image_at_top() {
        let img = test_image(20, 2, false, None);
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("thin.pdf");
        let cancel = not_cancelled();
        export(
            &img,
            Format::Pdf,
            &p,
            &ExportOptions::default(),
            &no_progress,
            &cancel,
        )
        .unwrap();
        let pdf = std::fs::read(&p).unwrap();
        let parsed = parse(&pdf);
        assert_eq!(parsed.media_boxes, vec!["0 0 20 3".to_string()]);
        assert!(find(&pdf, b"q\n20 0 0 2 0 1 cm\n/Im0 Do\nQ", 0).is_some());
        assert_eq!(
            parsed.images[0].2,
            expected_rgb(&img, 0, 2, PixelLayout::Rgb)
        );
    }

    #[test]
    fn zero_slice_rows_is_rejected() {
        let img = test_image(5, 5, false, None);
        let dir = tempfile::tempdir().unwrap();
        let cancel = not_cancelled();
        let opts = ExportOptions {
            compression: Compression::Fast,
            slice_rows: 0,
        };
        for (fmt, name) in [(Format::Pdf, "z.pdf"), (Format::PngSlices, "z")] {
            let p = dir.path().join(name);
            assert!(export(&img, fmt, &p, &opts, &no_progress, &cancel).is_err());
            assert!(!p.exists());
        }
    }

    #[test]
    fn geometry_caps_rows() {
        assert_eq!(page_geometry(2500), (1.0, 14_400));
        let (s, rows) = page_geometry(28_800);
        assert_eq!((s, rows), (0.5, 28_800));
        assert!(rows as f64 * s <= MAX_PAGE_UNITS);
        assert_eq!(num(21.6), "21.6");
        assert_eq!(num(14400.0), "14400");
        assert_eq!(num(1.0 / 3.0), "0.3333");
    }
}
