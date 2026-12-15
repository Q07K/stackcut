//! Platform-independent part of the scrolling capture: step sizing, pixel
//! conversion, frame comparison and the scroll/grab loop itself.
//!
//! The loop talks to the outside world only through [`Backend`], so it can be
//! driven by synthetic frames in unit tests without sending any real input.

use anyhow::Result;
use image::RgbaImage;

/// Fraction of the viewport one step should scroll; the rest is overlap for the stitcher.
pub const TARGET_STEP_FRACTION: f32 = 0.5;
/// Upper bound on notches per step (keeps `120 * notches` far away from overflow).
pub const MAX_NOTCHES: u32 = 100;
/// Extra wheel steps that must leave the frame unchanged before we conclude that
/// the end of the page was reached (guards against a wheel event that arrived late).
pub const END_CONFIRM_STEPS: u32 = 1;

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

/// Byte-exact frame comparison.
pub fn frames_equal(a: &RgbaImage, b: &RgbaImage) -> bool {
    a.dimensions() == b.dimensions() && a.as_raw() == b.as_raw()
}

/// The side-effecting operations the capture loop needs.
pub trait Backend {
    /// Grabs the content area as it is on screen right now.
    fn grab(&mut self) -> Result<RgbaImage>;
    /// Sends one wheel step down. `Ok(false)` = not sent because the target is no
    /// longer the foreground window (treated as a cancel).
    fn wheel(&mut self, notches: u32) -> Result<bool>;
    /// Sends one wheel step up (to undo a step that went too far). Same contract as `wheel`.
    fn wheel_up(&mut self, notches: u32) -> Result<bool>;
    /// True when the user asked to stop (cancel flag, Esc, focus lost). May latch.
    fn should_stop(&mut self) -> bool;
    /// Sleeps for `ms`, possibly returning early when a stop was requested.
    fn sleep_ms(&mut self, ms: u32);
    /// Monotonic milliseconds.
    fn now_ms(&self) -> u64;
}

/// Measures how far the page moved between two frames (normally
/// [`crate::stitch::measure_movement`]).
pub type MeasureFn<'a> = &'a dyn Fn(&RgbaImage, &RgbaImage) -> Movement;

pub use crate::stitch::Movement;

#[derive(Clone, Debug)]
pub struct LoopParams {
    /// Most notches one step may use.
    pub max_notches: u32,
    pub settle_interval_ms: u32,
    pub settle_timeout_ms: u32,
    pub max_frames: u32,
}

#[derive(Default)]
pub struct LoopOutcome {
    pub frames: Vec<RgbaImage>,
    /// Indices into `frames` of frames taken after the settle timeout.
    pub unstable: Vec<usize>,
    /// Scroll distance from each frame to the next, measured on the frames
    /// (`frames.len() - 1` entries; None where it could not be measured).
    pub shift_hints: Vec<Option<u32>>,
    pub cancelled: bool,
    /// The page stopped moving (end of page detected).
    pub reached_end: bool,
}

pub enum Settled {
    /// The frame and whether it settled (false = settle timeout ran out).
    Frame(RgbaImage, bool),
    /// A stop was requested while waiting.
    Stopped,
}

/// Grabs until two consecutive grabs `interval_ms` apart are byte-identical, or
/// `timeout_ms` has elapsed (then the last grab is returned as unstable).
pub fn settled_grab<B: Backend + ?Sized>(
    b: &mut B,
    interval_ms: u32,
    timeout_ms: u32,
) -> Result<Settled> {
    let start = b.now_ms();
    let mut prev = b.grab()?;
    loop {
        if b.should_stop() {
            return Ok(Settled::Stopped);
        }
        b.sleep_ms(interval_ms.max(1));
        if b.should_stop() {
            return Ok(Settled::Stopped);
        }
        let cur = b.grab()?;
        if frames_equal(&prev, &cur) {
            return Ok(Settled::Frame(cur, true));
        }
        if b.now_ms().saturating_sub(start) >= u64::from(timeout_ms) {
            return Ok(Settled::Frame(cur, false));
        }
        prev = cur;
    }
}

