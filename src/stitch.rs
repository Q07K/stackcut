//! Stitches scrolled frames into one tall image without resampling.
//!
//! 1. Hash every row of every frame (right-edge columns excluded, where the scrollbar lives).
//! 2. Rows that never move between consecutive frames at the top/bottom are fixed bands
//!    (sticky header / footer). They are kept once: the header from the first frame and the
//!    footer from the last frame.
//! 3. For each consecutive pair, find the scroll distance `d` such that row `y` of the next
//!    frame equals row `y + d` of the previous one. Periodic pages (ruler ticks, stripes) can
//!    match at several distances; those pairs are resolved with the typical distance of the
//!    unambiguous pairs, then the capture hint.
//! 4. Copy rows: first frame down to the footer, then the newly revealed `d` rows of each
//!    following frame, then the footer of the last frame.

use anyhow::{Result, bail};
use image::RgbaImage;
use rayon::prelude::*;
use xxhash_rust::xxh3::xxh3_64;

use crate::store::RowStore;

#[derive(Clone, Debug, Default)]
pub struct StitchParams {
    /// Expected scroll distance per step (frames - 1 entries), e.g. from wheel notches.
    pub shift_hints: Vec<Option<u32>>,
    /// Right-edge columns ignored while matching (scrollbar). None = automatic.
    pub ignore_right: Option<u32>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PairResult {
    /// Rows the content moved up between this frame and the next.
    pub shift: u32,
    /// 0..=1. Below about 0.9 the seam deserves a look.
    pub confidence: f32,
    /// Several distances matched equally well (periodic content).
    pub ambiguous: bool,
}

#[derive(Clone, Debug)]
pub struct StitchReport {
    pub top_band: u32,
    pub bottom_band: u32,
    /// Columns removed at the right edge because they did not scroll with the page (scrollbar).
    pub crop_right: u32,
    pub pairs: Vec<PairResult>,
    /// Output row where each seam (frame i+1 starts contributing) sits.
    pub seams: Vec<u32>,
    pub width: u32,
    pub height: u32,
}

impl StitchReport {
    pub fn weak_seams(&self, threshold: f32) -> Vec<(u32, f32)> {
        self.pairs
            .iter()
            .zip(&self.seams)
            .filter(|(p, _)| p.confidence < threshold)
            .map(|(p, &y)| (y, p.confidence))
            .collect()
    }
}

struct Rows {
    hash: Vec<u64>,
    /// Row has more than one colour (uniform rows say nothing about alignment).
    informative: Vec<bool>,
}

fn analyse(img: &RgbaImage, x_end: u32) -> Rows {
    let w = img.width() as usize * 4;
    let n = x_end as usize * 4;
    let raw = img.as_raw();
    let (hash, informative) = (0..img.height() as usize)
        .map(|y| {
            let row = &raw[y * w..y * w + n];
            let first = &row[..4];
            (xxh3_64(row), !row.chunks_exact(4).all(|p| p == first))
        })
        .unzip();
    Rows { hash, informative }
}

/// One candidate scroll distance and how well it explains the pair.
#[derive(Clone, Copy, Debug)]
struct Candidate {
    d: u32,
    ratio: f32,
    matched_informative: u32,
}

const MIN_RATIO: f32 = 0.97;

fn candidates(a: &Rows, b: &Rows, top: u32, bottom: u32) -> Vec<Candidate> {
    let m = bottom.saturating_sub(top);
    let mut out = Vec::new();
    // A shift that leaves only a few rows of overlap is not trustworthy
    // (a few blank rows match anything). Sticky bands can shrink the real overlap a lot.
    let min_overlap = (m / 50).max(8).min(m.saturating_sub(1));
    for d in 1..m.saturating_sub(min_overlap).max(1) {
        let overlap = m - d;
        let mut mismatched = 0u32;
        let mut matched_inf = 0u32;
        let allowed = ((1.0 - MIN_RATIO) * overlap as f32) as u32;
        for y in top..bottom - d {
            let (ya, yb) = ((y + d) as usize, y as usize);
            if a.hash[ya] == b.hash[yb] {
                if b.informative[yb] {
                    matched_inf += 1;
                }
            } else {
                mismatched += 1;
                if mismatched > allowed {
                    break;
                }
            }
        }
        if mismatched <= allowed {
            out.push(Candidate { d, ratio: 1.0 - mismatched as f32 / overlap as f32, matched_informative: matched_inf });
        }
    }
    // Candidates whose overlap matched no informative row (blank overlap) are kept: they are
    // ambiguous and get resolved with the typical shift.
    out
}

/// Width of one block in a [`Profile`] row, in pixels.
const BLOCK: usize = 8;
/// A block "matches" when each of its mean channel values differs by at most this much.
const TOL_BLOCK: u8 = 12;
/// A row matches when at most this fraction of its blocks differ: room for a small fixed
/// overlay (a floating button) on top of moving content.
const TOL_ROW_BAD: f32 = 0.05;
/// Fraction of overlapping rows that must match in tolerant mode.
const TOL_MIN_RATIO: f32 = 0.85;
/// A run of more consecutive passing shifts than this means the overlap has too little
/// vertical detail to pin the distance down.
const TOL_MAX_RUN: usize = 8;

/// Rows reduced to the mean colour of `BLOCK`-wide blocks. Browsers resample images at
/// fractional scroll positions, so the same content can differ by a few levels between frames;
/// this view of the rows is used when no shift matches byte for byte.
struct Profile {
    /// Values per row (3 per block).
    stride: usize,
    data: Vec<u8>,
    /// Row has visible structure (some channel varies across the row beyond the tolerance).
    informative: Vec<bool>,
}

impl Profile {
    fn row(&self, y: u32) -> &[u8] {
        let s = y as usize * self.stride;
        &self.data[s..s + self.stride]
    }
    fn blocks(&self) -> usize {
        self.stride / 3
    }
}

fn profile(img: &RgbaImage, x_end: u32) -> Profile {
    let x_end = x_end as usize;
    let stride = x_end.div_ceil(BLOCK).max(1) * 3;
    let w = img.width() as usize * 4;
    let raw = img.as_raw();
    let mut data = vec![0u8; img.height() as usize * stride];
    let mut informative = vec![false; img.height() as usize];
    for (y, out) in data.chunks_exact_mut(stride).enumerate() {
        let row = &raw[y * w..y * w + x_end * 4];
        for (b, px) in row.chunks(BLOCK * 4).enumerate() {
            let n = (px.len() / 4).max(1) as u32;
            let mut s = [0u32; 3];
            for p in px.chunks_exact(4) {
                s[0] += p[0] as u32;
                s[1] += p[1] as u32;
                s[2] += p[2] as u32;
            }
            for c in 0..3 {
                out[b * 3 + c] = (s[c] / n) as u8;
            }
        }
        let range = (0..3)
            .map(|c| {
                let (lo, hi) = out.iter().skip(c).step_by(3).fold((255u8, 0u8), |(lo, hi), &v| (lo.min(v), hi.max(v)));
                hi - lo
            })
            .max()
            .unwrap_or(0);
        informative[y] = range > TOL_BLOCK * 2;
    }
    Profile { stride, data, informative }
}

/// Number of blocks where some channel differs by more than the tolerance, stopping early
/// past `limit`.
fn bad_blocks(a: &[u8], b: &[u8], limit: usize) -> usize {
    let mut bad = 0;
    for (p, q) in a.chunks_exact(3).zip(b.chunks_exact(3)) {
        if p[0].abs_diff(q[0]) > TOL_BLOCK || p[1].abs_diff(q[1]) > TOL_BLOCK || p[2].abs_diff(q[2]) > TOL_BLOCK {
            bad += 1;
            if bad > limit {
                break;
            }
        }
    }
    bad
}
/// Like [`candidates`], but rows only have to match within the tolerance. Only shifts where
/// enough rows with structure in both frames matched are kept: flat overlaps of similar
/// colours, or tick marks over flat rows, prove nothing. Neighbouring shifts of a true match
/// also pass on smooth content, so each run of passing shifts gives its best shift (lowest
/// mean difference); a long run gives its two ends as well, which makes the pair ambiguous.
fn tolerant_candidates(a: &Profile, b: &Profile, top: u32, bottom: u32) -> Vec<Candidate> {
    let m = bottom.saturating_sub(top);
    let min_overlap = (m / 50).max(8).min(m.saturating_sub(1));
    let bad_limit = (a.blocks() as f32 * TOL_ROW_BAD) as usize;
    let mut passing: Vec<(Candidate, f32)> = Vec::new();
    for d in 1..m.saturating_sub(min_overlap).max(1) {
        let overlap = m - d;
        let allowed = ((1.0 - TOL_MIN_RATIO) * overlap as f32) as u32;
        let mut mismatched = 0u32;
        let mut matched_inf = 0u32;
        for y in top..bottom - d {
            let (ya, yb) = ((y + d) as usize, y as usize);
            if bad_blocks(a.row(y + d), b.row(y), bad_limit) <= bad_limit {
                // Evidence only where both rows have structure: a tick mark over a flat row
                // (or a floating button) passes the block count but proves nothing.
                if a.informative[ya] && b.informative[yb] {
                    matched_inf += 1;
                }
            } else {
                mismatched += 1;
                if mismatched > allowed {
                    break;
                }
            }
        }
        if mismatched <= allowed && matched_inf >= (overlap / 20).max(3) {
            // Mean absolute difference over the overlap, to rank neighbouring shifts.
            let mut sum = 0u64;
            for y in top..bottom - d {
                sum += a.row(y + d).iter().zip(b.row(y)).map(|(p, q)| p.abs_diff(*q) as u64).sum::<u64>();
            }
            let mad = sum as f32 / (overlap as usize * a.stride) as f32;
            let c = Candidate { d, ratio: 1.0 - mismatched as f32 / overlap as f32, matched_informative: matched_inf };
            passing.push((c, mad));
        }
    }
    let mut out: Vec<Candidate> = Vec::new();
    let mut i = 0;
    while i < passing.len() {
        let mut j = i;
        while j + 1 < passing.len() && passing[j + 1].0.d == passing[j].0.d + 1 {
            j += 1;
        }
        let run = &passing[i..=j];
        let best = run.iter().min_by(|x, y| x.1.total_cmp(&y.1)).unwrap().0;
        let ratio = run.iter().map(|c| c.0.ratio).fold(0.0f32, f32::max);
        // Every shift of a run counts as equally good: the best one only wins within it.
        out.push(Candidate { ratio, ..best });
        if run.len() > TOL_MAX_RUN {
            for e in [run[0].0, run[run.len() - 1].0] {
                if e.d != best.d {
                    out.push(Candidate { ratio, ..e });
                }
            }
        }
        i = j + 1;
    }
    out
}

/// Fixed bands of one pair of frames: rows identical at the same height at the top and bottom.
fn pair_bands(a: &Rows, b: &Rows, h: u32) -> (u32, u32) {
    let t = (0..h as usize).take_while(|&y| a.hash[y] == b.hash[y]).count() as u32;
    let btm = (0..h as usize).rev().take_while(|&y| a.hash[y] == b.hash[y]).count() as u32;
    if t + btm > h / 2 { (0, 0) } else { (t, btm) }
}

/// How far the page moved between two frames, for the capture loop.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Movement {
    /// Identical frames.
    None,
    /// Content moved up by this many rows, and only this distance fits.
    Shift(u32),
    /// The frames overlap but several distances fit (blank or repeating overlap).
    Ambiguous(Vec<u32>),
    /// No distance fits: the frames do not overlap (or the content changed).
    Lost,
}

