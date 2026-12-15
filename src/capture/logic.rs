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
/// A step counts as landing where expected when this share of the checked rows match.
const MATCH: f32 = 0.85;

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

impl Profile {
    /// `x_end`: columns from here to the right edge are left out (the scrollbar lives there).
    pub fn new(img: &RgbaImage, x_end: u32) -> Self {
        let blocks = (x_end as usize / BLOCK).max(1);
        let w = img.width() as usize * 4;
        let mut rows = Vec::with_capacity(blocks * img.height() as usize);
        for row in img.as_raw().chunks_exact(w) {
            for b in 0..blocks {
                let px = &row[b * BLOCK * 4..((b + 1) * BLOCK * 4).min(w)];
                let sum: u32 = px.chunks_exact(4).map(|p| (p[0] as u32 * 2 + p[1] as u32 * 5 + p[2] as u32) / 8).sum();
                rows.push((sum / (px.len() / 4).max(1) as u32) as u8);
            }
        }
        Self { blocks, rows, height: img.height() }
    }

    fn row(&self, y: u32) -> &[u8] {
        let s = y as usize * self.blocks;
        &self.rows[s..s + self.blocks]
    }

    /// A row with something on it: flat rows (blank page, solid bars) match anywhere.
    fn informative(&self, y: u32) -> bool {
        let r = self.row(y);
        let (lo, hi) = r.iter().fold((255u8, 0u8), |(lo, hi), &v| (lo.min(v), hi.max(v)));
        hi - lo > 12
    }
}

fn rows_match(a: &[u8], b: &[u8]) -> bool {
    // Mostly equal: a few blocks may differ (moving bits), the rest within rounding.
    let bad = a.iter().zip(b).filter(|(x, y)| x.abs_diff(**y) > 10).count();
    bad <= (a.len() / 10).max(2)
}

/// How well `b` fits `a` scrolled up by `d` rows: the share of `b`'s informative rows in the
/// overlap that match. None when the overlap has nothing to go by (flat, or too small).
/// `stride` > 1 checks every stride-th row (for searches).
fn fit(a: &Profile, b: &Profile, d: u32, stride: u32) -> Option<f32> {
    let h = a.height.min(b.height);
    if d + MIN_OVERLAP > h {
        return None;
    }
    let (mut checked, mut good) = (0u32, 0u32);
    for y in (0..h - d).step_by(stride as usize) {
        if !b.informative(y) {
            continue;
        }
        checked += 1;
        if rows_match(a.row(y + d), b.row(y)) {
            good += 1;
        }
    }
    (checked >= 8).then(|| good as f32 / checked as f32)
}

/// Average difference between `b` and `a` scrolled up by `d` rows, over `b`'s informative
/// rows: tells apart distances one row apart that all fit.
fn error(a: &Profile, b: &Profile, d: u32) -> f32 {
    let h = a.height.min(b.height);
    let (mut sum, mut rows) = (0u64, 0u64);
    for y in 0..h.saturating_sub(d) {
        if b.informative(y) {
            sum += a.row(y + d).iter().zip(b.row(y)).map(|(x, y)| u64::from(x.abs_diff(*y))).sum::<u64>();
            rows += 1;
        }
    }
    if rows == 0 { f32::MAX } else { sum as f32 / rows as f32 }
}

/// `d`, or a neighbour that fits clearly better (where only moving bits are left to compare,
/// none does, and `d` stays).
fn sharpen(a: &Profile, b: &Profile, d: u32) -> u32 {
    let h = a.height.min(b.height);
    let err = |c: u32| if c > 0 && c + MIN_OVERLAP <= h && fit(a, b, c, 1).is_some_and(|s| s >= MATCH) { error(a, b, c) } else { f32::MAX };
    let here = err(d);
    [d.saturating_sub(1), d + 1]
        .into_iter()
        .map(|c| (c, err(c)))
        .filter(|&(_, e)| e < here * 0.7)
        .min_by(|x, y| x.1.total_cmp(&y.1))
        .map_or(d, |(c, _)| c)
}

/// Same frame as far as the page goes (moving bits aside).
fn same(a: &Profile, b: &Profile) -> bool {
    let h = a.height.min(b.height);
    let good = (0..h).filter(|&y| rows_match(a.row(y), b.row(y))).count() as u32;
    good * 10 >= h * 9
}

