//! Platform-independent part of the scrolling capture.
//!
//! The page is scrolled by a fixed number of wheel notches per step, and each frame's place
//! on the page is computed from that: notches × pixels per notch. Pixels per notch depends on
//! the PC (Windows wheel setting, display scale) and the browser (zoom), so it is measured on
//! the first step, from the frames themselves. After that each frame is only checked at the
//! place it should be; a step that did not land there (the last one, at the bottom of the
//! page) is measured again.
//!
//! The loop talks to the outside world only through [`Backend`], so it is tested with a fake
//! page (including one with moving content) without sending any real input.

use anyhow::Result;
use image::RgbaImage;

/// Upper bound on notches per wheel event (keeps `120 * notches` far away from overflow).
pub const MAX_NOTCHES: u32 = 100;
/// Part of the viewport one step scrolls. The rest overlaps the previous frame, which leaves
/// room for a sticky header or footer and for the check at the computed place.
const STEP_FRACTION: f32 = 0.75;
/// Rows of the frame compared when checking a place (and the least overlap that counts).
const MIN_OVERLAP: u32 = 24;
/// Steps in a row that change nothing before the page counts as ended.
const END_STEPS: u32 = 3;

/// `MOUSEINPUT::mouseData` for scrolling *down* by `notches` (negative wheel delta,
/// reinterpreted as the `u32` the struct field expects).
pub fn wheel_mouse_data(notches: u32) -> u32 {
    let n = notches.min(MAX_NOTCHES) as i32;
    (-(120 * n)) as u32
}

/// GDI gives BGRA (alpha undefined for screen bitmaps); convert to RGBA, alpha 255.
pub fn bgra_to_rgba_in_place(buf: &mut [u8]) {
    for px in buf.as_chunks_mut::<4>().0 {
        px.swap(0, 2);
        px[3] = 255;
    }
}

/// The side-effecting operations the capture loop needs.
pub trait Backend {
    /// Grabs the content area as it is on screen right now.
    fn grab(&mut self) -> Result<RgbaImage>;
    /// Sends one wheel event scrolling down. `Ok(false)` = not sent because the target is no
    /// longer the foreground window (treated as a stop).
    fn wheel(&mut self, notches: u32) -> Result<bool>;
    /// True when the user asked to stop (cancel flag, Esc, focus lost). May latch.
    fn should_stop(&mut self) -> bool;
    fn sleep_ms(&mut self, ms: u32);
    /// Monotonic milliseconds.
    fn now_ms(&self) -> u64;
}

#[derive(Clone, Debug)]
pub struct LoopParams {
    /// Pixels one notch should scroll, worked out from the system settings (None = unknown).
    /// Only sizes the first step: the distance is then measured.
    pub predicted_px_per_notch: Option<f32>,
    /// Stop once the page captured is this tall (a page that never ends).
    pub max_height: u32,
}

#[derive(Default)]
pub struct LoopOutcome {
    /// Where each frame handed over sits on the page (its top row), first frame at 0.
    pub offsets: Vec<u32>,
    pub cancelled: bool,
    /// The page stopped moving.
    pub reached_end: bool,
    /// Measured pixels per notch, if a step could be measured.
    pub px_per_notch: Option<f32>,
    /// Stopped at `max_height`.
    pub too_tall: bool,
}

/// A frame reduced to one grey value per 16-pixel block of each row: cheap to compare, and
/// small moving things (snow, a blinking cursor) change only a block or two of a row.
pub struct Profile {
    blocks: usize,
    rows: Vec<u8>,
    height: u32,
}

const BLOCK: usize = 16;
/// Rows averaged together in a profile.
const SMOOTH: usize = 8;

