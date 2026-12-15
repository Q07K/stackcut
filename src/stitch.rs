//! Joins captured frames into one tall image at the places the capture worked out.
//!
//! Nothing is guessed here: each frame comes with its place on the page. Frames are added as
//! they are captured, and only the rows a frame still contributes are kept (in a temporary
//! file, not in memory), so a very long page does not fill the memory.
//! - Rows at the top or bottom that stay put while the page moves are a sticky header or
//!   footer: the header is kept from the first frame, the footer from the last.
//! - Columns at the right edge that do not move with the page (the scrollbar) are cut off.
//! - Where frames overlap the later one wins (an image still loading in the earlier frame has
//!   had longer to load).

use anyhow::{Result, bail};
use image::RgbaImage;

use crate::capture::logic::scrollbar_margin;
use crate::store::{RowSource, RowStore};

#[derive(Clone, Debug, PartialEq)]
pub struct Joined {
    pub frames: usize,
    pub top_band: u32,
    pub bottom_band: u32,
    /// Columns cut at the right edge because they did not scroll with the page.
    pub crop_right: u32,
    pub width: u32,
    pub height: u32,
}

/// Collects frames in page order and joins them.
#[derive(Default)]
pub struct Joiner {
    w: u32,
    h: u32,
    x_end: u32,
    /// Sticky header / footer rows so far (the smallest over all frame pairs).
    top: u32,
    bottom: u32,
    /// Some pair moved so little that header + footer + move exceed the frame: no bands.
    no_bands: bool,
    /// Per right-edge column (from `x_end`): pixels checked, pixels that did not follow the page.
    checked: Vec<u64>,
    wrong: Vec<u64>,
    /// Earlier frames: place, and the top rows still needed.
    strips: Vec<(u32, RowStore)>,
    /// The latest frame, whole (its rows are needed until the next frame arrives).
    last: Option<(u32, RgbaImage)>,
}

impl Joiner {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn frames(&self) -> usize {
        self.strips.len() + usize::from(self.last.is_some())
    }

    /// Adds the next frame; `offset` is where its top row sits on the page.
    pub fn push(&mut self, frame: RgbaImage, offset: u32) -> Result<()> {
        let Some((at, prev)) = self.last.take() else {
            if offset != 0 {
                bail!("the first frame must be at the top");
            }
            (self.w, self.h) = frame.dimensions();
            self.x_end = self.w - scrollbar_margin(self.w);
            (self.top, self.bottom) = (self.h, self.h);
            let n = (self.w - self.x_end) as usize;
            (self.checked, self.wrong) = (vec![0; n], vec![0; n]);
            self.last = Some((0, frame));
            return Ok(());
        };
        if frame.dimensions() != (self.w, self.h) {
            self.last = Some((at, prev));
            bail!("all frames must have the same size");
        }
        if offset <= at {
            self.last = Some((at, prev));
            bail!("frame places must increase");
        }
        let d = offset - at;
        self.compare(&prev, &frame, d);
        // Of the previous frame, rows from `top + d` down are painted over by this one.
        let keep = (self.top + d).min(self.h);
        let strip = RowStore::from_rgba(&image::imageops::crop_imm(&prev, 0, 0, self.w, keep).to_image())?;
        self.strips.push((at, strip));
        self.last = Some((offset, frame));
        Ok(())
    }

    /// Updates the bands and the scrollbar columns from one pair of frames `d` rows apart.
    fn compare(&mut self, a: &RgbaImage, b: &RgbaImage, d: u32) {
        let (w, h) = (self.w, self.h);
        let n = self.x_end as usize * 4;
        fn row(f: &RgbaImage, y: u32, n: usize) -> &[u8] {
            &f.as_raw()[(y * f.width()) as usize * 4..][..n]
        }
        // Rows nearly alike: most pixels equal. A bar that stays on screen may still change a
        // little (a reading-progress line grows a bit every frame).
        let alike = |p: &[u8], q: &[u8]| {
            let same = p.as_chunks::<4>().0.iter().zip(q.as_chunks::<4>().0).filter(|(x, y)| x.iter().zip(y.iter()).all(|(u, v)| u.abs_diff(*v) <= 8)).count();
            same * 10 >= n / 4 * 9
        };
        // A band row stays put, and is not simply the moved page looking the same (blank space).
        let still = |y: u32| {
            let rb = row(b, y, n);
            alike(row(a, y, n), rb) && (y + d >= h || !alike(row(a, y + d, n), rb))
        };
        let top = (0..self.top.min(h)).take_while(|&y| still(y)).count() as u32;
        let bottom = (0..self.bottom.min(h)).take_while(|&k| still(h - 1 - k)).count() as u32;
        self.top = self.top.min(top);
        self.bottom = self.bottom.min(bottom);
        if d < h && d + self.top + self.bottom > h {
            self.no_bands = true;
        }
        for x in self.x_end..w {
            let i = (x - self.x_end) as usize;
            for y in self.top..(h - self.bottom).saturating_sub(d) {
                self.checked[i] += 1;
                if a.get_pixel(x, y + d) != b.get_pixel(x, y) {
                    self.wrong[i] += 1;
                }
            }
        }
    }