/// The page is where it was (moving bits aside).
pub fn looks_same(a: &RgbaImage, b: &RgbaImage) -> bool {
    if a.dimensions() != b.dimensions() {
        return false;
    }
    let x_end = a.width() - scrollbar_margin(a.width());
    a.as_raw() == b.as_raw() || same(&Profile::new(a, x_end), &Profile::new(b, x_end))
}

/// The distance in `range` that fits best, if it fits well and better than not moving at all.
fn search(a: &Profile, b: &Profile, range: std::ops::RangeInclusive<u32>) -> Option<u32> {
    let still = fit(a, b, 0, 1).unwrap_or(0.0);
    // A quick pass on every third row, then the close calls on every row (sampling can make a
    // distance one row off look as good as the right one).
    let mut quick: Vec<(u32, f32)> = range.filter(|&d| d > 0).filter_map(|d| fit(a, b, d, 3).map(|s| (d, s))).collect();
    let top = quick.iter().map(|c| c.1).fold(0.0f32, f32::max);
    quick.retain(|c| c.1 >= top - 0.1);
    quick.sort_by(|x, y| y.1.total_cmp(&x.1));
    quick.truncate(32);
    let (d, s) = quick
        .into_iter()
        .filter_map(|(d, _)| fit(a, b, d, 1).map(|s| (d, s)))
        .max_by(|x, y| x.1.total_cmp(&y.1).then_with(|| error(a, b, y.0).total_cmp(&error(a, b, x.0))))?;
    (s >= MATCH && s > still + 0.1).then(|| sharpen(a, b, d))
}

/// What one step did.
#[derive(Debug, PartialEq)]
enum Moved {
    /// The page did not move.
    No,
    /// Moved this far, seen on the frames.
    Seen(u32),
    /// Nothing on the frames to tell (a blank stretch): the computed distance.
    Assumed(u32),
}

/// How far the page moved from `a` to `b` when `expected` rows were asked for.
fn measure(a: &Profile, b: &Profile, a_img: &RgbaImage, b_img: &RgbaImage, expected: u32) -> Moved {
    if a_img.as_raw() == b_img.as_raw() {
        return Moved::No;
    }
    // Landed where computed (a row either way: the page may round the position differently).
    if [expected.saturating_sub(1), expected, expected + 1].into_iter().any(|d| d > 0 && fit(a, b, d, 1).is_some_and(|s| s >= MATCH)) {
        return Moved::Seen(sharpen(a, b, expected));
    }
    match fit(a, b, expected, 1) {
        // Nothing to compare at that place (blank stretch of the page): trust the computation,
        // unless the frame is unchanged apart from moving bits.
        None if !same(a, b) => return Moved::Assumed(expected),
        _ => {}
    }
    match search(a, b, 1..=a.height.saturating_sub(MIN_OVERLAP)) {
        Some(d) => Moved::Seen(d),
        None if same(a, b) => Moved::No,
        // Changed, but it fits nowhere (the page swapped its content). Keep the computed place.
        None => Moved::Assumed(expected),
    }
}

