//! Win32 helpers: finding browser windows, foregrounding, synthetic input.
//!
//! Everything here uses public, documented user32/kernel32/dwmapi calls only.

use std::ffi::c_void;

use anyhow::{Context, Result, bail};
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, POINT, RECT};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows::Win32::Graphics::Gdi::{ClientToScreen, GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow};
use windows::Win32::System::Threading::{
    AttachThreadInput, GetCurrentProcessId, GetCurrentThreadId, OpenProcess,
    PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForWindow, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBD_EVENT_FLAGS, KEYBDINPUT,
    KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, MOUSEEVENTF_WHEEL, MOUSEINPUT, SendInput, VIRTUAL_KEY,
    VK_ESCAPE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, EnumChildWindows, EnumWindows, FindWindowW, GA_ROOT, GA_ROOTOWNER, GW_OWNER,
    GetAncestor, GetClassNameW, GetClientRect, GetCursorPos, GetForegroundWindow,
    GetSystemMetrics, GetWindow, GetWindowRect, GetWindowTextW, GetWindowThreadProcessId,
    IsIconic, IsWindow, IsWindowVisible, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN,
    SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SPI_GETWHEELSCROLLLINES, SW_RESTORE,
    SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SetCursorPos, SetForegroundWindow, ShowWindow,
    SystemParametersInfoW,
};
use windows::core::BOOL;

use super::TargetWindow;
use super::logic::wheel_mouse_data;

const BROWSER_CLASS: &str = "Chrome_WidgetWin_1";
const RENDER_WIDGET_CLASS: &str = "Chrome_RenderWidgetHostHWND";
const BROWSER_EXES: [&str; 2] = ["chrome.exe", "msedge.exe"];
/// Fallback when no render widget is found: estimated height of Chrome's tab
/// strip (~41 DIP) + toolbar/omnibox (~47 DIP) in device-independent pixels.
/// The bookmarks bar (~28 DIP), info bars and docked DevTools are not accounted
/// for, so the estimate may include some browser chrome or cut a few rows.
const FALLBACK_TOOLBAR_DIP: f32 = 88.0;

pub fn hwnd_from_raw(raw: isize) -> HWND {
    HWND(raw as *mut c_void)
}

pub fn hwnd_to_raw(h: HWND) -> isize {
    h.0 as isize
}

/// Per-monitor-v2 DPI awareness so every coordinate is in physical pixels.
/// Fails harmlessly if awareness was already set (e.g. by winit).
pub fn ensure_dpi_awareness() {
    // SAFETY: process-wide setting; failure is expected and ignored.
    let _ = unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
}

pub fn dpi_scale(hwnd: HWND) -> f32 {
    // SAFETY: returns 0 for an invalid window.
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    if dpi == 0 { 1.0 } else { dpi as f32 / 96.0 }
}

unsafe extern "system" fn collect_hwnd(hwnd: HWND, lparam: LPARAM) -> BOOL {
    // SAFETY: `lparam` is the `&mut Vec<HWND>` passed by `top_level_windows` /
    // `child_windows`, alive for the duration of the enumeration.
    let list = unsafe { &mut *(lparam.0 as *mut Vec<HWND>) };
    list.push(hwnd);
    BOOL(1) // always continue; filtering happens afterwards
}

/// All top-level windows in z-order (topmost first).
fn top_level_windows() -> Result<Vec<HWND>> {
    let mut list: Vec<HWND> = Vec::new();
    // SAFETY: the callback only pushes into `list`, which outlives the call.
    unsafe { EnumWindows(Some(collect_hwnd), LPARAM(&mut list as *mut Vec<HWND> as isize)) }
        .context("EnumWindows failed")?;
    Ok(list)
}

/// All descendants (recursive) of `parent`.
fn child_windows(parent: HWND) -> Vec<HWND> {
    let mut list: Vec<HWND> = Vec::new();
    // SAFETY: as above. The return value is documented as unused.
    let _ = unsafe {
        EnumChildWindows(
            Some(parent),
            Some(collect_hwnd),
            LPARAM(&mut list as *mut Vec<HWND> as isize),
        )
    };
    list
}