/// Measures the scroll distance between two consecutive frames (`b` taken after `a`).
pub fn measure_movement(a: &RgbaImage, b: &RgbaImage) -> Movement {
    if a.dimensions() != b.dimensions() || a.height() < 16 {
        return Movement::Lost;
    }
    if a.as_raw() == b.as_raw() {
        return Movement::None;
    }
    let (w, h) = a.dimensions();
    let ignore = ((w as f32 * 0.025).round() as u32).clamp(16, 48).min(w / 4);
    let x_end = w - ignore;
    let (ra, rb) = (analyse(a, x_end), analyse(b, x_end));
    let (top, btm) = pair_bands(&ra, &rb, h);
    let bottom = h - btm;
    let mut cands = candidates(&ra, &rb, top, bottom);
    if cands.is_empty() {
        cands = tolerant_candidates(&profile(a, x_end), &profile(b, x_end), top, bottom);
    }
    let best = cands.iter().map(|c| c.ratio).fold(0.0f32, f32::max);
    let good: Vec<&Candidate> = cands.iter().filter(|c| c.ratio >= best - 0.005).collect();
    match good.as_slice() {
        [] => Movement::Lost,
        [one] if one.matched_informative >= 3 => Movement::Shift(one.d),
        _ => Movement::Ambiguous(good.iter().map(|c| c.d).collect()),
    }
}