/// Waits for the page to finish scrolling after a wheel event and returns the frame. First
/// waits (briefly) for the screen to change, then until two grabs in a row are the same as
/// far as the page goes, at most `max_ms` in all. None = stop requested.
fn settle<B: Backend + ?Sized>(b: &mut B, before: &RgbaImage, x_end: u32, max_ms: u32) -> Result<Option<RgbaImage>> {
    const POLL: u32 = 30;
    // Input reaches the page and smooth scrolling starts within this.
    const START: u64 = 250;
    let start = b.now_ms();
    let mut prev: Option<(RgbaImage, Profile)> = None;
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
        let p = Profile::new(&cur, x_end);
        if let Some((prev_img, prev_p)) = &prev
            && (prev_img.as_raw() == cur.as_raw() || same(prev_p, &p))
        {
            return Ok(Some(cur));
        }
        prev = Some((cur, p));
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
    let first = match settle(b, &first, x_end, 400)? {
        Some(f) => f,
        None => {
            out.cancelled = true;
            return Ok(out);
        }
    };
    let view_h = first.height();
    let mut last_p = Profile::new(&first, x_end);
    sink(&first, 0)?;
    out.offsets.push(0);
    let mut last = first;

    // Notches per step, from the predicted distance; one notch when nothing is known.
    let notches_for = |ppn: f64| ((view_h as f64 * STEP_FRACTION as f64 / ppn.max(1.0)).floor() as u32).clamp(1, MAX_NOTCHES);
    let mut ppn: Option<f64> = p.predicted_px_per_notch.map(f64::from).filter(|v| *v >= 1.0);
    let mut n = ppn.map_or(1, notches_for);
    let mut measured = false;
    // A frame whose place is known for sure, and the notches sent up to it. Every place after
    // it is computed from there (one notch is rarely a whole number of pixels, so places are
    // not added up step by step), and the distance per notch is refined from there.
    let mut anchor = (0u32, 0u64);
    // Distances per notch that agree with every step seen since the anchor (a place is known
    // to a row either way: the page may round or truncate it).
    let mut bounds = (0.0f64, f64::INFINITY);
    let predicted = ppn;
    let mut notches = 0u64;
    let mut idle = 0;

    loop {
        if *out.offsets.last().expect("first frame") + view_h >= p.max_height {
            out.too_tall = true;
            break;
        }
        if b.should_stop() || !b.wheel(n)? {
            out.cancelled = true;
            break;
        }
        notches += u64::from(n);
        let before = &last;
        let Some(frame) = settle(b, before, x_end, SETTLE_MAX_MS)? else {
            out.cancelled = true;
            break;
        };
        let at = *out.offsets.last().expect("first frame");
        let place = |ppn: f64| anchor.0 as f64 + (notches - anchor.1) as f64 * ppn;
        let expected = ppn.map_or(0, |v| (place(v).round() as u32).saturating_sub(at));
        let frame_p = Profile::new(&frame, x_end);
        let moved = if expected == 0 || expected + MIN_OVERLAP > view_h {
            // Distance unknown (or would leave no overlap): measure it.
            match search(&last_p, &frame_p, 1..=view_h - MIN_OVERLAP) {
                Some(d) => Moved::Seen(d),
                None if before.as_raw() == frame.as_raw() || same(&last_p, &frame_p) => Moved::No,
                // Changed, nothing to match it by: the computed place (if there is one).
                None => Moved::Assumed(expected.max(1)),
            }
        } else {
            measure(&last_p, &frame_p, before, &frame, expected)
        };
        let d = match moved {
            Moved::No => {
                // The end of the page, or a stretch of one colour taller than the screen (frames
                // look the same although the page moved, so the notches still count). A few
                // steps in a row with no change is the end.
                idle += 1;
                if idle >= END_STEPS {
                    out.reached_end = true;
                    break;
                }
                continue;
            }
            Moved::Assumed(d) => d,
            Moved::Seen(d) if !measured && d.abs_diff(expected) > 1 => {
                // The first step that can be measured sets the distance per notch (the
                // prediction was off: page zoom, another browser). A short first step is the end
                // of a short page: the next step finds no movement anyway.
                let v = d as f64 / n as f64;
                ppn = Some(v);
                n = notches_for(v);
                anchor = (at + d, notches);
                bounds = (0.0, f64::INFINITY);
                d
            }
            Moved::Seen(d) if d.abs_diff(expected) > 1 => {
                // Not where computed (the bottom of the page, or a wheel event went missing):
                // known from here on.
                anchor = (at + d, notches);
                bounds = (0.0, f64::INFINITY);
                d
            }
            Moved::Seen(d) => {
                // Where computed, give or take the page's rounding. Narrow down the distance per
                // notch: the prediction while it agrees, else the middle of what agrees.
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
        };
        if matches!(moved, Moved::Seen(_)) {
            measured = true;
        }
        idle = 0;
        sink(&frame, at + d)?;
        out.offsets.push(at + d);
        last = frame;
        last_p = frame_p;
    }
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
            for y in 0..self.header.min(self.view_h) {
                for x in 0..w {
                    f.put_pixel(x, y, Rgba([200, 30, 30, 255]));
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
        Fake { page: page(400, 9000), view_h: 700, header, ppn, pos: 0.0, snow, grabs: 0, now: 0, wheels: 0, truncate: false }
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
}