fn class_name(hwnd: HWND) -> String {
    let mut buf = [0u16; 256];
    // SAFETY: buffer length is passed by the wrapper.
    let n = unsafe { GetClassNameW(hwnd, &mut buf) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

fn window_title(hwnd: HWND) -> String {
    let mut buf = [0u16; 512];
    // SAFETY: buffer length is passed by the wrapper; long titles are truncated.
    let n = unsafe { GetWindowTextW(hwnd, &mut buf) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

fn window_pid(hwnd: HWND) -> u32 {
    let mut pid = 0u32;
    // SAFETY: writes the process id into `pid`.
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    pid
}

/// Lower-case file name of the process image, e.g. "chrome.exe".
fn process_image_name(pid: u32) -> Option<String> {
    // SAFETY: limited-information handle, closed right after the query.
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let r = QueryFullProcessImageNameW(
            h,
            PROCESS_NAME_WIN32,
            windows::core::PWSTR(buf.as_mut_ptr()),
            &mut len,
        );
        let _ = CloseHandle(h);
        r.ok()?;
        let path = String::from_utf16_lossy(&buf[..len as usize]);
        Some(path.rsplit(['\\', '/']).next()?.to_ascii_lowercase())
    }
}

/// Windows on another virtual desktop (or otherwise hidden by DWM) are "cloaked"
/// but still pass IsWindowVisible.
fn is_cloaked(hwnd: HWND) -> bool {
    let mut cloaked = 0u32;
    // SAFETY: writes a DWORD into `cloaked`.
    let r = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            &mut cloaked as *mut u32 as *mut c_void,
            size_of::<u32>() as u32,
        )
    };
    r.is_ok() && cloaked != 0
}

fn window_rect(hwnd: HWND) -> Option<RECT> {
    let mut r = RECT::default();
    // SAFETY: writes into `r`.
    unsafe { GetWindowRect(hwnd, &mut r) }.ok()?;
    Some(r)
}

/// The usable part of the window's monitor (without the taskbar, which stays on top).
fn work_area(hwnd: HWND) -> RECT {
    let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    // SAFETY: plain queries; `info.cbSize` is set as the API requires.
    let ok = unsafe { GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST), &mut info) };
    if ok.as_bool() { info.rcWork } else { virtual_screen() }
}

/// `r` without the part the taskbar covers. The taskbar's window can reach past the work area
/// (seen on Windows 11: work area ends at 1770, taskbar window starts at 1710), so its own
/// rectangle is used.
fn below_taskbar(mut r: RECT) -> RECT {
    // SAFETY: plain queries by class name.
    let Ok(bar) = (unsafe { FindWindowW(windows::core::w!("Shell_TrayWnd"), None) }) else {
        return r;
    };
    let Some(t) = window_rect(bar) else { return r };
    if area(&intersect(r, t)) == 0 {
        return r;
    }
    if t.right - t.left >= t.bottom - t.top {
        // Along the top or the bottom edge.
        if t.top > r.top { r.bottom = r.bottom.min(t.top) } else { r.top = r.top.max(t.bottom) }
    } else if t.left > r.left {
        r.right = r.right.min(t.left);
    } else {
        r.left = r.left.max(t.right);
    }
    r
}

fn virtual_screen() -> RECT {
    // SAFETY: simple metric queries.
    unsafe {
        let x = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let y = GetSystemMetrics(SM_YVIRTUALSCREEN);
        RECT {
            left: x,
            top: y,
            right: x + GetSystemMetrics(SM_CXVIRTUALSCREEN),
            bottom: y + GetSystemMetrics(SM_CYVIRTUALSCREEN),
        }
    }
}

fn intersect(a: RECT, b: RECT) -> RECT {
    RECT {
        left: a.left.max(b.left),
        top: a.top.max(b.top),
        right: a.right.min(b.right),
        bottom: a.bottom.min(b.bottom),
    }
}

fn area(r: &RECT) -> i64 {
    (i64::from(r.right - r.left)).max(0) * (i64::from(r.bottom - r.top)).max(0)
}

