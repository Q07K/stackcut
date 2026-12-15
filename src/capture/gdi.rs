//! Screen capture of a rectangle with plain GDI (BitBlt from the screen DC).
//!
//! The screen DC contains what DWM composited, i.e. exactly what the user sees
//! (Chrome's GPU-rendered content included, mouse cursor excluded). Anything
//! covering the rectangle is captured too, so the target must be in front.

use anyhow::{Context, Result, bail, ensure};
use image::RgbaImage;
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC,
    DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, GetDIBits, HBITMAP, HDC, ReleaseDC, SRCCOPY,
    SelectObject,
};

use super::logic::bgra_to_rgba_in_place;

/// Owns a screen DC, a memory DC and a bitmap sized for one rectangle, so
/// repeated grabs reuse them. Everything is released in `Drop`, including when
/// construction fails half-way.
pub struct Grabber {
    screen: HDC,
    mem: HDC,
    bmp: HBITMAP,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
}

impl Grabber {
    /// `rect` = (left, top, right, bottom) in physical screen pixels.
    pub fn new(rect: (i32, i32, i32, i32)) -> Result<Self> {
        let (l, t, r, b) = rect;
        let (w, h) = (r - l, b - t);
        ensure!(w > 0 && h > 0, "capture rectangle is empty: {rect:?}");

        let mut g = Grabber {
            screen: HDC::default(),
            mem: HDC::default(),
            bmp: HBITMAP::default(),
            x: l,
            y: t,
            w,
            h,
        };
        // SAFETY: plain GDI object creation; results are null-checked and owned by
        // `g`, whose Drop releases whatever was created if we bail below.
        unsafe {
            g.screen = GetDC(None);
            if g.screen.is_invalid() {
                bail!("GetDC(screen) failed");
            }
            g.mem = CreateCompatibleDC(Some(g.screen));
            if g.mem.is_invalid() {
                bail!("CreateCompatibleDC failed");
            }
            g.bmp = CreateCompatibleBitmap(g.screen, w, h);
            if g.bmp.is_invalid() {
                bail!("CreateCompatibleBitmap({w}x{h}) failed");
            }
        }
        Ok(g)
    }

    /// Copies the rectangle from the screen and returns it as RGBA (alpha 255).
    pub fn grab(&mut self) -> Result<RgbaImage> {
        // 1) BitBlt screen -> bitmap. The bitmap must be selected into the memory DC
        //    for the blit and deselected again before GetDIBits.
        // SAFETY: all handles are valid (checked in `new`); the previous selection
        // is restored before leaving the block.
        let blit = unsafe {
            let old = SelectObject(self.mem, self.bmp.into());
            if old.is_invalid() {
                bail!("SelectObject failed");
            }
            let r = BitBlt(
                self.mem,
                0,
                0,
                self.w,
                self.h,
                Some(self.screen),
                self.x,
                self.y,
                SRCCOPY,
            );
            SelectObject(self.mem, old);
            r
        };
        blit.context("BitBlt from the screen failed")?;

        // 2) GetDIBits into a top-down (negative height) 32-bit BI_RGB buffer.
        let mut bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: self.w,
                biHeight: -self.h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut buf = vec![0u8; self.w as usize * self.h as usize * 4];
        // SAFETY: `buf` holds exactly w*h 32-bit pixels as described by `bmi`; the
        // bitmap is not selected into any DC at this point.
        let lines = unsafe {
            GetDIBits(
                self.screen,
                self.bmp,
                0,
                self.h as u32,
                Some(buf.as_mut_ptr().cast()),
                &mut bmi,
                DIB_RGB_COLORS,
            )
        };
        ensure!(
            lines == self.h,
            "GetDIBits returned {lines} lines, expected {}",
            self.h
        );

        bgra_to_rgba_in_place(&mut buf);
        RgbaImage::from_raw(self.w as u32, self.h as u32, buf)
            .context("frame buffer has the wrong size")
    }
}

impl Drop for Grabber {
    fn drop(&mut self) {
        // SAFETY: each handle was created by us (or is null and skipped) and is
        // released exactly once; the bitmap is never left selected into `mem`.
        unsafe {
            if !self.bmp.is_invalid() {
                let _ = DeleteObject(self.bmp.into());
            }
            if !self.mem.is_invalid() {
                let _ = DeleteDC(self.mem);
            }
            if !self.screen.is_invalid() {
                ReleaseDC(None, self.screen);
            }
        }
    }
}

/// One-shot grab of a screen rectangle (physical pixels).
pub fn grab_rect(rect: (i32, i32, i32, i32)) -> Result<RgbaImage> {
    super::win::ensure_dpi_awareness();
    Grabber::new(rect)?.grab()
}