/// Notches for the next step: about [`TARGET_STEP_FRACTION`] of the viewport at the
/// measured pixels per notch, within `1..=cap`.
fn notches_for(px_per_notch: f32, view_h: u32, cap: u32) -> u32 {
    let n = (view_h as f32 * TARGET_STEP_FRACTION / px_per_notch.max(1.0)).floor() as u32;
    n.clamp(1, cap.max(1))
}

/// The scroll/grab loop.
///
/// How far one wheel notch scrolls depends on Chrome, Windows settings and the page, so
/// nothing is assumed: the first step is a single notch, every step's real distance is
/// measured on the frames, and the next step is sized from it so that consecutive frames
/// overlap by about half the viewport. A step that moved so far that the frames no longer
/// overlap is undone (wheel up) and retried smaller, so no part of the page is skipped.
///
/// Ends when the page stops moving (confirmed by [`END_CONFIRM_STEPS`] extra single-notch
/// steps), at `max_frames`, or on stop. `on_frame(index)` is called for every stored frame.
pub fn run_loop<B: Backend + ?Sized>(
    b: &mut B,
    p: &LoopParams,
    measure: MeasureFn,
    on_frame: &mut dyn FnMut(usize),
) -> Result<LoopOutcome> {
    let max_frames = p.max_frames.max(1) as usize;
    let mut out = LoopOutcome::default();

    let grab = |b: &mut B| settled_grab(b, p.settle_interval_ms, p.settle_timeout_ms);
    match grab(b)? {
        Settled::Frame(f, stable) => {
            if !stable {
                out.unstable.push(0);
            }
            out.frames.push(f);
            on_frame(0);
        }
        Settled::Stopped => {
            out.cancelled = true;
            return Ok(out);
        }
    }
    let view_h = out.frames[0].height();

    // Measured pixels per notch, once known.
    let mut px_per_notch: Option<f32> = None;
    // Upper bound on notches per step, lowered whenever a step overshot.
    let mut cap = p.max_notches.clamp(1, MAX_NOTCHES);
    let mut next_notches = 1u32;
    // Notches sent since the last stored frame, and how many of those steps did nothing.
    let mut pending = 0u32;
    let mut idle_steps = 0u32;

    while out.frames.len() < max_frames {
        if b.should_stop() {
            out.cancelled = true;
            break;
        }
        // After a step that seemed not to move the page, confirm with a single notch.
        let n = if idle_steps > 0 { 1 } else { next_notches };
        if !b.wheel(n)? {
            out.cancelled = true;
            break;
        }
        pending += n;
        let last = out.frames.last().expect("at least one frame");
        let Some((frame, stable)) = grab_after_step(b, p, last)? else {
            out.cancelled = true;
            break;
        };
        let mut movement = measure(last, &frame);
        // A distance far beyond what the measured notch size predicts is not trusted: it may
        // be a false match on repeating content after a step that really left no overlap.
        // (Shorter is normal: the page ended.)
        if let (Movement::Shift(d), Some(ppn)) = (&movement, px_per_notch)
            && let d = *d
            && pending > 1
            && d as f32 > ppn * pending as f32 * 1.6
        {
            movement = Movement::Lost;
        }
        // Several distances fit and the step was expected to cover nearly the whole viewport:
        // the "overlap" is a sliver that matches by accident. Treat it as lost.
        if let (Movement::Ambiguous(_), Some(ppn)) = (&movement, px_per_notch)
            && pending > 1
            && ppn * pending as f32 > view_h as f32 * 0.85
        {
            movement = Movement::Lost;
        }
        let hint = match movement {
            Movement::None => {
                idle_steps += 1;
                if idle_steps > END_CONFIRM_STEPS {
                    out.reached_end = true;
                    break;
                }
                continue;
            }
            Movement::Shift(d) => {
                let ppn = d as f32 / pending as f32;
                px_per_notch = Some(ppn);
                next_notches = notches_for(ppn, view_h, cap);
                Some(d)
            }
            // Several distances fit (flat or repeating overlap). With a measured notch size,
            // the one it predicts settles it; without one the stitcher decides later, and the
            // step size stays small until a step can be measured.
            Movement::Ambiguous(ds) => px_per_notch.and_then(|ppn| {
                let expected = ppn * pending as f32;
                ds.iter()
                    .copied()
                    .min_by(|a, b| (*a as f32 - expected).abs().total_cmp(&(*b as f32 - expected).abs()))
                    .filter(|&d| (d as f32 - expected).abs() <= expected * 0.25)
            }),
            Movement::Lost if pending > 1 => {
                // Too far: the frames no longer overlap. Go back and take smaller steps.
                cap = (pending / 2).max(1);
                next_notches = cap;
                if !b.wheel_up(pending)? {
                    out.cancelled = true;
                    break;
                }
                let Some((back, _)) = grab_after_step(b, p, &frame)? else {
                    out.cancelled = true;
                    break;
                };
                let back_movement = measure(last, &back);
                pending = 0;
                idle_steps = 0;
                match back_movement {
                    // Back where we were: retry from here with the smaller step.
                    Movement::None => continue,
                    // The way back stopped short: keep that frame, it overlaps.
                    Movement::Shift(d) => {
                        store(&mut out, back, true, Some(d), on_frame);
                        continue;
                    }
                    // Somewhere else entirely (the page changed); keep going from there.
                    Movement::Ambiguous(_) | Movement::Lost => {
                        store(&mut out, back, true, None, on_frame);
                        continue;
                    }
                }
            }
            // Even one notch loses the overlap, or the content changed: keep the frame.
            Movement::Lost => None,
        };
        store(&mut out, frame, stable, hint, on_frame);
        pending = 0;
        idle_steps = 0;
    }

    debug_assert_eq!(out.shift_hints.len(), out.frames.len().saturating_sub(1));
    Ok(out)
}