impl Profile {
    /// `x_end`: columns from here to the right edge are left out (the scrollbar lives there).
    pub fn new(img: &RgbaImage, x_end: u32) -> Self {
        let blocks = (x_end as usize / BLOCK).max(1);
        let w = img.width() as usize * 4;
        let mut rows = Vec::with_capacity(blocks * img.height() as usize);
        for row in img.as_raw().chunks_exact(w) {
            for b in 0..blocks {
                let px = &row[b * BLOCK * 4..((b + 1) * BLOCK * 4).min(w)];
                let sum: u32 = px.as_chunks::<4>().0.iter().map(|p| (p[0] as u32 * 2 + p[1] as u32 * 5 + p[2] as u32) / 8).sum();
                rows.push((sum / (px.len() / 4).max(1) as u32) as u8);
            }
        }
        // Each row averaged with the rows below it. Chrome scrolls by fractions of a pixel, so
        // a thin line is drawn split over two rows differently in every frame; over a few rows
        // it comes out the same.
        let h = img.height() as usize;
        let mut smooth = vec![0u8; rows.len()];
        for b in 0..blocks {
            let mut sum: u32 = (0..SMOOTH.min(h)).map(|y| rows[y * blocks + b] as u32).sum();
            for y in 0..h {
                let n = SMOOTH.min(h - y) as u32;
                smooth[y * blocks + b] = ((sum + n / 2) / n) as u8;
                sum -= rows[y * blocks + b] as u32;
                if y + SMOOTH < h {
                    sum += rows[(y + SMOOTH) * blocks + b] as u32;
                }
            }
        }
        let rows = smooth;
        Self { blocks, rows, height: img.height() }
    }

    fn row(&self, y: u32) -> &[u8] {
        let s = y as usize * self.blocks;
        &self.rows[s..s + self.blocks]
    }

}

/// Rows equal but for a few blocks (moving bits). `tol`: how far a block may differ.
fn rows_within(a: &[u8], b: &[u8], tol: u8) -> bool {
    let bad = a.iter().zip(b).filter(|(x, y)| x.abs_diff(**y) > tol).count();
    bad <= (a.len() / 10).max(2)
}

/// Mean difference per block between `b` and `a` scrolled up by `d` rows, over their overlap.
fn error(a: &Profile, b: &Profile, d: u32) -> f32 {
    let h = a.height.min(b.height);
    let rows = h.saturating_sub(d);
    if rows == 0 {
        return f32::MAX;
    }
    let sum: u64 = (0..rows).map(|y| a.row(y + d).iter().zip(b.row(y)).map(|(x, y)| u64::from(x.abs_diff(*y))).sum::<u64>()).sum();
    sum as f32 / (rows as usize * a.blocks) as f32
}

/// The distance in `range` where `b` differs least from `a` (the smaller one on a tie). None when
/// all of them compare the same: nothing on the frames to go by (a plain stretch of the page).
fn closest(a: &Profile, b: &Profile, range: std::ops::RangeInclusive<u32>, min_overlap: u32) -> Option<u32> {
    let h = a.height.min(b.height);
    let errs: Vec<(u32, f32)> = range.filter(|&d| d > 0 && d + min_overlap <= h).map(|d| (d, error(a, b, d))).collect();
    let (d, lo) = errs.iter().copied().min_by(|x, y| x.1.total_cmp(&y.1).then(x.0.cmp(&y.0)))?;
    let hi = errs.iter().map(|e| e.1).fold(0.0f32, f32::max);
    (hi - lo >= 0.5).then_some(d)
}

/// The screen did not change, so the page is at its end. Two parts:
/// - the page: rows where they were, allowing small moving bits (snow, a cursor);
/// - the scrollbar column, compared closely: the page cannot draw there, and the scrollbar
///   moves on any scroll, even where the page looks the same (one plain colour).
pub fn still(a: &RgbaImage, b: &RgbaImage) -> bool {
    if a.as_raw() == b.as_raw() {
        return true;
    }
    if a.dimensions() != b.dimensions() {
        return false;
    }
    let (w, h) = a.dimensions();
    let x_end = w - scrollbar_margin(w);
    let (pa, pb) = (Profile::new(a, x_end), Profile::new(b, x_end));
    // Nothing was drawn again here, so the rows are the same to rounding: pale pages, whose
    // bands differ by a few levels only, still show a move.
    let page = (0..h).filter(|&y| rows_within(pa.row(y), pb.row(y), 2)).count() as u32;
    let bar = |img: &RgbaImage, y: u32| {
        let px = &img.as_raw()[(y * w + x_end) as usize * 4..(y * w + w) as usize * 4];
        px.as_chunks::<4>().0.iter().map(|p| (p[0] as u32 * 2 + p[1] as u32 * 5 + p[2] as u32) / 8).sum::<u32>() / (w - x_end)
    };
    let bar_same = (0..h).filter(|&y| bar(a, y).abs_diff(bar(b, y)) <= 2).count() as u32;
    page * 10 >= h * 9 && bar_same * 20 >= h * 19
}

