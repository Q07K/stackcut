//! Documents: what the editor works on, and how they are loaded and saved.
//!
//! A document is one or more source images (stacked top to bottom) plus an edit list.
//! Sources are never modified. A saved project is a folder:
//!
//! ```text
//! 캡처_2026-12-15_143012/
//!   project.json      edit list, source list, stitch report
//!   source_0.png      stitched (or imported) image, lossless
//!   frames/0001.png   original captured frames, untouched
//! ```

use std::fs::File;
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::edl::{EditedView, Edl};
use crate::export::{self, Compression};
use crate::stitch::StitchReport;
use crate::store::{RowSource, RowStore};

pub const PROJECT_FILE: &str = "project.json";
pub const HINTS_FILE: &str = "hints.json";

#[derive(Clone, Debug)]
pub struct Source {
    pub name: String,
    /// Conversions applied while loading (e.g. 16-bit to 8-bit), shown to the user.
    pub notes: Vec<String>,
}

#[derive(Clone)]
pub struct Document {
    pub stores: Vec<Arc<RowStore>>,
    pub sources: Vec<Source>,
    pub edl: Edl,
    /// Project folder, once saved or opened.
    pub folder: Option<PathBuf>,
    pub stitch: Option<StitchSummary>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StitchSummary {
    pub frames: usize,
    pub top_band: u32,
    pub bottom_band: u32,
    pub crop_right: u32,
    /// Output row of each seam in the stitched source, with its confidence.
    pub seams: Vec<(u32, f32)>,
    pub ambiguous: Vec<u32>,
}

impl StitchSummary {
    pub fn from_report(r: &StitchReport, frames: usize) -> Self {
        Self {
            frames,
            top_band: r.top_band,
            bottom_band: r.bottom_band,
            crop_right: r.crop_right,
            seams: r.seams.iter().zip(&r.pairs).map(|(&y, p)| (y, p.confidence)).collect(),
            ambiguous: r.seams.iter().zip(&r.pairs).filter(|(_, p)| p.ambiguous).map(|(&y, _)| y).collect(),
        }
    }
}

#[derive(Serialize, Deserialize)]
struct ProjectFile {
    version: u32,
    app: String,
    sources: Vec<SourceEntry>,
    edl: Edl,
    #[serde(default)]
    stitch: Option<StitchSummary>,
}

#[derive(Serialize, Deserialize)]
struct SourceEntry {
    file: String,
    name: String,
    width: u32,
    height: u32,
    #[serde(default)]
    notes: Vec<String>,
}

impl Document {
    pub fn new(stores: Vec<Arc<RowStore>>, sources: Vec<Source>) -> Self {
        let heights: Vec<u32> = stores.iter().map(|s| s.height()).collect();
        Self { edl: Edl::identity(&heights), stores, sources, folder: None, stitch: None }
    }

    pub fn source_heights(&self) -> Vec<u32> {
        self.stores.iter().map(|s| s.height()).collect()
    }

    pub fn view(&self) -> EditedView<'_, Arc<RowStore>> {
        EditedView::new(&self.stores, &self.edl)
    }

    /// Opens image files (stacked in the given order) or a project folder / project.json.
    pub fn open(paths: &[PathBuf]) -> Result<Self> {
        if paths.is_empty() {
            bail!("no file given");
        }
        if paths.len() == 1 {
            let p = &paths[0];
            if p.is_dir() && p.join(PROJECT_FILE).exists() {
                return Self::open_project(p);
            }
            if p.file_name().is_some_and(|n| n == PROJECT_FILE) {
                return Self::open_project(p.parent().unwrap_or(Path::new(".")));
            }
        }
        let mut stores = Vec::new();
        let mut sources = Vec::new();
        for p in paths {
            let (store, notes) = load_image(p).with_context(|| format!("opening {}", p.display()))?;
            stores.push(Arc::new(store));
            sources.push(Source { name: file_name(p), notes });
        }
        Ok(Self::new(stores, sources))
    }

    pub fn open_project(folder: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(folder.join(PROJECT_FILE)).context("reading project.json")?;
        let pf: ProjectFile = serde_json::from_str(&text).context("parsing project.json")?;
        let mut stores = Vec::new();
        let mut sources = Vec::new();
        for s in &pf.sources {
            let (store, mut notes) = load_image(&folder.join(&s.file)).with_context(|| format!("opening {}", s.file))?;
            if (store.width(), store.height()) != (s.width, s.height) {
                bail!("{} is {}x{}, project expects {}x{}", s.file, store.width(), store.height(), s.width, s.height);
            }
            notes.extend(s.notes.iter().cloned());
            stores.push(Arc::new(store));
            sources.push(Source { name: s.name.clone(), notes });
        }
        let mut doc = Self { stores, sources, edl: pf.edl, folder: Some(folder.to_path_buf()), stitch: pf.stitch };
        doc.validate_edl()?;
        Ok(doc)
    }