/// Largest visible `Chrome_RenderWidgetHostHWND` below `hwnd` (the web content
/// of the active tab; hidden tabs' widgets are invisible).
fn render_widget_rect(hwnd: HWND) -> Option<RECT> {
    child_windows(hwnd)
        .into_iter()
        // SAFETY: visibility query on a window handle from the enumeration.
        .filter(|&c| unsafe { IsWindowVisible(c) }.as_bool())
        .filter(|&c| class_name(c) == RENDER_WIDGET_CLASS)
        .filter_map(window_rect)
        .filter(|r| area(r) > 0)
        .max_by_key(area)
}

/// Client area minus the estimated tab strip + toolbar (see FALLBACK_TOOLBAR_DIP).
fn estimated_content_rect(hwnd: HWND, scale: f32) -> Option<RECT> {
    let mut c = RECT::default();
    // SAFETY: writes into `c` / the points.
    unsafe { GetClientRect(hwnd, &mut c) }.ok()?;
    let mut tl = POINT { x: c.left, y: c.top };
    let mut br = POINT { x: c.right, y: c.bottom };
    unsafe {
        if !ClientToScreen(hwnd, &mut tl).as_bool() || !ClientToScreen(hwnd, &mut br).as_bool() {
            return None;
        }
    }
    Some(RECT {
        left: tl.x,
        top: tl.y + (FALLBACK_TOOLBAR_DIP * scale).round() as i32,
        right: br.x,
        bottom: br.y,
    })
}

/// (class, visible, rect) of every descendant window, for diagnostics.
#[cfg(test)]
pub type ChildInfo = (String, bool, (i32, i32, i32, i32));

#[cfg(test)]
pub fn describe_children(hwnd: HWND) -> Vec<ChildInfo> {
    child_windows(hwnd)
        .into_iter()
        .map(|c| {
            let r = window_rect(c).unwrap_or_default();
            // SAFETY: read-only visibility query.
            let vis = unsafe { IsWindowVisible(c) }.as_bool();
            (class_name(c), vis, (r.left, r.top, r.right, r.bottom))
        })
        .collect()
}

/// Builds a [`TargetWindow`] if `hwnd` is a usable browser window.
pub fn inspect_window(hwnd: HWND, own_pid: u32) -> Option<Inspected> {
    // SAFETY: read-only queries on a window handle (may be stale -> false/empty).
    let usable = unsafe {
        IsWindow(Some(hwnd)).as_bool()
            && IsWindowVisible(hwnd).as_bool()
            && !IsIconic(hwnd).as_bool()
            // top-level, unowned (Chrome's popups/menus are owned windows)
            && GetWindow(hwnd, GW_OWNER).map_or(true, |o| o.is_invalid())
    };
    if !usable || is_cloaked(hwnd) || class_name(hwnd) != BROWSER_CLASS {
        return None;
    }
    let pid = window_pid(hwnd);
    if pid == own_pid {
        return None;
    }
    let mut title = window_title(hwnd);
    if title.trim().is_empty() {
        return None;
    }
    let process = process_image_name(pid)?;
    if !BROWSER_EXES.contains(&process.as_str()) {
        return None;
    }

    let scale = dpi_scale(hwnd);
    // Chrome creates the render widget HWND lazily: a window that has not been
    // active since it opened may have none (observed). Then fall back to an
    // estimate; `capture_scrolling` re-inspects after activating the window.
    let (rect, estimated) = match render_widget_rect(hwnd) {
        Some(r) => (r, false),
        None => {
            title.push_str(ESTIMATED_SUFFIX);
            (estimated_content_rect(hwnd, scale)?, true)
        }
    };
    // Only what is on a screen can be captured, and not what the taskbar covers.
    let rect = below_taskbar(intersect(intersect(rect, virtual_screen()), work_area(hwnd)));
    if area(&rect) == 0 {
        return None;
    }

    Some(Inspected {
        target: TargetWindow {
            hwnd: hwnd_to_raw(hwnd),
            title,
            process,
            content_rect: (rect.left, rect.top, rect.right, rect.bottom),
            dpi_scale: scale,
        },
        estimated,
    })
}