/// Waits for the page to finish scrolling after a wheel event and returns the frame. First
/// waits (briefly) for the screen to change, then until two grabs in a row are the same as
/// far as the page goes, at most `max_ms` in all. None = stop requested.
fn settle<B: Backend + ?Sized>(b: &mut B, before: &RgbaImage, max_ms: u32) -> Result<Option<RgbaImage>> {
    const POLL: u32 = 30;
    // Input reaches the page and smooth scrolling starts within this.
    const START: u64 = 250;
    let start = b.now_ms();
    let mut prev: Option<RgbaImage> = None;
    loop {
        b.sleep_ms(POLL);
        if b.should_stop() {
            return Ok(None);
        }
        let cur = b.grab()?;
        let waited = b.now_ms().saturating_sub(start);
        if waited >= u64::from(max_ms) {
            return Ok(Some(cur));
        }
        if prev.is_none() && cur.as_raw() == before.as_raw() && waited < START {
            continue; // not started yet
        }
        if let Some(prev_img) = &prev
            && still(prev_img, &cur)
        {
            return Ok(Some(cur));
        }
        prev = Some(cur);
    }
}

/// Columns kept out of comparisons at the right edge (scrollbar).
pub fn scrollbar_margin(width: u32) -> u32 {
    ((width as f32 * 0.025).round() as u32).clamp(16, 48).min(width / 4)
}