fn detect_bands(rows: &[Rows], h: u32) -> (u32, u32) {
    let mut top = u32::MAX;
    let mut bottom = u32::MAX;
    for w in rows.windows(2) {
        let (a, b) = (&w[0], &w[1]);
        if a.hash == b.hash {
            continue; // page did not move; says nothing
        }
        let t = (0..h as usize).take_while(|&y| a.hash[y] == b.hash[y]).count() as u32;
        let btm = (0..h as usize).rev().take_while(|&y| a.hash[y] == b.hash[y]).count() as u32;
        top = top.min(t);
        bottom = bottom.min(btm);
    }
    if top == u32::MAX {
        return (0, 0);
    }
    // Keep at least half the viewport for matching.
    if top + bottom > h / 2 {
        return (0, 0);
    }
    (top, bottom)
}

/// Stitches `frames` (all the same size, top of page first).
pub fn stitch(frames: &[RgbaImage], params: &StitchParams) -> Result<(RowStore, StitchReport)> {
    if frames.is_empty() {
        bail!("no frames to stitch");
    }
    let (w, h) = frames[0].dimensions();
    if frames.iter().any(|f| f.dimensions() != (w, h)) {
        bail!("all frames must have the same size");
    }
    let ignore = params.ignore_right.unwrap_or(((w as f32 * 0.025).round() as u32).clamp(16, 48)).min(w / 4);
    let x_end = w - ignore;

    let rows: Vec<Rows> = frames.par_iter().map(|f| analyse(f, x_end)).collect();
    let (top, bottom_band) = detect_bands(&rows, h);
    let bottom = h - bottom_band;

    // Drop consecutive duplicates (no movement).
    let mut keep: Vec<usize> = vec![0];
    for i in 1..frames.len() {
        if rows[i].hash != rows[*keep.last().unwrap()].hash {
            keep.push(i);
        }
    }

    // Byte-exact matching first; pairs where no shift matches exactly (resampled images,
    // a floating button) fall back to tolerant matching.
    let (pair_cands, tolerant): (Vec<Vec<Candidate>>, Vec<bool>) = keep
        .par_windows(2)
        .map(|p| {
            let exact = candidates(&rows[p[0]], &rows[p[1]], top, bottom);
            if !exact.is_empty() {
                return (exact, false);
            }
            (tolerant_candidates(&profile(&frames[p[0]], x_end), &profile(&frames[p[1]], x_end), top, bottom), true)
        })
        .unzip();

    // Typical distance from pairs with exactly one candidate: byte-exact pairs when there are
    // any; otherwise tolerant ones, but only when most of them agree (a lone tolerant match
    // could be an accident).
    let unique_of = |want_tolerant: bool| -> Vec<u32> {
        let mut v: Vec<u32> = pair_cands
            .iter()
            .zip(&tolerant)
            .filter(|(_, t)| **t == want_tolerant)
            .filter_map(|(c, _)| {
                let best = c.iter().map(|c| c.ratio).fold(0.0f32, f32::max);
                let top_c: Vec<_> = c.iter().filter(|x| x.ratio >= best - 0.005).collect();
                (top_c.len() == 1 && top_c[0].matched_informative >= 3).then(|| top_c[0].d)
            })
            .collect();
        v.sort_unstable();
        v
    };
    let exact_unique = unique_of(false);
    let typical = exact_unique.get(exact_unique.len() / 2).copied().or_else(|| {
        let v = unique_of(true);
        let median = *v.get(v.len() / 2)?;
        let agree = v.iter().filter(|d| d.abs_diff(median) <= 2).count();
        (agree >= 3 && agree * 2 > v.len()).then_some(median)
    });

    let m = bottom - top;
    let mut pairs = Vec::with_capacity(pair_cands.len());
    for (k, cands) in pair_cands.iter().enumerate() {
        let hint = params.shift_hints.get(keep[k + 1] - 1).copied().flatten();
        if cands.is_empty() {
            // Nothing matched. Without a measured distance, keep the whole next frame: rows
            // may repeat at the seam, but none are dropped on a guess. Flagged for a look.
            let d = hint.unwrap_or(m).min(m);
            pairs.push(PairResult { shift: d, confidence: 0.0, ambiguous: false });
            continue;
        }
        let best = cands.iter().map(|c| c.ratio).fold(0.0f32, f32::max);
        let good: Vec<&Candidate> = cands.iter().filter(|c| c.ratio >= best - 0.005).collect();
        let is_last = k + 1 == pair_cands.len();
        // Hints are distances the capture measured on this very pair, so they come first.
        let reference = hint.or(typical);
        let mut resolved = good.len() == 1;
        let chosen = if resolved {
            good[0]
        } else if is_last {
            // The last step hits the bottom of the page, so it is usually shorter than asked:
            // the reference is only an upper bound. Take the largest shift within it (rows may
            // be duplicated, never lost) and leave the seam flagged.
            let limit = reference.map(|r| r + 2).unwrap_or(u32::MAX);
            good.iter().filter(|c| c.d <= limit).max_by_key(|c| c.d).or_else(|| good.iter().min_by_key(|c| c.d)).unwrap()
        } else if let Some(t) = reference {
            // Closest to the reference; on a tie the larger shift (duplicates rather than loses).
            let c = good.iter().min_by_key(|c| ((c.d as i64 - t as i64).abs(), std::cmp::Reverse(c.d))).unwrap();
            // Settled when it agrees with the distance the capture measured for this pair
            // (or, without one, the typical distance of this capture).
            resolved = hint.or(typical).is_some_and(|t| c.d.abs_diff(t) <= 2);
            c
        } else {
            // No reference: the largest shift never loses content.
            good.iter().max_by_key(|c| c.d).unwrap()
        };
        // Only one shift fits: strong evidence once a few real (non-blank) rows matched.
        let strength = (chosen.matched_informative as f32 / 3.0).min(1.0);
        let confidence = if good.len() == 1 {
            chosen.ratio * strength
        } else if resolved {
            chosen.ratio * 0.9
        } else {
            chosen.ratio * strength * 0.6
        };
        pairs.push(PairResult { shift: chosen.d, confidence, ambiguous: !resolved });
    }

    // Scrollbar: right-edge columns that do not move with the content.
    let crop_right = detect_crop_right(frames, &keep, &pairs, top, bottom, x_end);
    let out_w = w - crop_right;

    let out_h = bottom + pairs.iter().map(|p| p.shift).sum::<u32>() + bottom_band;
    let mut store = RowStore::create(out_w, out_h)?;
    let n = out_w as usize * 4;
    let mut y_out = 0u32;
    let put = |store: &mut RowStore, y_out: &mut u32, img: &RgbaImage, y0: u32, y1: u32| {
        let wb = w as usize * 4;
        for y in y0..y1 {
            let s = y as usize * wb;
            store.row_mut(*y_out).copy_from_slice(&img.as_raw()[s..s + n]);
            *y_out += 1;
        }
    };
    put(&mut store, &mut y_out, &frames[keep[0]], 0, bottom);
    let mut seams = Vec::with_capacity(pairs.len());
    for (k, p) in pairs.iter().enumerate() {
        seams.push(y_out);
        put(&mut store, &mut y_out, &frames[keep[k + 1]], bottom - p.shift, bottom);
    }
    put(&mut store, &mut y_out, &frames[*keep.last().unwrap()], bottom, h);
    debug_assert_eq!(y_out, out_h);

    let report = StitchReport { top_band: top, bottom_band, crop_right, pairs, seams, width: out_w, height: out_h };
    Ok((store, report))
}