    fn validate_edl(&mut self) -> Result<()> {
        let heights = self.source_heights();
        for seg in &self.edl.segments {
            if let crate::edl::Segment::Source { src, start, len } = *seg {
                let ok = (src as usize) < heights.len() && start.checked_add(len).is_some_and(|e| e <= heights[src as usize]);
                if !ok {
                    bail!("edit list refers to rows outside the source images");
                }
            }
        }
        Ok(())
    }

    /// Saves the project into `folder` (created if needed). Source images are written once;
    /// later saves only rewrite project.json.
    pub fn save_project(&mut self, folder: &Path) -> Result<()> {
        std::fs::create_dir_all(folder).with_context(|| format!("creating {}", folder.display()))?;
        let never = AtomicBool::new(false);
        let mut entries = Vec::new();
        for (i, store) in self.stores.iter().enumerate() {
            let file = format!("source_{i}.png");
            let path = folder.join(&file);
            let same_folder = self.folder.as_deref() == Some(folder);
            if !(same_folder && path.exists()) {
                export::png::write_png(store, &path, Compression::Fast, &|_| {}, &never)
                    .with_context(|| format!("writing {file}"))?;
            }
            entries.push(SourceEntry {
                file,
                name: self.sources[i].name.clone(),
                width: store.width(),
                height: store.height(),
                notes: self.sources[i].notes.clone(),
            });
        }
        let pf = ProjectFile {
            version: 1,
            app: format!("scrollcap {}", env!("CARGO_PKG_VERSION")),
            sources: entries,
            edl: self.edl.clone(),
            stitch: self.stitch.clone(),
        };
        let tmp = folder.join("project.json.tmp");
        std::fs::write(&tmp, serde_json::to_string_pretty(&pf)?).context("writing project.json")?;
        std::fs::rename(&tmp, folder.join(PROJECT_FILE)).context("replacing project.json")?;
        self.folder = Some(folder.to_path_buf());
        Ok(())
    }
}

fn file_name(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.display().to_string())
}

/// Loads an image as RGBA8 into a memory-mapped store.
/// PNG is decoded row by row (no full in-memory copy); other formats go through `image`.
pub fn load_image(path: &Path) -> Result<(RowStore, Vec<String>)> {
    let is_png = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("png"));
    if is_png {
        match load_png_streaming(path) {
            Ok(v) => return Ok(v),
            Err(e) if e.to_string() == "interlaced" => {}
            Err(e) => return Err(e),
        }
    }
    let reader = image::ImageReader::open(path)?.with_guessed_format()?;
    let mut reader = reader;
    reader.no_limits();
    let img = reader.decode().context("decoding image")?;
    let mut notes = Vec::new();
    use image::DynamicImage as D;
    match &img {
        D::ImageRgb16(_) | D::ImageRgba16(_) | D::ImageLuma16(_) | D::ImageLumaA16(_) => {
            notes.push("16비트 이미지를 8비트로 변환했습니다".into())
        }
        D::ImageRgb32F(_) | D::ImageRgba32F(_) => notes.push("부동소수점 이미지를 8비트로 변환했습니다".into()),
        _ => {}
    }
    let rgba = img.to_rgba8();
    Ok((RowStore::from_rgba(&rgba)?, notes))
}

fn load_png_streaming(path: &Path) -> Result<(RowStore, Vec<String>)> {
    let file = File::open(path)?;
    let mut dec = png::Decoder::new_with_limits(BufReader::new(file), png::Limits { bytes: usize::MAX });
    dec.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = dec.read_info().context("reading PNG header")?;
    let info = reader.info();
    if info.interlaced {
        bail!("interlaced");
    }
    let (w, h) = (info.width, info.height);
    let mut notes = Vec::new();
    if info.bit_depth == png::BitDepth::Sixteen {
        notes.push("16비트 PNG를 8비트로 변환했습니다".into());
    }
    if info.icc_profile.is_some() {
        notes.push("색 프로파일(ICC)은 픽셀에 적용하지 않고 그대로 두었습니다. 저장본에는 프로파일이 빠집니다".into());
    }
    let (ct, _) = reader.output_color_type();
    let mut store = RowStore::create(w, h)?;
    let mut alpha = false;
    let mut y = 0u32;
    while let Some(row) = reader.next_row().context("decoding PNG")? {
        if y >= h {
            break;
        }
        let data = row.data();
        let out = store.row_mut(y);
        match ct {
            png::ColorType::Rgba => {
                out.copy_from_slice(&data[..out.len()]);
                alpha |= out.chunks_exact(4).any(|p| p[3] != 255);
            }
            png::ColorType::Rgb => {
                for (o, i) in out.chunks_exact_mut(4).zip(data.chunks_exact(3)) {
                    o[..3].copy_from_slice(i);
                    o[3] = 255;
                }
            }
            png::ColorType::GrayscaleAlpha => {
                for (o, i) in out.chunks_exact_mut(4).zip(data.chunks_exact(2)) {
                    o[..3].fill(i[0]);
                    o[3] = i[1];
                    alpha |= i[1] != 255;
                }
            }
            png::ColorType::Grayscale => {
                for (o, &g) in out.chunks_exact_mut(4).zip(data.iter()) {
                    o[..3].fill(g);
                    o[3] = 255;
                }
            }
            png::ColorType::Indexed => bail!("unexpected indexed PNG output after expansion"),
        }
        y += 1;
    }
    if y != h {
        bail!("PNG ended after {y} of {h} rows");
    }
    store.set_has_alpha(alpha);
    Ok((store, notes))
}