/// After a wheel step: waits until the screen differs from `before` (input and smooth
/// scrolling take a moment to start), then until it stops changing. If nothing changes
/// within the settle timeout the page did not move and the unchanged frame is returned.
/// None = stop requested.
fn grab_after_step<B: Backend + ?Sized>(b: &mut B, p: &LoopParams, before: &RgbaImage) -> Result<Option<(RgbaImage, bool)>> {
    let start = b.now_ms();
    loop {
        b.sleep_ms(p.settle_interval_ms.max(1));
        if b.should_stop() {
            return Ok(None);
        }
        let f = b.grab()?;
        if !frames_equal(&f, before) {
            break;
        }
        if b.now_ms().saturating_sub(start) >= u64::from(p.settle_timeout_ms) {
            return Ok(Some((f, true)));
        }
    }
    Ok(match settled_grab(b, p.settle_interval_ms, p.settle_timeout_ms)? {
        Settled::Frame(f, stable) => Some((f, stable)),
        Settled::Stopped => None,
    })
}

fn store(out: &mut LoopOutcome, frame: RgbaImage, stable: bool, hint: Option<u32>, on_frame: &mut dyn FnMut(usize)) {
    out.shift_hints.push(hint);
    if !stable {
        out.unstable.push(out.frames.len());
    }
    out.frames.push(frame);
    on_frame(out.frames.len() - 1);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stitch::{StitchParams, measure_movement, stitch};
    use crate::store::RowSource;

    #[test]
    fn wheel_data() {
        assert_eq!(wheel_mouse_data(1) as i32, -120);
        assert_eq!(wheel_mouse_data(6) as i32, -720);
        assert_eq!(wheel_mouse_data(10_000) as i32, -120 * MAX_NOTCHES as i32);
    }

    #[test]
    fn notch_sizing() {
        assert_eq!(notches_for(10.0, 100, 100), 5);
        assert_eq!(notches_for(208.0, 1597, 100), 3); // 798 / 208
        assert_eq!(notches_for(2000.0, 1597, 100), 1);
        assert_eq!(notches_for(1.0, 1000, 7), 7);
    }

    #[test]
    fn bgra_conversion_swaps_and_forces_alpha() {
        let mut buf = vec![1, 2, 3, 0, 10, 20, 30, 77];
        bgra_to_rgba_in_place(&mut buf);
        assert_eq!(buf, vec![3, 2, 1, 255, 30, 20, 10, 255]);
    }

    #[test]
    fn frame_equality() {
        let a = RgbaImage::from_pixel(3, 2, image::Rgba([1, 2, 3, 255]));
        let mut b = a.clone();
        assert!(frames_equal(&a, &b));
        b.put_pixel(2, 1, image::Rgba([1, 2, 4, 255]));
        assert!(!frames_equal(&a, &b));
        let c = RgbaImage::from_pixel(2, 3, image::Rgba([1, 2, 3, 255]));
        assert!(!frames_equal(&a, &c)); // same bytes, different shape
    }

    const W: u32 = 24;

    /// Page row `row`, column x: column 1 encodes the row number, the rest is noise.
    fn page_px(row: u32, x: u32) -> image::Rgba<u8> {
        if x == 1 {
            return image::Rgba([(row & 0xff) as u8, (row >> 8) as u8, 0, 255]);
        }
        let v = xxhash_rust::xxh3::xxh3_64(&[row.to_le_bytes(), x.to_le_bytes()].concat());
        image::Rgba([v as u8, (v >> 8) as u8, (v >> 16) as u8, 255])
    }

    /// A synthetic page seen through a `view_h` viewport. How far a wheel step scrolls is
    /// up to `px_for` (unknown to the loop). Steps take effect `latency_ms` after sending.
    struct FakePage {
        page_len: u32,
        view_h: u32,
        px_for: fn(u32) -> u32,
        content: fn(u32, u32) -> image::Rgba<u8>,
        pos: u32,
        target: u32,
        pending: std::collections::VecDeque<(u64, u32)>,
        latency_ms: u64,
        now: u64,
        noisy_grabs: u32,
        grabs: u32,
        stop_after_frames: Option<usize>,
        frames_seen: usize,
        lose_focus_after_wheels: Option<u32>,
        wheels: u32,
        ups: u32,
    }

    impl FakePage {
        fn new(page_len: u32, view_h: u32, px_for: fn(u32) -> u32) -> Self {
            Self {
                page_len,
                view_h,
                px_for,
                content: page_px,
                pos: 0,
                target: 0,
                pending: Default::default(),
                latency_ms: 0,
                now: 0,
                noisy_grabs: 0,
                grabs: 0,
                stop_after_frames: None,
                frames_seen: 0,
                lose_focus_after_wheels: None,
                wheels: 0,
                ups: 0,
            }
        }
        fn max_pos(&self) -> u32 {
            self.page_len.saturating_sub(self.view_h)
        }
        fn page(&self) -> RgbaImage {
            RgbaImage::from_fn(W, self.page_len, |x, y| (self.content)(y, x))
        }
        fn send(&mut self, target: u32) {
            self.target = target;
            self.pending.push_back((self.now + self.latency_ms, target));
        }
    }

    impl Backend for FakePage {
        fn grab(&mut self) -> Result<RgbaImage> {
            while let Some(&(t, p)) = self.pending.front()
                && self.now >= t
            {
                self.pos = p;
                self.pending.pop_front();
            }
            self.grabs += 1;
            let pos = self.pos;
            let content = self.content;
            let mut img = RgbaImage::from_fn(W, self.view_h, |x, y| content(pos + y, x));
            if self.grabs <= self.noisy_grabs {
                img.put_pixel(0, 0, image::Rgba([self.grabs as u8, 0, 0, 0]));
            }
            Ok(img)
        }
        fn wheel(&mut self, notches: u32) -> Result<bool> {
            if self.lose_focus_after_wheels.is_some_and(|n| self.wheels >= n) {
                return Ok(false);
            }
            self.wheels += 1;
            let t = (self.target + (self.px_for)(notches)).min(self.max_pos());
            self.send(t);
            Ok(true)
        }
        fn wheel_up(&mut self, notches: u32) -> Result<bool> {
            self.ups += 1;
            let t = self.target.saturating_sub((self.px_for)(notches));
            self.send(t);
            Ok(true)
        }
        fn should_stop(&mut self) -> bool {
            self.stop_after_frames.is_some_and(|n| self.frames_seen >= n)
        }
        fn sleep_ms(&mut self, ms: u32) {
            self.now += u64::from(ms);
        }
        fn now_ms(&self) -> u64 {
            self.now
        }
    }

    fn params(max_frames: u32) -> LoopParams {
        LoopParams { max_notches: MAX_NOTCHES, settle_interval_ms: 100, settle_timeout_ms: 1000, max_frames }
    }

    fn run(page: &mut FakePage, max_frames: u32) -> LoopOutcome {
        let mut indices = Vec::new();
        let out = {
            let mut cb = |i: usize| indices.push(i);
            run_loop(page, &params(max_frames), &measure_movement, &mut cb).unwrap()
        };
        assert_eq!(indices, (0..out.frames.len()).collect::<Vec<_>>());
        assert_eq!(out.shift_hints.len(), out.frames.len().saturating_sub(1));
        out
    }

    /// Page position shown by a frame (decoded from its first row).
    fn pos_of(f: &RgbaImage) -> u32 {
        let p = f.get_pixel(1, 0);
        p[0] as u32 | (p[1] as u32) << 8
    }

    /// Every hint equals the real distance, consecutive frames overlap, and stitching the
    /// frames gives the page back pixel for pixel.
    fn assert_complete(page: &FakePage, out: &LoopOutcome) {
        for (k, w) in out.frames.windows(2).enumerate() {
            let (a, b) = (pos_of(&w[0]), pos_of(&w[1]));
            assert!(b > a, "frames out of order");
            assert!(b - a < page.view_h, "frames {k}/{} do not overlap ({a} -> {b})", k + 1);
            assert_eq!(out.shift_hints[k], Some(b - a), "hint {k}");
        }
        assert_eq!(pos_of(out.frames.last().unwrap()), page.max_pos());
        let (s, _) = stitch(&out.frames, &StitchParams { shift_hints: out.shift_hints.clone(), ignore_right: Some(0) }).unwrap();
        assert_eq!(s.height(), page.page_len);
        assert_eq!(crate::store::collect_rows(&s), page.page().into_raw());
    }

    #[test]
    fn scrolls_to_end_with_half_viewport_steps() {
        // 10 px per notch: one calibration notch, then 5 notches = 50 px steps.
        let mut page = FakePage::new(1010, 100, |n| 10 * n);
        let out = run(&mut page, 300);
        assert!(out.reached_end && !out.cancelled);
        assert_eq!(out.frames.len(), 20); // 0, 10, 60, ..., 910
        assert_eq!(page.ups, 0);
        assert_complete(&page, &out);
    }

    #[test]
    fn large_notches_are_measured_not_assumed() {
        // One notch scrolls 208 px on a 1597 px viewport (what a real Chrome did).
        let mut page = FakePage::new(12_000, 1597, |n| 208 * n);
        let out = run(&mut page, 300);
        assert!(out.reached_end);
        assert_eq!(page.ups, 0);
        assert!(out.shift_hints[1..out.shift_hints.len() - 1].iter().all(|h| *h == Some(624)), "{:?}", out.shift_hints);
        assert_complete(&page, &out);
    }

    #[test]
    fn overshooting_step_is_undone_and_retried_smaller() {
        // One notch = 10 px, but several notches at once jump 60 px each: the second step
        // (5 notches = 300 px) leaves no overlap with a 100 px viewport.
        let mut page = FakePage::new(2000, 100, |n| if n == 1 { 10 } else { 60 * n });
        let out = run(&mut page, 300);
        assert!(out.reached_end);
        assert!(page.ups >= 1);
        assert_complete(&page, &out);
    }

    #[test]
    fn page_that_fits_the_viewport_gives_one_frame() {
        let mut page = FakePage::new(80, 100, |n| 10 * n);
        let out = run(&mut page, 300);
        assert!(out.reached_end);
        assert_eq!(out.frames.len(), 1);
        assert!(out.shift_hints.is_empty());
    }

    #[test]
    fn max_frames_limits_the_capture() {
        let mut page = FakePage::new(10_000, 100, |n| 10 * n);
        let out = run(&mut page, 3);
        assert_eq!(out.frames.len(), 3);
        assert!(!out.reached_end && !out.cancelled);
        assert_eq!(page.wheels, 2);
    }

    #[test]
    fn stop_request_cancels() {
        let mut page = FakePage::new(10_000, 100, |n| 10 * n);
        page.stop_after_frames = Some(0);
        let out = run(&mut page, 300);
        assert!(out.cancelled);
        assert!(out.frames.is_empty());
    }

    #[test]
    fn late_wheel_is_still_measured() {
        // Steps land 250 ms after sending, later than the 100 ms settle interval: a step
        // first looks like the end of the page, the single-notch probe reveals movement,
        // and the distance is measured rather than guessed.
        let mut page = FakePage::new(3000, 100, |n| 10 * n);
        page.latency_ms = 250;
        let out = run(&mut page, 300);
        assert!(out.reached_end);
        assert_complete(&page, &out);
    }

    #[test]
    fn unsettled_frame_is_marked_unstable() {
        let mut page = FakePage::new(10_000, 100, |n| 10 * n);
        page.noisy_grabs = 12;
        let out = run(&mut page, 3);
        assert_eq!(out.frames.len(), 3);
        assert_eq!(out.unstable, vec![0]);
    }

    #[test]
    fn focus_loss_cancels() {
        let mut page = FakePage::new(10_000, 100, |n| 10 * n);
        page.lose_focus_after_wheels = Some(2);
        let out = run(&mut page, 300);
        assert!(out.cancelled);
        assert_eq!(out.frames.len(), 3);
        assert_eq!(out.shift_hints.len(), 2);
    }

    /// A ruler-like page: wide bands of similar pale colours, a dark line and a label at the
    /// top of each 300-row band, tick marks every 50 rows. Most overlaps are flat or periodic.
    fn ruler_px(row: u32, x: u32) -> image::Rgba<u8> {
        const COLOURS: [[u8; 3]; 4] = [[240, 234, 200], [236, 248, 224], [208, 244, 214], [228, 244, 248]];
        let (band, r) = (row / 300, row % 300);
        let dark = image::Rgba([60, 70, 60, 255]);
        if r < 2 || (row % 50 == 0 && x < 6) {
            return dark;
        }
        if (6..16).contains(&r) && (8..18).contains(&x) {
            let bit = ((r - 6) / 2) * 5 + (x - 8) / 2;
            if xxhash_rust::xxh3::xxh3_64(&band.to_le_bytes()) >> bit & 1 == 1 {
                return dark;
            }
        }
        let c = COLOURS[band as usize % 4];
        image::Rgba([c[0], c[1], c[2], 255])
    }

    #[test]
    fn ruler_page_with_flat_bands_is_captured_completely() {
        // 208 px per notch on a 1597 px viewport, like the real Chrome.
        let mut page = FakePage::new(9000, 1597, |n| 208 * n);
        page.content = ruler_px;
        let out = run(&mut page, 300);
        assert!(out.reached_end);
        assert_eq!(page.ups, 0);
        let (s, _) = stitch(&out.frames, &StitchParams { shift_hints: out.shift_hints.clone(), ignore_right: Some(0) }).unwrap();
        assert_eq!(s.height(), page.page_len);
        assert_eq!(crate::store::collect_rows(&s), page.page().into_raw());
    }

    #[test]
    fn frames_that_do_not_overlap_are_never_matched() {
        // The broken capture: 1460 px steps on 1448 rows of content.
        let page = RgbaImage::from_fn(W, 6000, |x, y| ruler_px(y, x));
        let a = image::imageops::crop_imm(&page, 0, 545, W, 1448).to_image();
        let b = image::imageops::crop_imm(&page, 0, 545 + 1460, W, 1448).to_image();
        let m = measure_movement(&a, &b);
        assert!(!matches!(m, Movement::Shift(_)), "{m:?}");
    }
}