fn detect_crop_right(frames: &[RgbaImage], keep: &[usize], pairs: &[PairResult], top: u32, bottom: u32, x_end: u32) -> u32 {
    let w = frames[0].width();
    // Judge with confident seams; if there are none, every seam (better than keeping a scrollbar).
    let min_conf = if pairs.iter().any(|p| p.confidence >= 0.5) { 0.5 } else { -1.0 };
    let mut bad_from = w;
    for x in x_end..w {
        let mut checked = 0u32;
        let mut mismatched = 0u32;
        for (k, p) in pairs.iter().enumerate() {
            if p.confidence < min_conf || p.shift == 0 {
                continue;
            }
            let (a, b) = (&frames[keep[k]], &frames[keep[k + 1]]);
            for y in top..bottom.saturating_sub(p.shift) {
                checked += 1;
                if a.get_pixel(x, y + p.shift) != b.get_pixel(x, y) {
                    mismatched += 1;
                }
            }
        }
        if checked > 0 && mismatched as f32 > checked as f32 * 0.005 {
            bad_from = x;
            break;
        }
    }
    w - bad_from
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;
    use crate::store::RowSource;

    /// Deterministic "content" pixel for page row y, column x.
    fn content(x: u32, y: u32) -> Rgba<u8> {
        let v = xxh3_64(&[(y / 3) as u8, (y / 3 >> 8) as u8, (x / 7) as u8]);
        Rgba([v as u8, (v >> 8) as u8, (v >> 16) as u8, 255])
    }

    fn page(w: u32, h: u32, f: impl Fn(u32, u32) -> Rgba<u8>) -> RgbaImage {
        RgbaImage::from_fn(w, h, f)
    }

    fn window(p: &RgbaImage, pos: u32, vh: u32) -> RgbaImage {
        image::imageops::crop_imm(p, 0, pos, p.width(), vh).to_image()
    }

    fn positions(page_h: u32, vh: u32, step: u32) -> Vec<u32> {
        let mut v = vec![];
        let mut p = 0;
        loop {
            v.push(p.min(page_h - vh));
            if p >= page_h - vh {
                break;
            }
            p += step;
        }
        v.dedup();
        v
    }

    fn rows_of(s: &RowStore) -> Vec<u8> {
        crate::store::collect_rows(s)
    }

    #[test]
    fn plain_page_stitches_exactly() {
        let p = page(120, 2000, content);
        let frames: Vec<_> = positions(2000, 300, 170).into_iter().map(|y| window(&p, y, 300)).collect();
        let (s, r) = stitch(&frames, &StitchParams { ignore_right: Some(0), ..Default::default() }).unwrap();
        assert_eq!((r.top_band, r.bottom_band, r.crop_right), (0, 0, 0));
        assert_eq!(s.height(), 2000);
        assert_eq!(rows_of(&s), p.as_raw().clone());
        assert!(r.pairs.iter().all(|p| p.confidence > 0.9), "{:?}", r.pairs);
    }

    #[test]
    fn sticky_header_footer_and_scrollbar() {
        let (w, ph, vh, header, footer, bar) = (200u32, 3000u32, 400u32, 40u32, 30u32, 12u32);
        let p = page(w, ph, content);
        let pos = positions(ph, vh, 230);
        let max_pos = ph - vh;
        let frames: Vec<RgbaImage> = pos
            .iter()
            .map(|&y| {
                let mut f = window(&p, y, vh);
                for fy in 0..vh {
                    for x in 0..w {
                        if fy < header {
                            f.put_pixel(x, fy, Rgba([10, (x % 50) as u8 * 5, 200, 255]));
                        } else if fy >= vh - footer {
                            f.put_pixel(x, fy, Rgba([(x % 30) as u8 * 8, 90, 20, 255]));
                        }
                    }
                }
                // Scrollbar with a moving thumb.
                let thumb = (y as f32 / max_pos as f32 * (vh - 60) as f32) as u32;
                for fy in 0..vh {
                    for x in w - bar..w {
                        let on = fy >= thumb && fy < thumb + 60;
                        f.put_pixel(x, fy, if on { Rgba([60, 60, 60, 255]) } else { Rgba([230, 230, 230, 255]) });
                    }
                }
                f
            })
            .collect();
        let (s, r) = stitch(&frames, &StitchParams::default()).unwrap();
        assert_eq!((r.top_band, r.bottom_band), (header, footer));
        assert_eq!(r.crop_right, bar);
        // Expected: header once, page rows header..(ph - footer), footer once.
        assert_eq!(s.height(), ph);
        let out = s.to_rgba(0, s.height());
        for y in [0, header - 1] {
            assert_eq!(out.get_pixel(5, y), frames[0].get_pixel(5, y));
        }
        for y in (header..ph - footer).step_by(37) {
            for x in [0, 77, w - bar - 1] {
                assert_eq!(out.get_pixel(x, y), &content(x, y), "row {y} col {x}");
            }
        }
        assert_eq!(out.get_pixel(3, ph - 1), frames.last().unwrap().get_pixel(3, vh - 1));
    }

    fn periodic_page(h: u32) -> RgbaImage {
        // Flat background, a tick line every 50 rows, a unique label every 500 rows
        // (like index.html: ruler every 100 px, labels every 1,000 px).
        page(100, h, |x, y| {
            if y % 500 < 12 && x < 60 {
                content(x, y)
            } else if y % 50 == 0 {
                Rgba([0, 0, 0, 255])
            } else if y % 50 == 1 && x < 20 {
                Rgba([40, 40, 40, 255])
            } else {
                Rgba([250, 240, 220, 255])
            }
        })
    }

    #[test]
    fn periodic_page_uses_typical_shift() {
        // 2300 - 300 = 2000 is a multiple of the 200 px step: every step is a full step.
        let p = periodic_page(2300);
        let frames: Vec<_> = positions(2300, 300, 200).into_iter().map(|y| window(&p, y, 300)).collect();
        let (s, r) = stitch(&frames, &StitchParams { ignore_right: Some(0), ..Default::default() }).unwrap();
        // Periodic seams are settled by the typical shift of the label seams, so none stay flagged.
        assert!(r.pairs.iter().all(|p| !p.ambiguous && p.confidence >= 0.9), "{:?}", r.pairs);
        assert_eq!(s.height(), 2300, "{:?}", r.pairs);
        assert_eq!(rows_of(&s), p.as_raw().clone());
    }

    #[test]
    fn ambiguous_short_last_step_duplicates_instead_of_losing() {
        // The last step is only 100 px, and 100 vs 200 both match the periodic overlap.
        // The stitcher must not lose rows: it picks the larger shift, flags the seam, and the
        // 100 duplicated rows can be cut in the editor to get the exact page back.
        let p = periodic_page(2400);
        let frames: Vec<_> = positions(2400, 300, 200).into_iter().map(|y| window(&p, y, 300)).collect();
        let (s, r) = stitch(&frames, &StitchParams { ignore_right: Some(0), ..Default::default() }).unwrap();
        let last = r.pairs.last().unwrap();
        assert!(last.ambiguous && last.confidence < 0.5, "{last:?}");
        assert_eq!(s.height(), 2500);
        let seam = *r.seams.last().unwrap();
        let mut e = crate::edl::Edl::identity(&[s.height()]);
        e.cut(seam, seam + 100);
        let sources = [s];
        let v = crate::edl::EditedView::new(&sources, &e);
        assert_eq!(crate::store::collect_rows(&v), p.as_raw().clone());
    }

    #[test]
    fn duplicate_frames_are_dropped() {
        let p = page(50, 300, content);
        let frames = vec![p.clone(), p.clone()];
        let (s, r) = stitch(&frames, &StitchParams { ignore_right: Some(0), ..Default::default() }).unwrap();
        assert_eq!(s.height(), 300);
        assert!(r.pairs.is_empty());
    }

    /// What a real webtoon capture looked like: steps of 91% of the viewport (overlap of
    /// 9%), page images re-rendered slightly differently in every frame, a floating button
    /// fixed at the right and a reading-progress bar at the top that grows. No row matches
    /// byte for byte, so the tolerant matcher has to find the distance; falling back to a
    /// wrong hint lost about a third of every frame before.
    #[test]
    fn big_steps_with_resampled_content_and_floating_ui() {
        let (w, ph, vh, step) = (960u32, 5000u32, 400u32, 364u32);
        // Smooth-ish content: blocks of 16x6 with a gradient, so rows carry structure.
        let base = |x: u32, y: u32| -> [u8; 3] {
            let v = xxh3_64(&[(y / 6) as u8, (y / 6 >> 8) as u8, (x / 16) as u8]);
            [(v as u8) / 2 + (y % 6) as u8 * 8, (v >> 8) as u8 / 2 + 60, (v >> 16) as u8 / 2]
        };
        let truth = page(w, ph, |x, y| {
            let c = base(x, y);
            Rgba([c[0], c[1], c[2], 255])
        });
        let positions = positions(ph, vh, step);
        let n = positions.len();
        let frames: Vec<RgbaImage> = positions
            .iter()
            .enumerate()
            .map(|(k, &pos)| {
                RgbaImage::from_fn(w, vh, |x, y| {
                    // Progress bar: top 3 rows, filled to a width that grows with position.
                    if y < 3 {
                        let filled = (w - 40) * (k as u32 + 1) / n as u32;
                        return if x < filled { Rgba([20, 20, 20, 255]) } else { Rgba([255, 255, 255, 255]) };
                    }
                    // Floating button fixed on the screen at the right.
                    if (w - 32..w - 8).contains(&x) && (vh - 60..vh - 36).contains(&y) {
                        return Rgba([200, 200, 200, 255]);
                    }
                    // Rendering noise of +-2 that differs per frame.
                    let c = base(x, pos + y);
                    let noise = (xxh3_64(&[k as u8, x as u8, y as u8, (y >> 8) as u8]) % 5) as i16 - 2;
                    let f = |v: u8| (v as i16 + noise).clamp(0, 255) as u8;
                    Rgba([f(c[0]), f(c[1]), f(c[2]), 255])
                })
            })
            .collect();
        // Hints from the old capture's wrong guess.
        let wrong = vec![Some(220u32); n - 1];
        let (s, r) = stitch(&frames, &StitchParams { shift_hints: wrong, ignore_right: None }).unwrap();
        let expected: Vec<u32> = positions.windows(2).map(|p| p[1] - p[0]).collect();
        let got: Vec<u32> = r.pairs.iter().map(|p| p.shift).collect();
        // A hint only breaks ties between candidates; here each pair has one, so the frames decide.
        assert_eq!(got, expected, "{:?}", r.pairs);
        assert_eq!(s.height(), ph);
        // Every output row is the page row at the same height (within the rendering noise),
        // away from the floating button and the progress bar.
        let rows = rows_of(&s);
        let ow = s.width() as usize;
        for y in (3..ph).step_by(5) {
            for x in (0..(ow as u32).min(w - 40)).step_by(9) {
                let i = (y as usize * ow + x as usize) * 4;
                let t = truth.get_pixel(x, y);
                for c in 0..3 {
                    assert!(rows[i + c].abs_diff(t[c]) <= 2, "row {y} col {x} differs from the page");
                }
            }
        }
    }
}