/// The scroll/grab loop. Hands every frame and its place on the page to `sink` as it is taken.
/// Ends when the page stops moving, at `max_height`, or on stop.
pub fn run_loop<B: Backend + ?Sized>(b: &mut B, p: &LoopParams, sink: &mut dyn FnMut(&RgbaImage, u32) -> Result<()>) -> Result<LoopOutcome> {
    const SETTLE_MAX_MS: u32 = 1500;
    let mut out = LoopOutcome::default();
    let first = b.grab()?;
    let x_end = first.width() - scrollbar_margin(first.width());
    let first = match settle(b, &first, 400)? {
        Some(f) => f,
        None => {
            out.cancelled = true;
            return Ok(out);
        }
    };
    let view_h = first.height();
    // A full-range comparison needs this much overlap to mean something.
    let wide_overlap = (view_h / 8).max(MIN_OVERLAP);

    // Notches per step, from the distance per notch; one notch when nothing is known.
    let notches_for = |ppn: f64| ((view_h as f64 * STEP_FRACTION as f64 / ppn.max(1.0)).floor() as u32).clamp(1, MAX_NOTCHES);
    let predicted: Option<f64> = p.predicted_px_per_notch.map(f64::from).filter(|v| *v >= 1.0);
    let mut ppn = predicted;
    let mut n = ppn.map_or(1, notches_for);
    let mut measured = false;
    // A frame whose place is known, and the notches sent up to it. Every place after it is
    // computed from there (a notch is rarely a whole number of pixels, so places are not added
    // up step by step), and the distance per notch is refined from there.
    let mut anchor = (0u32, 0u64);
    // Distances per notch that agree with every step seen since the anchor.
    let mut bounds = (0.0f64, f64::INFINITY);
    let mut notches = 0u64;
    let mut idle = 0;

    // The newest frame is handed on only once the page has moved past it: the step that
    // reached the bottom of the page moved less than asked, and is measured again at the end.
    let mut last = first;
    let mut last_p = Profile::new(&last, x_end);
    let mut at = 0u32;
    let mut prev: Option<(Profile, u32)> = None;
    let mut last_step = 0u32;

    loop {
        if at + view_h >= p.max_height {
            out.too_tall = true;
            break;
        }
        if b.should_stop() || !b.wheel(n)? {
            out.cancelled = true;
            break;
        }
        notches += u64::from(n);
        let Some(frame) = settle(b, &last, SETTLE_MAX_MS)? else {
            out.cancelled = true;
            break;
        };
        if still(&last, &frame) {
            // The screen did not change at all: the end of the page. Checked over a few steps
            // in case the page was slow to move.
            idle += 1;
            if idle >= END_STEPS {
                out.reached_end = true;
                break;
            }
            continue;
        }
        idle = 0;
        let frame_p = Profile::new(&frame, x_end);
        let place = |ppn: f64| anchor.0 as f64 + (notches - anchor.1) as f64 * ppn;
        let expected = ppn.map_or(0, |v| (place(v).round() as u32).saturating_sub(at));
        let d = if !measured || expected == 0 || expected + MIN_OVERLAP > view_h {
            // Distance not known yet: look over the whole frame.
            match closest(&last_p, &frame_p, 1..=view_h, wide_overlap) {
                Some(d) => {
                    measured = true;
                    if d.abs_diff(expected) > 2 {
                        // The prediction was off (page zoom, another browser): measured here.
                        let v = d as f64 / n as f64;
                        ppn = Some(v);
                        n = notches_for(v);
                        anchor = (at + d, notches);
                        bounds = (0.0, f64::INFINITY);
                    }
                    d
                }
                None => expected.max(1),
            }
        } else {
            // Where computed, give or take the page's rounding.
            match closest(&last_p, &frame_p, expected.saturating_sub(2)..=expected + 2, MIN_OVERLAP) {
                Some(d) => {
                    // Narrow down the distance per notch: the prediction while it agrees,
                    // else the middle of what agrees.
                    let since = (notches - anchor.1) as f64;
                    let rel = (at + d - anchor.0) as f64;
                    bounds = (bounds.0.max((rel - 1.0) / since), bounds.1.min((rel + 1.0) / since));
                    ppn = match predicted {
                        Some(v) if bounds.0 <= v && v <= bounds.1 => Some(v),
                        _ if bounds.0 <= bounds.1 => Some((bounds.0 + bounds.1) / 2.0),
                        _ => ppn,
                    };
                    d
                }
                // A plain stretch: nothing to check against, the computed place.
                None => expected,
            }
        };
        sink(&last, at)?;
        out.offsets.push(at);
        prev = Some((std::mem::replace(&mut last_p, frame_p), at));
        last = frame;
        at += d;
        last_step = d;
    }
    // The last frame: at the end of the page it may have moved less than asked. Where it
    // differs least from the one before (it cannot have moved further than asked).
    if out.reached_end
        && let Some((prev_p, prev_at)) = &prev
        && let Some(d) = closest(prev_p, &last_p, 1..=last_step, MIN_OVERLAP)
    {
        at = prev_at + d;
    }
    sink(&last, at)?;
    out.offsets.push(at);
    out.px_per_notch = ppn.filter(|_| measured).map(|v| v as f32);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    #[test]
    fn wheel_data() {
        assert_eq!(wheel_mouse_data(1) as i32, -120);
        assert_eq!(wheel_mouse_data(6) as i32, -720);
        assert_eq!(wheel_mouse_data(10_000) as i32, -120 * MAX_NOTCHES as i32);
    }

    /// A tall test page: varied content, a flat stretch, and an optional sticky header.
    fn page(w: u32, h: u32) -> RgbaImage {
        RgbaImage::from_fn(w, h, |x, y| {
            if (1500..2600).contains(&y) {
                Rgba([10, 10, 14, 255]) // long dark gap, like between webtoon panels
            } else {
                // Non-repeating texture in 7 x 3 cells, like text and pictures.
                let mut h = (x / 7).wrapping_mul(0x9E37_79B9) ^ (y / 3).wrapping_mul(0x85EB_CA6B);
                h ^= h >> 15;
                h = h.wrapping_mul(0x2C1B_3C6D);
                h ^= h >> 12;
                Rgba([h as u8, (h >> 8) as u8, (h >> 16) as u8, 255])
            }
        })
    }

    /// Fake browser: a viewport over `page`, a wheel notch scrolls `ppn` pixels (fractional,
    /// like a real one), `header` rows stay put, and `snow` paints moving dots on each grab.
    struct Fake {
        page: RgbaImage,
        view_h: u32,
        header: u32,
        ppn: f64,
        pos: f64,
        snow: bool,
        grabs: u32,
        now: u64,
        wheels: u32,
        truncate: bool,
        scrollbar: bool,
        /// Draw the page at fractional positions, as Chrome does: rows blend into the next.
        subpixel: bool,
    }

    impl Fake {
        fn max_pos(&self) -> f64 {
            (self.page.height() - self.view_h) as f64
        }
    }

    impl Backend for Fake {
        fn grab(&mut self) -> Result<RgbaImage> {
            self.grabs += 1;
            let top = if self.truncate { self.pos.floor() } else { self.pos.round() } as u32;
            let w = self.page.width();
            let mut f = image::imageops::crop_imm(&self.page, 0, top, w, self.view_h).to_image();
            let frac = self.pos - self.pos.floor();
            if self.subpixel && frac > 0.0 {
                let base = self.pos.floor() as u32;
                for y in 0..self.view_h {
                    let next = (base + y + 1).min(self.page.height() - 1);
                    for x in 0..w {
                        let (p, q) = (self.page.get_pixel(x, base + y), self.page.get_pixel(x, next));
                        let c = |i: usize| (p[i] as f64 * (1.0 - frac) + q[i] as f64 * frac).round() as u8;
                        f.put_pixel(x, y, Rgba([c(0), c(1), c(2), 255]));
                    }
                }
            }
            for y in 0..self.header.min(self.view_h) {
                for x in 0..w {
                    f.put_pixel(x, y, Rgba([200, 30, 30, 255]));
                }
            }
            if self.scrollbar {
                // Chrome's scrollbar: a 12 px column, the thumb where the view is on the page.
                let ph = self.page.height() as f64;
                let t0 = (top as f64 / ph * self.view_h as f64) as u32;
                let t1 = t0 + ((self.view_h as f64 / ph * self.view_h as f64) as u32).max(20);
                for y in 0..self.view_h {
                    let c = if (t0..t1).contains(&y) { 140 } else { 241 };
                    for x in w - 12..w {
                        f.put_pixel(x, y, Rgba([c, c, c, 255]));
                    }
                }
            }
            if self.snow {
                // A few dots that move every grab.
                for k in 0..60u32 {
                    let x = (k * 97 + self.grabs * 13) % w;
                    let y = (k * 53 + self.grabs * 29) % self.view_h;
                    for dy in 0..3 {
                        for dx in 0..3 {
                            if x + dx < w && y + dy < self.view_h {
                                f.put_pixel(x + dx, y + dy, Rgba([255, 255, 255, 255]));
                            }
                        }
                    }
                }
            }
            Ok(f)
        }
        fn wheel(&mut self, notches: u32) -> Result<bool> {
            self.wheels += 1;
            self.pos = (self.pos + notches as f64 * self.ppn).min(self.max_pos());
            Ok(true)
        }
        fn should_stop(&mut self) -> bool {
            false
        }
        fn sleep_ms(&mut self, ms: u32) {
            self.now += u64::from(ms);
        }
        fn now_ms(&self) -> u64 {
            self.now
        }
    }

    fn fake(ppn: f64, header: u32, snow: bool) -> Fake {
        Fake { page: page(400, 9000), view_h: 700, header, ppn, pos: 0.0, snow, grabs: 0, now: 0, wheels: 0, truncate: false, scrollbar: false, subpixel: false }
    }

    fn check(f: &Fake, r: &Run) {
        let out = &r.out;
        assert!(out.reached_end, "should reach the end");
        assert_eq!(*out.offsets.last().unwrap() as f64, f.max_pos(), "last frame at the bottom");
        assert!(out.offsets.windows(2).all(|w| w[1] > w[0]), "offsets increase");
        assert_eq!(r.joined.frames, out.offsets.len());
    }

    struct Run {
        out: LoopOutcome,
        store: crate::store::RowStore,
        joined: crate::stitch::Joined,
    }

    fn run(f: &mut Fake, predicted: Option<f32>) -> Run {
        let mut j = crate::stitch::Joiner::new();
        let out = run_loop(f, &LoopParams { predicted_px_per_notch: predicted, max_height: 1_000_000 }, &mut |img, at| j.push(img.clone(), at)).unwrap();
        let (store, joined) = j.finish().unwrap();
        Run { out, store, joined }
    }

    /// The joined page equals the real page, row for row.
    fn assert_joins(f: &Fake, r: &Run) {
        use crate::store::RowSource;
        assert_eq!(r.store.height(), f.page.height());
        let w = r.store.width() as usize * 4;
        for y in [f.header + 5, 800, 1499, 1700, 2650, 4321, 7000, 8999] {
            let want = &f.page.as_raw()[y as usize * f.page.width() as usize * 4..][..w];
            assert_eq!(r.store.row(y), want, "row {y}");
        }
    }

    #[test]
    fn predicted_distance_is_used_and_checked() {
        let mut f = fake(208.333, 0, false);
        let r = run(&mut f, Some(208.333));
        check(&f, &r);
        // 75 % of 700 rows at 208 px a notch: 2 notches a step, not 1.
        assert!(r.joined.frames < 9000 / 400 + 3, "{} frames", r.joined.frames);
        assert_joins(&f, &r);
    }

    #[test]
    fn wrong_prediction_is_corrected_by_measuring() {
        // Browser zoomed out, Edge, other Windows setting: the real distance differs.
        let mut f = fake(90.0, 0, false);
        let r = run(&mut f, Some(208.333));
        check(&f, &r);
        assert!((r.out.px_per_notch.unwrap() - 90.0).abs() < 1.0);
        assert_joins(&f, &r);
    }

    #[test]
    fn unknown_distance_is_measured() {
        let mut f = fake(133.33, 0, false);
        let r = run(&mut f, None);
        check(&f, &r);
        assert_joins(&f, &r);
    }

    #[test]
    fn moving_content_does_not_break_the_capture() {
        let mut f = fake(208.333, 0, true);
        let r = run(&mut f, Some(208.333));
        check(&f, &r);
        // Settling does not wait for the snow to stop: well under a second a step.
        let per_step = f.now / r.joined.frames as u64;
        assert!(per_step < 1000, "{per_step} ms a step");
        use crate::store::RowSource;
        assert_eq!(r.store.height(), f.page.height());
    }

    #[test]
    fn sticky_header_is_kept_once() {
        let mut f = fake(150.0, 60, false);
        let r = run(&mut f, Some(150.0));
        check(&f, &r);
        assert_eq!(r.joined.top_band, 60);
        assert_joins(&f, &r);
    }

    #[test]
    fn page_that_truncates_its_position_is_at_most_a_row_off() {
        // Whether a browser rounds or truncates a fractional position is not known. Where the
        // frames show the place it is found either way; through a blank stretch it is computed,
        // and may be a row off there (invisible: the stretch is blank).
        let mut f = fake(208.333, 0, false);
        f.truncate = true;
        let r = run(&mut f, None);
        assert!(r.out.reached_end);
        assert!((*r.out.offsets.last().unwrap() as f64 - f.max_pos()).abs() <= 1.0, "{:?}", r.out.offsets);
    }

    #[test]
    fn short_page_ends_at_once() {
        let mut f = fake(208.333, 0, false);
        f.page = page(400, 900);
        let r = run(&mut f, Some(208.333));
        assert!(r.out.reached_end);
        assert_eq!(r.out.offsets, vec![0, 200]);
    }

    #[test]
    fn very_long_page_has_no_frame_limit() {
        let mut f = fake(208.333, 0, false);
        f.page = page(64, 60_000);
        let r = run(&mut f, Some(208.333));
        check(&f, &r);
        assert!(r.joined.frames > 100);
    }

    #[test]
    fn faint_page_is_followed_to_the_end() {
        // Like the ruler test page: pale colour bands 1000 rows tall, a faint tick every 100
        // rows at the edges, a small label at each band. Mostly one colour row to row.
        let pale = [[240, 230, 230], [240, 236, 210], [236, 246, 226], [216, 240, 214], [226, 240, 246]];
        let mut f = fake(208.333, 0, false);
        f.page = RgbaImage::from_fn(600, 20_000, |x, y| {
            let c = pale[(y / 1000) as usize % pale.len()];
            let tick = y % 100 == 0 && !(40..560).contains(&x);
            let label = y % 1000 < 30 && (60..140).contains(&x) && (x / 4 + y / 3 + y / 1000 * 5) % 3 == 0;
            let edge = y % 1000 < 2;
            // The page ends in a dark block with some text, as the real one does.
            let end = y >= 20_000 - 160;
            let end_text = end && (200..400).contains(&x) && (y / 3 + x / 5) % 4 == 0;
            if end_text { Rgba([250, 250, 250, 255]) } else if end { Rgba([17, 17, 17, 255]) } else if tick || label || edge { Rgba([90, 90, 90, 255]) } else { Rgba([c[0], c[1], c[2], 255]) }
        });
        f.view_h = 900;
        f.scrollbar = true;
        f.subpixel = true;
        let r = run(&mut f, Some(208.333));
        check(&f, &r);
        use crate::store::RowSource;
        assert_eq!(r.store.height(), 20_000);
        // The dark line at the top of every band lands on its row, give or take the blend.
        for band in [1u32, 7, 15, 19] {
            let y = band * 1000;
            let dark = |y: u32| r.store.row(y)[300 * 4] < 160;
            assert!(dark(y) || dark(y + 1) || dark(y - 1), "band line {y}");
        }
    }
}
