//! Streaming TIFF writer (Deflate, horizontal predictor, BigTIFF for huge images).
//!
//! Why not `tiff::encoder::ImageEncoder::write_strip`? In tiff 0.11.3 the compressor is
//! only switched on inside `ImageEncoder::write_data` (whole image in one slice);
//! `write_strip` writes the strip *uncompressed* while the Compression tag still says
//! Deflate, which yields a corrupt file, and the writer that holds the compressor is
//! private. `write_data` needs the whole image in memory, which we cannot afford.
//!
//! So this module compresses each strip itself (flate2 zlib, strips in parallel with
//! rayon), streams the compressed bytes to the file through the crate's low-level
//! `DirectoryEncoder::write_data` (bytes pass straight through to the `BufWriter`), and
//! writes the IFD tags itself at the end. Memory: one batch of strips (raw + compressed)
//! plus two small offset tables.

use std::io::{BufWriter, Write};
use std::path::Path;
use std::sync::atomic::AtomicBool;

use ::tiff::encoder::{Rational, TiffEncoder, TiffKind, TiffKindBig, TiffKindStandard};
use ::tiff::tags::Tag;
use anyhow::{Context, Result, anyhow};
use flate2::write::ZlibEncoder;
use rayon::prelude::*;

use super::{
    ExportOptions, ExportReport, PixelLayout, STRIP_ROWS, check_cancel, flate_level, read_rows,
    with_new_file,
};
use crate::store::RowSource;

/// Classic TIFF addresses at most 4 GiB; switch to BigTIFF well before that.
pub const BIGTIFF_THRESHOLD: u64 = 3584 * 1024 * 1024; // 3.5 GiB uncompressed

pub(crate) fn export_tiff(
    src: &dyn RowSource,
    path: &Path,
    opts: &ExportOptions,
    progress: &(dyn Fn(f32) + Sync),
    cancel: &AtomicBool,
) -> Result<ExportReport> {
    let layout = if src.has_alpha() {
        PixelLayout::Rgba
    } else {
        PixelLayout::Rgb
    };
    let raw = src.width() as u64 * src.height() as u64 * layout.bytes_per_pixel() as u64;
    let big = raw > BIGTIFF_THRESHOLD;
    let level = flate_level(opts.compression);
    check_cancel(cancel)?;
    write_tiff_file(src, path, layout, big, level, STRIP_ROWS, progress, cancel)
        .with_context(|| format!("writing TIFF {}", path.display()))?;

    let mut report = ExportReport {
        files: vec![path.to_path_buf()],
        warnings: vec![],
    };
    if big {
        report.warnings.push(
            "The image is larger than 3.5 GiB uncompressed, so it was saved as BigTIFF. Some \
             viewers (including Windows Photos) cannot open BigTIFF files."
                .into(),
        );
    }
    Ok(report)
}

#[allow(clippy::too_many_arguments)]
fn write_tiff_file(
    src: &dyn RowSource,
    path: &Path,
    layout: PixelLayout,
    big: bool,
    level: u32,
    strip_rows: u32,
    progress: &(dyn Fn(f32) + Sync),
    cancel: &AtomicBool,
) -> Result<()> {
    with_new_file(path, |file| {
        let mut out = BufWriter::with_capacity(1 << 20, file);
        if big {
            let enc = TiffEncoder::new_big(&mut out).map_err(tiff_err)?;
            write_tiff_kind::<_, TiffKindBig>(
                enc, src, layout, level, strip_rows, progress, cancel,
            )?;
        } else {
            let enc = TiffEncoder::new(&mut out).map_err(tiff_err)?;
            write_tiff_kind::<_, TiffKindStandard>(
                enc, src, layout, level, strip_rows, progress, cancel,
            )?;
        }
        out.flush().context("flushing file")?;
        Ok(())
    })
}

fn tiff_err(e: ::tiff::TiffError) -> anyhow::Error {
    anyhow!("TIFF encoder: {e}")
}

