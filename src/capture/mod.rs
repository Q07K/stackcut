//! Scrolling capture of a Chrome window using only OS input and screen capture
//! (no DevTools, no extensions, no script injection).
//!
//! * Window discovery: `EnumWindows` / `EnumChildWindows` (see [`win`]).
//! * Frames: GDI `BitBlt` from the screen DC + `GetDIBits` (see [`gdi`]).
//! * Input: `SetCursorPos`, `SendInput` (wheel, Home), `GetAsyncKeyState` (Esc).
//! * The scroll/settle/end-detection loop is platform independent ([`logic`]).

mod gdi;
mod logic;
mod win;

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Input::KeyboardAndMouse::VK_HOME;

pub use gdi::grab_rect;
pub use win::list_browser_windows;

/// A browser window found on screen.
#[derive(Clone, Debug)]
pub struct TargetWindow {
    /// Raw HWND value.
    pub hwnd: isize,
    pub title: String,
    pub process: String,
    /// Web content area in physical screen pixels: (left, top, right, bottom).
    pub content_rect: (i32, i32, i32, i32),
    /// Monitor scale factor (1.0 = 100%, 1.5 = 150%).
    pub dpi_scale: f32,
}

#[derive(Clone, Debug)]
pub struct CaptureOptions {
    /// Wait before the first frame, so the user can let go of the mouse.
    pub start_delay_ms: u32,
    /// Most wheel notches per step; None = no limit. Each step is sized from the scroll
    /// distance measured on the previous one.
    pub wheel_notches: Option<u32>,
    /// Gap between the two frames compared to decide the screen has settled.
    pub settle_interval_ms: u32,
    /// Give up waiting for a settled screen after this long and take the frame anyway.
    pub settle_timeout_ms: u32,
    pub max_frames: u32,
    /// Press Home before starting.
    pub scroll_to_top: bool,
}

impl Default for CaptureOptions {
    fn default() -> Self {
        Self {
            start_delay_ms: 600,
            wheel_notches: None,
            settle_interval_ms: 120,
            settle_timeout_ms: 3000,
            max_frames: 300,
            scroll_to_top: true,
        }
    }
}

#[derive(Clone, Debug)]
pub enum Progress {
    Started { title: String, width: u32, height: u32 },
    Frame { index: usize },
    Finished { frames: usize, cancelled: bool },
}

pub struct CaptureResult {
    pub target: TargetWindow,
    /// Settled frames of the content area, top of page first, physical pixels.
    pub frames: Vec<image::RgbaImage>,
    /// Indices of frames taken after the settle timeout ran out.
    pub unstable: Vec<usize>,
    /// Scroll distance between consecutive frames, measured on the frames (frames.len() - 1 entries).
    pub shift_hints: Vec<Option<u32>>,
    pub cancelled: bool,
}

/// Finds the frontmost visible Chrome (or Edge) window, excluding this process's windows.
pub fn find_browser_window() -> Result<TargetWindow> {
    win::ensure_dpi_awareness();
    win::list_browser_windows()?.into_iter().next().context(
        "Chrome 창을 찾지 못했습니다 (no visible, non-minimized Chrome/Edge window found)",
    )
}

/// Live Win32 implementation of the loop's side effects.
struct WinBackend<'a> {
    grabber: gdi::Grabber,
    stop: Stopper<'a>,
    start: Instant,
}

/// Tracks the stop conditions: cancel flag, Esc, and the target losing focus.
/// Esc and focus loss latch.
struct Stopper<'a> {
    hwnd: HWND,
    cancel: &'a AtomicBool,
    esc: bool,
    focus_lost: bool,
    /// Since when GetForegroundWindow() has returned NULL.
    no_foreground_since: Option<Instant>,
}

/// A NULL foreground window lasting longer than this counts as focus lost
/// (it is normal for a few ms while activation changes).
const NO_FOREGROUND_GRACE: Duration = Duration::from_millis(250);

impl<'a> Stopper<'a> {
    fn new(hwnd: HWND, cancel: &'a AtomicBool) -> Self {
        Self { hwnd, cancel, esc: false, focus_lost: false, no_foreground_since: None }
    }