/// Appended to the title when the content rect is a toolbar-height estimate.
pub const ESTIMATED_SUFFIX: &str = " [content area estimated]";

pub struct Inspected {
    pub target: TargetWindow,
    /// No render widget was found; `content_rect` is the client-area estimate.
    pub estimated: bool,
}

pub fn log_estimated(t: &TargetWindow) {
    eprintln!(
        "[capture] no {RENDER_WIDGET_CLASS} in {:?}; content area estimated as the \
         client area minus {FALLBACK_TOOLBAR_DIP} DIP of tab strip + toolbar",
        t.title
    );
}

/// Usable browser windows, frontmost first.
pub fn list_browser_windows() -> Result<Vec<TargetWindow>> {
    ensure_dpi_awareness();
    // SAFETY: trivial.
    let own_pid = unsafe { GetCurrentProcessId() };
    Ok(top_level_windows()?
        .into_iter()
        .filter_map(|h| inspect_window(h, own_pid))
        .map(|i| {
            if i.estimated {
                log_estimated(&i.target);
            }
            i.target
        })
        .collect())
}

pub fn own_pid() -> u32 {
    // SAFETY: trivial.
    unsafe { GetCurrentProcessId() }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Foreground {
    /// `target` or one of its popups is in front.
    Target,
    /// Some other window is in front.
    Other,
    /// No foreground window (happens briefly during activation changes).
    Nothing,
}

pub fn foreground_state(target: HWND) -> Foreground {
    // SAFETY: read-only queries.
    unsafe {
        let fg = GetForegroundWindow();
        if fg.is_invalid() {
            Foreground::Nothing
        } else if fg == target
            || GetAncestor(fg, GA_ROOT) == target
            || GetAncestor(fg, GA_ROOTOWNER) == target
        {
            Foreground::Target
        } else {
            Foreground::Other
        }
    }
}

/// Strict check: true only when the target (or its popup) is in front.
pub fn is_target_foreground(target: HWND) -> bool {
    foreground_state(target) == Foreground::Target
}

/// Restores and activates `hwnd`.
///
/// First a plain `SetForegroundWindow`; if the foreground lock refuses it, the
/// `AttachThreadInput` trick: attach our input queue to the current foreground
/// thread, `BringWindowToTop` + `SetForegroundWindow`, detach again. (A synthetic
/// Alt tap is deliberately not used: it would go to whatever app is in front and
/// could open its menu, or focus Chrome's app-menu button.)
pub fn bring_to_foreground(hwnd: HWND) -> Result<()> {
    // SAFETY: window-state calls on a handle checked with IsWindow.
    unsafe {
        if !IsWindow(Some(hwnd)).as_bool() {
            bail!("the browser window no longer exists");
        }
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }
        if is_target_foreground(hwnd) {
            return Ok(());
        }
        let _ = SetForegroundWindow(hwnd);
    }
    if wait_for_foreground(hwnd, 200) {
        return Ok(());
    }

    // SAFETY: attach/detach are paired by the guard; the thread ids are live.
    unsafe {
        let fg = GetForegroundWindow();
        let fg_thread = if fg.is_invalid() { 0 } else { GetWindowThreadProcessId(fg, None) };
        let me = GetCurrentThreadId();
        let _attach = (fg_thread != 0 && fg_thread != me)
            .then(|| AttachGuard::new(me, fg_thread))
            .flatten();
        let _ = BringWindowToTop(hwnd);
        let _ = SetForegroundWindow(hwnd);
    }
    if wait_for_foreground(hwnd, 300) {
        return Ok(());
    }
    bail!(
        "could not bring the browser window to the front (foreground lock); \
         click the Chrome window once and try again"
    )
}

fn wait_for_foreground(hwnd: HWND, timeout_ms: u64) -> bool {
    let start = std::time::Instant::now();
    loop {
        if is_target_foreground(hwnd) {
            return true;
        }
        if start.elapsed().as_millis() as u64 >= timeout_ms {
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(15));
    }
}

/// Keeps two threads' input queues attached; detaches on drop.
struct AttachGuard {
    me: u32,
    other: u32,
}