fn write_tiff_kind<W: Write + std::io::Seek, K: TiffKind>(
    mut enc: TiffEncoder<W, K>,
    src: &dyn RowSource,
    layout: PixelLayout,
    level: u32,
    strip_rows: u32,
    progress: &(dyn Fn(f32) + Sync),
    cancel: &AtomicBool,
) -> Result<()> {
    let (w, h) = (src.width(), src.height());
    let spp = layout.bytes_per_pixel(); // samples per pixel, 8 bits each
    let row_len = w as usize * spp;
    let strip_rows = strip_rows.max(1);
    let strip_count = h.div_ceil(strip_rows) as usize;
    // Strips compressed together in parallel; bounds memory to `batch` raw strips.
    let batch = rayon::current_num_threads().clamp(1, 16);

    let mut dir = enc.image_directory().map_err(tiff_err)?;
    let mut offsets: Vec<K::OffsetType> = Vec::with_capacity(strip_count);
    let mut counts: Vec<K::OffsetType> = Vec::with_capacity(strip_count);
    let mut scratch = vec![0u8; w as usize * 4];

    let mut strip = 0usize;
    while strip < strip_count {
        check_cancel(cancel)?;
        let n = batch.min(strip_count - strip);
        // Read the batch sequentially (RowSource reads are cheap memcpys).
        let raws: Vec<Vec<u8>> = (strip..strip + n)
            .map(|s| {
                let y0 = s as u32 * strip_rows;
                let y1 = (y0 + strip_rows).min(h);
                let mut buf = Vec::with_capacity((y1 - y0) as usize * row_len);
                read_rows(src, y0, y1, layout, &mut scratch, &mut buf);
                buf
            })
            .collect();
        let packed: Vec<Vec<u8>> = raws
            .into_par_iter()
            .map(|mut raw| -> Result<Vec<u8>> {
                check_cancel(cancel)?; // per strip, not just per batch
                horizontal_predict(&mut raw, row_len, spp);
                let level = flate2::Compression::new(level);
                let mut z = ZlibEncoder::new(Vec::with_capacity(raw.len() / 3), level);
                z.write_all(&raw).context("compressing strip")?;
                z.finish().context("compressing strip")
            })
            .collect::<Result<_>>()?;
        for p in &packed {
            let offset = dir.write_data(&p[..]).map_err(tiff_err)?;
            offsets.push(K::convert_offset(offset).map_err(tiff_err)?);
            counts.push(K::convert_offset(p.len() as u64).map_err(tiff_err)?);
        }
        strip += n;
        progress((strip as u64 * strip_rows as u64).min(h as u64) as f32 / h as f32);
    }

    let bits = vec![8u16; spp];
    dir.write_tag(Tag::ImageWidth, w).map_err(tiff_err)?;
    dir.write_tag(Tag::ImageLength, h).map_err(tiff_err)?;
    dir.write_tag(Tag::BitsPerSample, &bits[..])
        .map_err(tiff_err)?;
    dir.write_tag(Tag::Compression, 8u16).map_err(tiff_err)?; // Adobe Deflate
    dir.write_tag(Tag::PhotometricInterpretation, 2u16)
        .map_err(tiff_err)?; // RGB
    dir.write_tag(Tag::StripOffsets, K::convert_slice(&offsets))
        .map_err(tiff_err)?;
    dir.write_tag(Tag::SamplesPerPixel, spp as u16)
        .map_err(tiff_err)?;
    dir.write_tag(Tag::RowsPerStrip, strip_rows)
        .map_err(tiff_err)?;
    dir.write_tag(Tag::StripByteCounts, K::convert_slice(&counts))
        .map_err(tiff_err)?;
    dir.write_tag(Tag::XResolution, Rational { n: 72, d: 1 })
        .map_err(tiff_err)?;
    dir.write_tag(Tag::YResolution, Rational { n: 72, d: 1 })
        .map_err(tiff_err)?;
    dir.write_tag(Tag::PlanarConfiguration, 1u16)
        .map_err(tiff_err)?; // chunky
    dir.write_tag(Tag::ResolutionUnit, 2u16).map_err(tiff_err)?; // inch
    dir.write_tag(Tag::Software, "scrollcap")
        .map_err(tiff_err)?;
    dir.write_tag(Tag::Predictor, 2u16).map_err(tiff_err)?; // horizontal differencing
    if layout == PixelLayout::Rgba {
        dir.write_tag(Tag::ExtraSamples, &[2u16][..])
            .map_err(tiff_err)?; // unassociated alpha
    }
    dir.write_tag(Tag::SampleFormat, &vec![1u16; spp][..])
        .map_err(tiff_err)?; // unsigned int
    dir.finish().map_err(tiff_err)?;
    Ok(())
}