    fn poll(&mut self) -> bool {
        if win::esc_down() {
            self.esc = true;
        }
        match win::foreground_state(self.hwnd) {
            win::Foreground::Target => self.no_foreground_since = None,
            win::Foreground::Other => self.focus_lost = true,
            win::Foreground::Nothing => {
                let since = *self.no_foreground_since.get_or_insert_with(Instant::now);
                if since.elapsed() > NO_FOREGROUND_GRACE {
                    self.focus_lost = true;
                }
            }
        }
        self.esc || self.focus_lost || self.cancel.load(Ordering::Relaxed)
    }

    /// Sleeps in short slices so a quick Esc tap is not missed.
    /// Returns true if interrupted by a stop request.
    fn wait(&mut self, ms: u32) -> bool {
        let end = Instant::now() + Duration::from_millis(u64::from(ms));
        loop {
            if self.poll() {
                return true;
            }
            let now = Instant::now();
            if now >= end {
                return false;
            }
            std::thread::sleep((end - now).min(Duration::from_millis(15)));
        }
    }
}

impl logic::Backend for WinBackend<'_> {
    fn grab(&mut self) -> Result<image::RgbaImage> {
        self.grabber.grab()
    }

    fn wheel(&mut self, notches: u32) -> Result<bool> {
        // Strict re-check right before injecting: input must never land in
        // another app (no grace period here).
        if !win::is_target_foreground(self.stop.hwnd) {
            self.stop.focus_lost = true;
            return Ok(false);
        }
        win::send_wheel_down(notches)?;
        Ok(true)
    }

    fn wheel_up(&mut self, notches: u32) -> Result<bool> {
        if !win::is_target_foreground(self.stop.hwnd) {
            self.stop.focus_lost = true;
            return Ok(false);
        }
        win::send_wheel_up(notches)?;
        Ok(true)
    }

    fn should_stop(&mut self) -> bool {
        self.stop.poll()
    }

    fn sleep_ms(&mut self, ms: u32) {
        self.stop.wait(ms);
    }

    fn now_ms(&self) -> u64 {
        self.start.elapsed().as_millis() as u64
    }
}