    pub fn finish(mut self) -> Result<(RowStore, Joined)> {
        let Some((last_at, last)) = self.last.take() else { bail!("no frames to join") };
        let h = self.h;
        let pairs = self.strips.len();
        let (top, bottom) = if pairs == 0 || self.no_bands || self.top + self.bottom > h / 3 { (0, 0) } else { (self.top, self.bottom) };
        let crop_right = (0..self.checked.len())
            .find(|&i| self.checked[i] > 0 && self.wrong[i] as f64 > self.checked[i] as f64 * 0.005)
            .map_or(0, |i| self.w - self.x_end - i as u32);
        let out_w = self.w - crop_right;
        let out_h = last_at + h;
        let mut store = RowStore::create(out_w, out_h)?;
        let n = out_w as usize * 4;
        let mut covered = vec![false; out_h as usize];
        let mut paint = |row: &[u8], y_out: u32| {
            store.row_mut(y_out).copy_from_slice(&row[..n]);
            covered[y_out as usize] = true;
        };
        for (k, (at, s)) in self.strips.iter().enumerate() {
            let y0 = if k == 0 { 0 } else { top };
            for y in y0..s.height().min(h - bottom) {
                paint(s.row(y), at + y);
            }
        }
        let wb = self.w as usize * 4;
        for y in if pairs == 0 { 0 } else { top }..h {
            paint(&last.as_raw()[y as usize * wb..][..wb], last_at + y);
        }
        // Frames are further apart than a screen only inside a stretch of one colour (the capture
        // could not see the page move there): carry the row above down.
        for y in 1..out_h {
            if !covered[y as usize] {
                let above = store.row(y - 1).to_vec();
                store.row_mut(y).copy_from_slice(&above);
            }
        }
        let joined = Joined { frames: pairs + 1, top_band: top, bottom_band: bottom, crop_right, width: out_w, height: out_h };
        Ok((store, joined))
    }
}