impl AttachGuard {
    fn new(me: u32, other: u32) -> Option<Self> {
        // SAFETY: valid thread ids; undone in Drop.
        unsafe { AttachThreadInput(me, other, true) }
            .as_bool()
            .then_some(Self { me, other })
    }
}

impl Drop for AttachGuard {
    fn drop(&mut self) {
        // SAFETY: undoes the attach made in `new`.
        let _ = unsafe { AttachThreadInput(self.me, self.other, false) };
    }
}

/// Puts the cursor back where it was when dropped (also on error paths).
pub struct CursorRestore(Option<POINT>);

impl CursorRestore {
    pub fn save() -> Self {
        let mut p = POINT::default();
        // SAFETY: writes into `p`.
        let ok = unsafe { GetCursorPos(&mut p) }.is_ok();
        Self(ok.then_some(p))
    }
}

impl Drop for CursorRestore {
    fn drop(&mut self) {
        if let Some(p) = self.0 {
            // SAFETY: moves the cursor; failure is harmless.
            let _ = unsafe { SetCursorPos(p.x, p.y) };
        }
    }
}

pub fn move_cursor(x: i32, y: i32) -> Result<()> {
    // SAFETY: moves the cursor.
    unsafe { SetCursorPos(x, y) }.context("SetCursorPos failed")
}

fn send_inputs(inputs: &[INPUT]) -> Result<()> {
    // SAFETY: `inputs` are fully initialised INPUT structs; cbsize is their size.
    let sent = unsafe { SendInput(inputs, size_of::<INPUT>() as i32) };
    if sent as usize != inputs.len() {
        bail!(
            "SendInput sent {sent} of {} events (blocked by UIPI or another desktop?)",
            inputs.len()
        );
    }
    Ok(())
}

fn key_input(vk: VIRTUAL_KEY, flags: KEYBD_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT { wVk: vk, wScan: 0, dwFlags: flags, time: 0, dwExtraInfo: 0 },
        },
    }
}

/// Key down + key up. `extended` for navigation-cluster keys (Home, End, ...).
pub fn send_key(vk: VIRTUAL_KEY, extended: bool) -> Result<()> {
    let base = if extended { KEYEVENTF_EXTENDEDKEY } else { KEYBD_EVENT_FLAGS(0) };
    send_inputs(&[key_input(vk, base), key_input(vk, base | KEYEVENTF_KEYUP)])
}

/// One wheel event scrolling down by `notches` notches at the cursor position.
pub fn send_wheel_down(notches: u32) -> Result<()> {
    let input = INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: 0,
                dy: 0,
                mouseData: wheel_mouse_data(notches),
                dwFlags: MOUSEEVENTF_WHEEL,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    send_inputs(&[input])
}

/// One wheel event scrolling up by `notches` notches at the cursor position.
pub fn send_wheel_up(notches: u32) -> Result<()> {
    let n = notches.min(crate::capture::logic::MAX_NOTCHES) as i32;
    let input = INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT { dx: 0, dy: 0, mouseData: (120 * n) as u32, dwFlags: MOUSEEVENTF_WHEEL, time: 0, dwExtraInfo: 0 },
        },
    };
    send_inputs(&[input])
}

/// Lines one wheel notch scrolls (Windows mouse setting). None when set to a page per notch.
pub fn wheel_scroll_lines() -> Option<u32> {
    let mut lines = 0u32;
    // SAFETY: SPI_GETWHEELSCROLLLINES writes one UINT to the pointer.
    let ok = unsafe {
        SystemParametersInfoW(SPI_GETWHEELSCROLLLINES, 0, Some(&mut lines as *mut u32 as *mut c_void), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0))
    };
    (ok.is_ok() && lines > 0 && lines != u32::MAX).then_some(lines)
}

/// True while Esc is held down (high bit of GetAsyncKeyState).
pub fn esc_down() -> bool {
    // SAFETY: global key state query.
    let s = unsafe { GetAsyncKeyState(VK_ESCAPE.0 as i32) };
    (s as u16 & 0x8000) != 0
}