#[cfg(test)]
mod debug_tests {
    use image::GenericImageView;
    use super::*;
    /// Compares a stitched fake capture with the page it came from (see examples/fake_capture.rs).
    /// FAKE=<fake dir> PROJ=<project dir> cargo test --lib compare_fake -- --ignored --nocapture
    #[test]
    #[ignore]
    fn compare_fake_capture() {
        let fake = std::path::PathBuf::from(std::env::var("FAKE").unwrap());
        let proj = std::path::PathBuf::from(std::env::var("PROJ").unwrap());
        let page = image::open(fake.join("expected_page.png")).unwrap().to_rgba8();
        let out = image::open(proj.join("source_0.png")).unwrap().to_rgba8();
        let w = out.width();
        let mut first_bad = None;
        let mut checked = 0;
        // Header rows (0..60) are the sticky header, not page content.
        for y in 60..out.height() {
            let (a, b) = (out.view(0, y, w, 1), page.view(0, y.min(page.height() - 1), w, 1));
            if a.pixels().zip(b.pixels()).any(|(p, q)| p.2 != q.2) {
                first_bad = Some(y);
                break;
            }
            checked += 1;
        }
        eprintln!("output {}x{}, page {}x{}, rows identical to the page: 60..{} ({checked} rows), first difference: {first_bad:?}", w, out.height(), page.width(), page.height(), 60 + checked);
    }