/// Default folder name for a new capture: 캡처_YYYY-MM-DD_HHMMSS (local time).
pub fn capture_folder_name() -> String {
    format!("캡처_{}", local_timestamp())
}

fn local_timestamp() -> String {
    #[cfg(windows)]
    {
        use windows::Win32::System::SystemInformation::GetLocalTime;
        // SAFETY: GetLocalTime only writes the returned struct.
        let t = unsafe { GetLocalTime() };
        format!("{:04}-{:02}-{:02}_{:02}{:02}{:02}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond)
    }
    #[cfg(not(windows))]
    {
        let s = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        format!("{s}")
    }
}

/// Saves raw frames (lossless PNG) into `folder/frames/`, plus the scroll distances the capture
/// measured between them (`frames/hints.json`) so the frames can be stitched again later.
pub fn save_frames(frames: &[image::RgbaImage], hints: &[Option<u32>], folder: &Path) -> Result<()> {
    let dir = folder.join("frames");
    std::fs::create_dir_all(&dir)?;
    if !hints.is_empty() {
        std::fs::write(dir.join(HINTS_FILE), serde_json::to_string(&serde_json::json!({ "measured": hints }))?)?;
    }
    use rayon::prelude::*;
    frames.par_iter().enumerate().try_for_each(|(i, f)| -> Result<()> {
        let path = dir.join(format!("{:04}.png", i + 1));
        let never = AtomicBool::new(false);
        export::png::write_png(f, &path, Compression::Fast, &|_| {}, &never)
            .with_context(|| format!("writing {}", path.display()))
    })
}

/// Scroll hints saved next to the frames (empty if none).
pub fn load_hints(frames_dir: &Path) -> Vec<Option<u32>> {
    // v0.1 wrote a bare array of distances estimated from wheel notches, which were often
    // wrong; only distances the capture measured are used.
    #[derive(serde::Deserialize)]
    struct Saved {
        measured: Vec<Option<u32>>,
    }
    std::fs::read_to_string(frames_dir.join(HINTS_FILE))
        .ok()
        .and_then(|t| serde_json::from_str::<Saved>(&t).ok())
        .map(|s| s.measured)
        .unwrap_or_default()
}

/// Loads `folder/frames/*.png` in name order (to re-stitch a saved capture).
pub fn load_frames(folder: &Path) -> Result<Vec<image::RgbaImage>> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(folder.join("frames"))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("png")))
        .collect();
    files.sort();
    files.iter().map(|p| Ok(image::open(p)?.to_rgba8())).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::collect_rows;

    #[test]
    fn png_streaming_load_matches_image_crate() {
        let dir = tempfile::tempdir().unwrap();
        let img = image::RgbaImage::from_fn(13, 40, |x, y| image::Rgba([x as u8 * 9, y as u8 * 3, 77, 255]));
        let p = dir.path().join("a.png");
        img.save(&p).unwrap();
        let (s, notes) = load_image(&p).unwrap();
        assert!(notes.is_empty());
        assert_eq!(collect_rows(&s), img.as_raw().clone());
        // RGB 16-bit goes through normalisation and is noted.
        let img16 = image::ImageBuffer::<image::Rgb<u16>, _>::from_fn(4, 4, |x, _| image::Rgb([x as u16 * 1000, 0, 65535]));
        let p16 = dir.path().join("b.png");
        img16.save(&p16).unwrap();
        let (s16, notes16) = load_image(&p16).unwrap();
        assert_eq!(notes16.len(), 1);
        assert_eq!(s16.row(0)[8..12], [7, 0, 255, 255]); // 2000 >> 8 = 7
    }

    #[test]
    fn project_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let a = image::RgbaImage::from_fn(5, 30, |x, y| image::Rgba([x as u8, y as u8, 1, 255]));
        let b = image::RgbaImage::from_fn(5, 20, |x, y| image::Rgba([x as u8, y as u8, 2, 255]));
        let pa = dir.path().join("a.png");
        let pb = dir.path().join("b.jpg.png");
        a.save(&pa).unwrap();
        b.save(&pb).unwrap();
        let mut doc = Document::open(&[pa, pb]).unwrap();
        assert_eq!(doc.edl.height(), 50);
        doc.edl.cut(10, 15);
        doc.edl.insert_blank(3, 2, [255, 255, 255, 255]);
        let proj = dir.path().join("proj");
        doc.save_project(&proj).unwrap();
        let before = collect_rows(&doc.view());
        let reopened = Document::open(&[proj.clone()]).unwrap();
        assert_eq!(reopened.edl, doc.edl);
        assert_eq!(collect_rows(&reopened.view()), before);
    }
}