/// Scrolls `target` from top to bottom with mouse-wheel input, capturing settled frames.
/// Stops at the end of the page, at `max_frames`, when Esc is pressed, or when `cancel` is set.
pub fn capture_scrolling(
    target: &TargetWindow,
    opts: &CaptureOptions,
    progress: &(dyn Fn(Progress) + Sync),
    cancel: &AtomicBool,
) -> Result<CaptureResult> {
    win::ensure_dpi_awareness();
    let hwnd = win::hwnd_from_raw(target.hwnd);
    // Restored on drop: normal end, cancel, and every `?` below.
    let _cursor = win::CursorRestore::save();

    win::bring_to_foreground(hwnd)?;

    let mut stop = Stopper::new(hwnd, cancel);
    let mut interrupted = stop.wait(opts.start_delay_ms);

    // Re-derive the content rect: the window may have moved/resized or switched
    // tabs since it was found, and Chrome creates its render widget HWND lazily,
    // possibly only now that the window is active. Poll up to 1 s for it.
    let own_pid = win::own_pid();
    let mut inspected = win::inspect_window(hwnd, own_pid);
    let deadline = Instant::now() + Duration::from_secs(1);
    while !interrupted
        && inspected.as_ref().is_some_and(|i| i.estimated)
        && Instant::now() < deadline
    {
        interrupted = stop.wait(50);
        inspected = win::inspect_window(hwnd, own_pid);
    }
    let target = match inspected {
        Some(i) => {
            if i.estimated {
                win::log_estimated(&i.target);
            }
            i.target
        }
        None => target.clone(),
    };
    let (l, t, r, b) = target.content_rect;
    let (width, height) = ((r - l).max(0) as u32, (b - t).max(0) as u32);
    progress(Progress::Started { title: target.title.clone(), width, height });

    let finish = |target: TargetWindow, out: logic::LoopOutcome| {
        progress(Progress::Finished { frames: out.frames.len(), cancelled: out.cancelled });
        CaptureResult {
            target,
            frames: out.frames,
            unstable: out.unstable,
            shift_hints: out.shift_hints,
            cancelled: out.cancelled,
        }
    };
    if interrupted {
        return Ok(finish(target, logic::LoopOutcome { cancelled: true, ..Default::default() }));
    }
    if width == 0 || height == 0 {
        bail!("the browser content area is empty: {:?}", target.content_rect);
    }

    // Near the left edge, vertically centred: wheel events go to the page, and
    // the (right-hand) scrollbar and most hover targets stay untouched.
    win::move_cursor(l + 8i32.min(width as i32 - 1), t + height as i32 / 2)?;

    if opts.scroll_to_top {
        if !win::is_target_foreground(hwnd) {
            return Ok(finish(target, logic::LoopOutcome { cancelled: true, ..Default::default() }));
        }
        win::send_key(VK_HOME, true).context("sending Home failed")?;
        if stop.wait(opts.settle_interval_ms.max(300)) {
            return Ok(finish(target, logic::LoopOutcome { cancelled: true, ..Default::default() }));
        }
        // Home does nothing when the address bar (not the page) has keyboard focus, so
        // also wheel up until the screen stops changing. Wheel input goes to the page
        // under the cursor whatever has focus.
        let mut grabber = gdi::Grabber::new(target.content_rect)?;
        let mut prev = grabber.grab()?;
        let mut unchanged = 0;
        for _ in 0..400 {
            if !win::is_target_foreground(hwnd) || stop.poll() {
                return Ok(finish(target, logic::LoopOutcome { cancelled: true, ..Default::default() }));
            }
            win::send_wheel_up(logic::MAX_NOTCHES)?;
            if stop.wait(opts.settle_interval_ms.max(120)) {
                return Ok(finish(target, logic::LoopOutcome { cancelled: true, ..Default::default() }));
            }
            let cur = grabber.grab()?;
            if logic::frames_equal(&cur, &prev) {
                unchanged += 1;
                if unchanged >= 2 {
                    break;
                }
            } else {
                unchanged = 0;
            }
            prev = cur;
        }
    }

    let params = logic::LoopParams {
        max_notches: opts.wheel_notches.unwrap_or(logic::MAX_NOTCHES),
        settle_interval_ms: opts.settle_interval_ms,
        settle_timeout_ms: opts.settle_timeout_ms,
        max_frames: opts.max_frames,
    };
    let mut backend = WinBackend {
        grabber: gdi::Grabber::new(target.content_rect)?,
        stop,
        start: Instant::now(),
    };
    let out = logic::run_loop(&mut backend, &params, &crate::stitch::measure_movement, &mut |index| {
        progress(Progress::Frame { index })
    })?;
    Ok(finish(target, out))
}

#[cfg(test)]
mod live_readonly_tests {
    //! Read-only checks against the real desktop: they enumerate windows and read
    //! screen pixels, but never send input, move the cursor or change focus.
    //! Run explicitly by name, e.g.
    //! `cargo test --lib capture::live_readonly_tests::enumerate -- --ignored --nocapture`.

    use super::*;

    #[test]
    #[ignore = "touches the real desktop (read-only)"]
    fn enumerate_browser_windows() {
        win::ensure_dpi_awareness();
        let list = list_browser_windows().unwrap();
        println!("{} browser window(s):", list.len());
        for t in &list {
            println!(
                "  hwnd={:#x} process={} scale={} content={:?} title={:?}",
                t.hwnd, t.process, t.dpi_scale, t.content_rect, t.title
            );
            for (class, visible, rect) in win::describe_children(win::hwnd_from_raw(t.hwnd)) {
                println!("      child {class} visible={visible} rect={rect:?}");
            }
        }
        match find_browser_window() {
            Ok(t) => println!("frontmost: {:?}", t.title),
            Err(e) => println!("find_browser_window: {e:#}"),
        }
    }

    #[test]
    #[ignore = "reads screen pixels (read-only)"]
    fn grab_small_rect() {
        win::ensure_dpi_awareness();
        let img = grab_rect((0, 0, 320, 200)).unwrap();
        assert_eq!(img.dimensions(), (320, 200));
        assert!(img.pixels().all(|p| p[3] == 255));
        let distinct: std::collections::HashSet<[u8; 4]> = img.pixels().map(|p| p.0).collect();
        println!("distinct colours in 320x200 grab: {}", distinct.len());
        if let Ok(dir) = std::env::var("SCROLLCAP_GRAB_OUT") {
            let path = std::path::Path::new(&dir).join("capture_grab_test.png");
            img.save(&path).unwrap();
            println!("saved {}", path.display());
        }
    }
}