    /// Why a tolerant match at distance D fails for two frames.
    /// A=<png> B=<png> D=<shift> cargo test --lib tolerant_rows -- --ignored --nocapture
    #[test]
    #[ignore]
    fn tolerant_rows() {
        let a = image::open(std::env::var("A").unwrap()).unwrap().to_rgba8();
        let b = image::open(std::env::var("B").unwrap()).unwrap().to_rgba8();
        let d: u32 = std::env::var("D").unwrap().parse().unwrap();
        let x_end = a.width() - 48;
        let (pa, pb) = (profile(&a, x_end), profile(&b, x_end));
        let limit = (pa.blocks() as f32 * TOL_ROW_BAD) as usize;
        let (kind, mut bad, mut ok_inf, mut ok_flat) = (0, 0, 0, 0);
        for y in 1..a.height() - d {
            let (ia, ib) = (pa.informative[(y + d) as usize], pb.informative[y as usize]);
            let nb = bad_blocks(pa.row(y + d), pb.row(y), usize::MAX);
            let verdict = if nb > limit { bad += 1; "BAD" } else if ib { ok_inf += 1; "ok-inf" } else { ok_flat += 1; "ok-flat" };
            if verdict == "BAD" {
                eprintln!("y={y:4} {verdict} bad_blocks={nb} (limit {limit}) inf a={ia} b={ib}");
            }
        }
        eprintln!("kind mismatch {kind}, bad {bad}, ok informative {ok_inf}, ok flat {ok_flat}");
    }
}