/// Joins `frames` placed at `offsets` (increasing, first 0).
pub fn join(frames: &[RgbaImage], offsets: &[u32]) -> Result<(RowStore, Joined)> {
    if offsets.len() != frames.len() {
        bail!("one place per frame");
    }
    let mut j = Joiner::new();
    for (f, &at) in frames.iter().zip(offsets) {
        j.push(f.clone(), at)?;
    }
    j.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    fn page(w: u32, h: u32) -> RgbaImage {
        RgbaImage::from_fn(w, h, |x, y| Rgba([(x * 7 + y) as u8, (y * 3) as u8, (x ^ y) as u8, 255]))
    }

    fn frames_of(p: &RgbaImage, vh: u32, at: &[u32], header: u32, bar: u32) -> Vec<RgbaImage> {
        at.iter()
            .enumerate()
            .map(|(k, &y)| {
                let mut f = image::imageops::crop_imm(p, 0, y, p.width(), vh).to_image();
                for yy in 0..header {
                    for x in 0..p.width() {
                        f.put_pixel(x, yy, Rgba([9, 9, 9, 255]));
                    }
                }
                // Scrollbar: its thumb moves down every frame.
                for yy in 0..vh {
                    for x in p.width() - bar..p.width() {
                        let on = (yy / 20) as usize == k;
                        f.put_pixel(x, yy, if on { Rgba([90, 90, 90, 255]) } else { Rgba([240, 240, 240, 255]) });
                    }
                }
                f
            })
            .collect()
    }

    #[test]
    fn joins_at_given_places() {
        let p = page(200, 1000);
        let at = [0, 150, 300, 420];
        let (s, j) = join(&frames_of(&p, 300, &at, 0, 0), &at).unwrap();
        assert_eq!((j.height, j.top_band, j.bottom_band, j.crop_right), (720, 0, 0, 0));
        for y in [0, 149, 150, 500, 719] {
            assert_eq!(s.row(y), &p.as_raw()[y as usize * 800..][..800], "row {y}");
        }
    }

    #[test]
    fn header_kept_once_and_scrollbar_cut() {
        let p = page(200, 1000);
        let at = [0, 200, 400, 600];
        let (s, j) = join(&frames_of(&p, 300, &at, 30, 12), &at).unwrap();
        assert_eq!((j.top_band, j.crop_right, j.width, j.height), (30, 12, 188, 900));
        for y in [30, 260, 640, 899] {
            assert_eq!(s.row(y), &p.as_raw()[y as usize * 800..][..188 * 4], "row {y}");
        }
    }

    #[test]
    fn bar_that_changes_a_little_is_still_kept_once() {
        // A fixed bar at the top with a reading-progress line in it that grows every frame.
        let p = page(200, 1000);
        let at = [0, 200, 400, 600];
        let mut f = frames_of(&p, 300, &at, 0, 0);
        for (k, fr) in f.iter_mut().enumerate() {
            for y in 0..6 {
                for x in 0..200 {
                    let on = y < 3 && x < 20 + k as u32 * 10;
                    fr.put_pixel(x, y, if on { Rgba([0, 0, 0, 255]) } else { Rgba([238, 238, 238, 255]) });
                }
            }
        }
        let (s, j) = join(&f, &at).unwrap();
        assert_eq!(j.top_band, 6);
        // Below the first frame the page runs on with no bar in it.
        for y in [206, 300, 405, 610, 899] {
            assert_eq!(s.row(y), &p.as_raw()[y as usize * 800..][..j.width as usize * 4], "row {y}");
        }
    }

    #[test]
    fn page_that_repeats_is_not_taken_for_a_bar() {
        // The first 40 rows of every 200 repeat, and the frames are 200 rows apart: the top
        // rows of every frame look the same as in the frame before, exactly or nearly (a few
        // pixels differ each time), as a bar would. But they move with the page, so they are
        // no bar, and nothing is left out.
        for nearly in [false, true] {
            let p = RgbaImage::from_fn(200, 1000, |x, y| {
                let k = y / 200;
                if y % 200 < 40 {
                    let v = ((x * 7 + (y % 200) * 3) % 251) as u8;
                    let changed = nearly && (x + k * 13) % 25 == 0;
                    if changed { Rgba([255 - v, v, 0, 255]) } else { Rgba([v, v / 2, 255 - v, 255]) }
                } else {
                    Rgba([(x * 7 + y) as u8, (y * 3) as u8, (x ^ y) as u8, 255])
                }
            });
            let at = [0, 200, 400, 600];
            let (s, j) = join(&frames_of(&p, 300, &at, 0, 0), &at).unwrap();
            assert_eq!((j.top_band, j.bottom_band), (0, 0), "nearly={nearly}");
            for y in [0, 150, 201, 230, 399, 405, 450, 899] {
                assert_eq!(s.row(y), &p.as_raw()[y as usize * 800..][..j.width as usize * 4], "nearly={nearly} row {y}");
            }
        }
    }

    #[test]
    fn far_apart_frames_fill_the_gap_with_the_row_above() {
        let p = RgbaImage::from_pixel(50, 1000, Rgba([5, 5, 5, 255]));
        let at = [0, 250];
        let (s, j) = join(&frames_of(&p, 100, &at, 0, 0), &at).unwrap();
        assert_eq!(j.height, 350);
        assert_eq!(s.row(170), s.row(10));
    }

    #[test]
    fn bad_places_are_refused() {
        let p = page(50, 400);
        let f = frames_of(&p, 100, &[0, 50], 0, 0);
        assert!(join(&f, &[0, 0]).is_err());
        assert!(join(&f, &[0]).is_err());
        assert!(join(&f, &[5, 50]).is_err());
    }
}