/// TIFF Predictor 2 for 8-bit samples: each sample becomes the difference to the same
/// sample of the previous pixel in the row. Exactly reversible; makes flat screenshot
/// areas compress far better.
fn horizontal_predict(buf: &mut [u8], row_len: usize, spp: usize) {
    for row in buf.chunks_exact_mut(row_len) {
        for i in (spp..row.len()).rev() {
            row[i] = row[i].wrapping_sub(row[i - spp]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_util::*;
    use std::fs::File;
    use super::super::{Compression, Format, export};
    use super::*;

    fn decode_with_tiff_crate(p: &Path) -> (u32, u32, ::tiff::ColorType, Vec<u8>) {
        let f = std::io::BufReader::new(File::open(p).unwrap());
        let mut d = ::tiff::decoder::Decoder::new(f).unwrap();
        let (w, h) = d.dimensions().unwrap();
        let ct = d.colortype().unwrap();
        let data = match d.read_image().unwrap() {
            ::tiff::decoder::DecodingResult::U8(v) => v,
            _ => panic!("expected 8-bit samples"),
        };
        (w, h, ct, data)
    }

    fn round_trip(alpha: bool, strip_rows: u32, big: bool) {
        let img = test_image(29, 300, alpha, Some((100, 120)));
        let layout = if alpha {
            PixelLayout::Rgba
        } else {
            PixelLayout::Rgb
        };
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("x.tif");
        let cancel = not_cancelled();
        write_tiff_file(&img, &p, layout, big, 6, strip_rows, &no_progress, &cancel).unwrap();

        let (w, h, ct, data) = decode_with_tiff_crate(&p);
        assert_eq!((w, h), (29, 300));
        let mut expected = Vec::new();
        let mut scratch = vec![0u8; 29 * 4];
        read_rows(&img, 0, 300, layout, &mut scratch, &mut expected);
        assert_eq!(
            ct,
            if alpha {
                ::tiff::ColorType::RGBA(8)
            } else {
                ::tiff::ColorType::RGB(8)
            }
        );
        assert_eq!(data, expected);

        // And through the `image` crate, which most viewers-in-Rust use.
        let back = image::open(&p).unwrap();
        assert_eq!(back.to_rgba8().as_raw().len(), img.as_raw().len());
        if alpha {
            assert_eq!(back.to_rgba8().as_raw(), img.as_raw());
        }
    }

    #[test]
    fn tiff_round_trip_rgb_multi_strip() {
        round_trip(false, 7, false); // 43 strips, several parallel batches
    }

    #[test]
    fn tiff_round_trip_rgba_multi_strip() {
        round_trip(true, 64, false);
    }

    #[test]
    fn tiff_round_trip_single_strip() {
        round_trip(false, 1000, false);
    }

    #[test]
    fn bigtiff_round_trip() {
        round_trip(false, 50, true);
        round_trip(true, 50, true);
    }

    /// Documents why this module does not use `ImageEncoder::write_strip`: in tiff 0.11.3
    /// it writes strips uncompressed under a Deflate tag. If this starts failing after a
    /// tiff upgrade, the crate was fixed and the workaround could be dropped.
    #[test]
    fn tiff_crate_write_strip_ignores_compression() {
        use ::tiff::encoder::{Compression as TC, DeflateLevel, colortype::RGB8};
        let data: Vec<u8> = (0..64 * 64 * 3).map(|i| (i % 7) as u8).collect();
        let mut buf = std::io::Cursor::new(Vec::new());
        {
            let mut enc = TiffEncoder::new(&mut buf)
                .unwrap()
                .with_compression(TC::Deflate(DeflateLevel::Fast));
            let mut img = enc.new_image::<RGB8>(64, 64).unwrap();
            img.rows_per_strip(16).unwrap();
            let mut i = 0;
            while img.next_strip_sample_count() > 0 {
                let n = img.next_strip_sample_count() as usize;
                img.write_strip(&data[i..i + n]).unwrap();
                i += n;
            }
            img.finish().unwrap();
        }
        let file = buf.into_inner();
        // Raw samples are in the file verbatim (no compression happened)...
        assert!(file.windows(1024).any(|w| w == &data[..1024]));
        // ...so a decoder, believing the tag, fails or returns wrong pixels.
        let decoded = ::tiff::decoder::Decoder::new(std::io::Cursor::new(&file))
            .and_then(|mut d| d.read_image());
        assert!(!matches!(decoded, Ok(::tiff::decoder::DecodingResult::U8(ref v)) if *v == data));
    }

    #[test]
    fn tiff_export_api() {
        let img = test_image(10, 600, false, None);
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("y.tiff");
        let cancel = not_cancelled();
        let opts = super::super::ExportOptions {
            compression: Compression::Best,
            slice_rows: 100,
        };
        let r = export(&img, Format::Tiff, &p, &opts, &no_progress, &cancel).unwrap();
        assert_eq!(r.files, vec![p.clone()]);
        assert!(r.warnings.is_empty());
        let back = image::open(&p).unwrap();
        assert_eq!(back.color(), image::ColorType::Rgb8);
        assert_eq!(back.to_rgba8().as_raw(), img.as_raw());
    }
}
