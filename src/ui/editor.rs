//! The editor: a tall-image timeline you can cut, trim and pad, at any zoom.
//!
//! Positions are row *boundaries* (the line between two rows), like edit points on a video
//! timeline: the playhead is where a blank is inserted, and the in/out points bound a cut.

use egui::{Align2, Color32, FontId, Key, Pos2, Rect, Sense, Stroke, Vec2, pos2};

use super::tiles::{MAX_LEVEL, TILE_COLS, TILE_ROWS, TileCache, TileKey};
use crate::edl::{EditMark, Edl, Segment};
use crate::project::Document;
use crate::store::RowSource;

pub const MIN_ZOOM: f32 = 0.002;
pub const MAX_ZOOM: f32 = 64.0;
const MINIMAP_W: f32 = 72.0;
/// Gap between the page and the canvas edge when the width is fitted.
const PAGE_INSET: f32 = 24.0;

pub const BLUE: Color32 = Color32::from_rgb(0x0a, 0x6f, 0xc2);
pub const RED: Color32 = Color32::from_rgb(0xe5, 0x38, 0x3b);
const MAGENTA: Color32 = Color32::from_rgb(0xc0, 0x26, 0xb0);
const YELLOW: Color32 = Color32::from_rgb(0xff, 0xc4, 0x00);
const CANVAS_BG: Color32 = Color32::from_rgb(0xe6, 0xe8, 0xeb);

pub enum Action {
    None,
    Save,
    Export,
}

/// Which side of the horizontal crop the arrow keys move.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CropEdge {
    Left,
    Right,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum CropDrag {
    Edge(CropEdge),
    /// Dragging out a new kept range from this column.
    Range(u32),
}

/// One step of edit history: the document state on the other side of the edit, and what the
/// edit was ("640 px 잘라냄 · 12,480행").
struct Step {
    edl: Edl,
    label: String,
}

pub struct Editor {
    pub doc: Document,
    undo: Vec<Step>,
    redo: Vec<Step>,
    /// Physical screen pixels per image pixel (1.0 = 100%).
    pub zoom: f32,
    scroll_y: f64,
    scroll_x: f64,
    pub playhead: u32,
    pub in_pt: Option<u32>,
    pub out_pt: Option<u32>,
    drag_anchor: Option<u32>,
    pub blank_height: u32,
    pub blank_color: Color32,
    /// Picking the blank colour from the image: the next click on the canvas takes its colour.
    pub eyedropper: bool,
    fit_pending: bool,
    pub dirty: bool,
    hover_row: Option<u32>,
    canvas_rows: f64,
    canvas_w_px: f32,
    /// Side-crop mode: the whole width is shown with handles at the kept edges.
    pub crop_mode: bool,
    crop_drag: Option<CropDrag>,
    crop_focus: CropEdge,
    /// True while one drag or typed value is changing the crop, so it becomes one undo step.
    crop_gesture: bool,
    /// Draw the lines where rows were cut out.
    pub show_marks: bool,
    /// Draw a grid over the image.
    pub show_grid: bool,
    /// Multiplier for mouse-wheel scrolling on the canvas.
    pub wheel_speed: f32,
}

impl Editor {
    pub fn new(doc: Document) -> Self {
        Self {
            doc,
            undo: Vec::new(),
            redo: Vec::new(),
            zoom: 1.0,
            scroll_y: 0.0,
            scroll_x: 0.0,
            playhead: 0,
            in_pt: None,
            out_pt: None,
            drag_anchor: None,
            blank_height: 200,
            blank_color: Color32::WHITE,
            eyedropper: false,
            fit_pending: true,
            dirty: false,
            hover_row: None,
            canvas_rows: 1000.0,
            canvas_w_px: 1000.0,
            crop_mode: false,
            crop_drag: None,
            crop_focus: CropEdge::Left,
            crop_gesture: false,
            show_marks: true,
            show_grid: false,
            wheel_speed: 1.0,
        }
    }

    pub fn height(&self) -> u32 {
        self.doc.edl.height()
    }

    pub fn width(&self) -> u32 {
        self.doc.view().width()
    }

    /// Width of the widest source, before any side crop.
    pub fn full_width(&self) -> u32 {
        self.doc.stores.iter().map(|s| s.width()).max().unwrap_or(1)
    }

    /// The kept columns `[x0, x1)` of the sources.
    pub fn crop_bounds(&self) -> (u32, u32) {
        self.doc.edl.crop_bounds(self.full_width())
    }

    /// Source columns drawn on the canvas: everything in crop mode, else the kept columns.
    fn shown_x(&self) -> (u32, u32) {
        if self.crop_mode { (0, self.full_width()) } else { self.crop_bounds() }
    }

    fn shown_width(&self) -> u32 {
        let (a, b) = self.shown_x();
        b - a
    }

    /// After the shown columns change, keeps the same source column under the same screen spot.
    fn keep_view(&mut self, old_x0: u32) {
        let new_x0 = self.shown_x().0;
        self.scroll_x += old_x0 as f64 - new_x0 as f64;
        self.clamp_scroll();
    }

    /// Where a Ctrl+click or Ctrl+drag at `b` selects from: the end of the selection farther
    /// from `b` (so the selection grows to `b`, or shrinks to it from inside), else the playhead.
    pub fn range_anchor(&self, b: u32) -> u32 {
        match self.selection() {
            Some((a, e)) => {
                if b.abs_diff(a) >= b.abs_diff(e) {
                    a
                } else {
                    e
                }
            }
            None => self.playhead,
        }
    }

    pub fn selection(&self) -> Option<(u32, u32)> {
        match (self.in_pt, self.out_pt) {
            (Some(a), Some(b)) if a != b => Some((a.min(b), a.max(b))),
            _ => None,
        }
    }

    fn apply(&mut self, label: String, f: impl FnOnce(&mut Edl)) {
        let old_x0 = self.shown_x().0;
        self.end_crop_gesture();
        let before = self.doc.edl.clone();
        f(&mut self.doc.edl);
        if self.doc.edl != before {
            self.undo.push(Step { edl: before, label });
            self.redo.clear();
            self.dirty = true;
        }
        self.clamp();
        self.keep_view(old_x0);
    }

    fn clamp(&mut self) {
        let h = self.height();
        self.playhead = self.playhead.min(h);
        self.in_pt = self.in_pt.map(|v| v.min(h));
        self.out_pt = self.out_pt.map(|v| v.min(h));
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }
    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub fn undo(&mut self) {
        let old_x0 = self.shown_x().0;
        self.end_crop_gesture();
        if let Some(prev) = self.undo.pop() {
            let edl = std::mem::replace(&mut self.doc.edl, prev.edl);
            self.redo.push(Step { edl, label: prev.label });
            self.dirty = true;
            self.clamp();
            self.keep_view(old_x0);
        }
    }

    pub fn redo(&mut self) {
        let old_x0 = self.shown_x().0;
        self.end_crop_gesture();
        if let Some(next) = self.redo.pop() {
            let edl = std::mem::replace(&mut self.doc.edl, next.edl);
            self.undo.push(Step { edl, label: next.label });
            self.dirty = true;
            self.clamp();
            self.keep_view(old_x0);
        }
    }

    /// What each undo step would take back, newest first.
    pub fn undo_labels(&self) -> Vec<&str> {
        // A crop gesture that is back where it began has no step yet (see end_crop_gesture).
        let skip = usize::from(self.crop_gesture && self.undo.last().map(|s| &s.edl) == Some(&self.doc.edl));
        self.undo.iter().rev().skip(skip).map(|s| s.label.as_str()).collect()
    }

    /// What each redo step would do again, next first.
    pub fn redo_labels(&self) -> Vec<&str> {
        self.redo.iter().rev().map(|s| s.label.as_str()).collect()
    }

    /// Undoes `n` steps at once (from the history list).
    pub fn undo_steps(&mut self, n: usize) {
        for _ in 0..n {
            self.undo();
        }
    }

    pub fn redo_steps(&mut self, n: usize) {
        for _ in 0..n {
            self.redo();
        }
    }

    pub fn cut_selection(&mut self) {
        if let Some((a, b)) = self.selection() {
            self.apply(format!("{} px 잘라냄 · {}행", fmt_int((b - a) as u64), fmt_int(a as u64)), |e| e.cut(a, b));
            self.playhead = a;
            self.in_pt = None;
            self.out_pt = None;
        }
    }

    pub fn trim_above(&mut self) {
        let p = self.playhead;
        self.apply(format!("위쪽 {} px 잘라냄", fmt_int(p as u64)), |e| e.trim_top(p));
        self.playhead = 0;
        self.in_pt = None;
        self.out_pt = None;
        self.scroll_y = 0.0;
    }

    pub fn trim_below(&mut self) {
        let p = self.playhead;
        let n = self.height().saturating_sub(p);
        self.apply(format!("아래쪽 {} px 잘라냄", fmt_int(n as u64)), |e| e.trim_bottom(p));
        self.in_pt = None;
        self.out_pt = None;
    }

    pub fn insert_blank(&mut self) {
        let (p, h, c) = (self.playhead, self.blank_height, self.blank_color.to_srgba_unmultiplied());
        self.apply(format!("{} px 공백 · {}행", fmt_int(h as u64), fmt_int(p as u64)), |e| e.insert_blank(p, h, c));
    }

    /// Turns side-crop mode on or off. In crop mode the whole width is shown.
    pub fn set_crop_mode(&mut self, on: bool) {
        if self.crop_mode == on {
            return;
        }
        let old_x0 = self.shown_x().0;
        self.end_crop_gesture();
        self.crop_drag = None;
        self.crop_mode = on;
        self.keep_view(old_x0);
        self.fit_pending = true;
    }

    /// Sets the kept columns as one undo step.
    pub fn set_crop(&mut self, x0: u32, x1: u32) {
        let full = self.full_width();
        self.apply(crop_label(x0, x1, full), |e| e.set_crop(x0, x1, full));
    }

    /// Changes the kept columns during a drag or while a value is being typed; the whole
    /// gesture becomes one undo step (finish it with [`Self::end_crop_gesture`]).
    pub fn set_crop_gesture(&mut self, x0: u32, x1: u32) {
        let full = self.full_width();
        if !self.crop_gesture {
            self.undo.push(Step { edl: self.doc.edl.clone(), label: String::new() });
            self.redo.clear();
            self.crop_gesture = true;
        }
        if let Some(step) = self.undo.last_mut() {
            step.label = crop_label(x0.min(full), x1.min(full), full);
        }
        let old_x0 = self.shown_x().0;
        self.doc.edl.set_crop(x0, x1, full);
        self.dirty = true;
        self.keep_view(old_x0);
    }

    pub fn end_crop_gesture(&mut self) {
        if self.crop_gesture {
            self.crop_gesture = false;
            // A gesture that ended where it started leaves no undo step.
            if self.undo.last().map(|s| &s.edl) == Some(&self.doc.edl) {
                self.undo.pop();
            }
        }
    }

    /// Moves the focused crop edge by `delta` columns. Presses in a row make one undo step.
    pub fn nudge_crop(&mut self, delta: i64) {
        let full = self.full_width() as i64;
        let (x0, x1) = self.crop_bounds();
        let (x0, x1) = (x0 as i64, x1 as i64);
        let (a, b) = match self.crop_focus {
            CropEdge::Left => ((x0 + delta).clamp(0, x1 - 1), x1),
            CropEdge::Right => (x0, (x1 + delta).clamp(x0 + 1, full)),
        };
        // Key presses in a row are one undo step, like a drag; any other edit ends it.
        self.set_crop_gesture(a as u32, b as u32);
    }

    pub fn set_crop_focus(&mut self, e: CropEdge) {
        self.crop_focus = e;
    }

    /// The colour of the shown image at `row`, `col` (a column of what is shown, after the side crop).
    pub fn color_at(&self, row: u32, col: u32) -> Option<Color32> {
        let view = self.doc.view();
        if row >= view.height() || col >= view.width() {
            return None;
        }
        let mut buf = vec![0u8; view.width() as usize * 4];
        view.read_row(row, &mut buf);
        let p = &buf[col as usize * 4..][..4];
        Some(Color32::from_rgb(p[0], p[1], p[2]))
    }

    /// Zooms to `z`, keeping the image point at `at` where it is on screen. `at` is a place on
    /// the canvas as fractions of its width and height (None: the middle).
    pub fn set_zoom(&mut self, z: f32, at: Option<(f64, f64)>) {
        let z = z.clamp(MIN_ZOOM, MAX_ZOOM);
        let (fx, fy) = at.unwrap_or((0.5, 0.5));
        let cols = self.canvas_w_px as f64 / self.zoom as f64;
        let (row, col) = (self.scroll_y + fy * self.canvas_rows, self.scroll_x + fx * cols);
        let k = (self.zoom / z) as f64;
        self.canvas_rows *= k;
        self.zoom = z;
        self.scroll_y = row - fy * self.canvas_rows;
        self.scroll_x = col - fx * cols * k;
        self.clamp_scroll();
    }

    pub fn zoom_step(&mut self, up: bool) {
        // 1, 2, 3, 4, 6, 8 ... style steps.
        let f = if up { 2f32.powf(0.5) } else { 2f32.powf(-0.5) };
        let mut z = self.zoom * f;
        if (z - z.round()).abs() < 0.08 && z >= 1.0 {
            z = z.round();
        }
        self.set_zoom(z, None);
    }

    pub fn fit_width(&mut self) {
        self.fit_pending = true;
    }

    fn clamp_scroll(&mut self) {
        let h = self.height() as f64;
        let max = (h - self.canvas_rows * 0.5).max(0.0);
        self.scroll_y = self.scroll_y.clamp(-self.canvas_rows * 0.25, max.max(0.0));
        let w = self.shown_width() as f64;
        let cols = self.canvas_w_px as f64 / self.zoom as f64;
        self.scroll_x = if cols >= w { -(cols - w) / 2.0 } else { self.scroll_x.clamp(0.0, w - cols) };
    }

    /// Keyboard shortcuts. Returns a request for the app (save/export).
    pub fn handle_keys(&mut self, ctx: &egui::Context) -> Action {
        if ctx.egui_wants_keyboard_input() {
            return Action::None;
        }
        let mut action = Action::None;
        ctx.input_mut(|i| {
            let shift = i.modifiers.shift;
            let step = if i.modifiers.ctrl { 100 } else if shift { 10 } else { 1 };
            let cmd = egui::Modifiers::COMMAND;
            if i.consume_key(cmd | egui::Modifiers::SHIFT, Key::Z) || i.consume_key(cmd, Key::Y) {
                self.redo();
            }
            if i.consume_key(cmd, Key::Z) {
                self.undo();
            }
            if i.consume_key(cmd | egui::Modifiers::SHIFT, Key::S) {
                action = Action::Export;
            }
            if i.consume_key(cmd, Key::S) {
                action = Action::Save;
            }
            if i.consume_key(cmd, Key::Num0) {
                self.fit_width();
            }
            if i.consume_key(cmd, Key::Num1) {
                let fy = (self.playhead as f64 - self.scroll_y) / self.canvas_rows.max(1.0);
                self.set_zoom(1.0, Some((0.5, fy.clamp(0.0, 1.0))));
            }
            if i.consume_key(cmd, Key::Equals) || i.consume_key(cmd, Key::Plus) {
                self.zoom_step(true);
            }
            if i.consume_key(cmd, Key::Minus) {
                self.zoom_step(false);
            }
            let h = self.height();
            let mut moved = false;
            if i.key_pressed(Key::ArrowUp) {
                self.playhead = self.playhead.saturating_sub(step);
                moved = true;
            }
            if i.key_pressed(Key::ArrowDown) {
                self.playhead = (self.playhead + step).min(h);
                moved = true;
            }
            if i.key_pressed(Key::Home) {
                self.playhead = 0;
                moved = true;
            }
            if i.key_pressed(Key::End) {
                self.playhead = h;
                moved = true;
            }
            if i.key_pressed(Key::PageUp) {
                self.scroll_y -= self.canvas_rows * 0.9;
            }
            if i.key_pressed(Key::PageDown) {
                self.scroll_y += self.canvas_rows * 0.9;
            }
            if i.key_pressed(Key::C) && i.modifiers.is_none() {
                self.set_crop_mode(!self.crop_mode);
            } else if self.crop_mode {
                if i.consume_key(egui::Modifiers::NONE, Key::Tab) {
                    self.crop_focus = match self.crop_focus {
                        CropEdge::Left => CropEdge::Right,
                        CropEdge::Right => CropEdge::Left,
                    };
                }
                if i.key_pressed(Key::ArrowLeft) {
                    self.nudge_crop(-(step as i64));
                }
                if i.key_pressed(Key::ArrowRight) {
                    self.nudge_crop(step as i64);
                }
                if i.key_pressed(Key::Enter) || i.key_pressed(Key::Escape) {
                    self.set_crop_mode(false);
                }
            } else if i.key_pressed(Key::Escape) {
                if self.eyedropper {
                    self.eyedropper = false;
                } else {
                    self.in_pt = None;
                    self.out_pt = None;
                }
            }
            if (i.key_pressed(Key::D) || i.key_pressed(Key::Backspace) || i.key_pressed(Key::X)) && !i.modifiers.ctrl {
                self.cut_selection();
            }
            if i.key_pressed(Key::B) && i.modifiers.is_none() {
                self.insert_blank();
            }
            if moved {
                // Keep the playhead on screen.
                let p = self.playhead as f64;
                if p < self.scroll_y || p > self.scroll_y + self.canvas_rows {
                    self.scroll_y = p - self.canvas_rows * 0.5;
                } else if p > self.scroll_y + self.canvas_rows * 0.95 {
                    self.scroll_y = p - self.canvas_rows * 0.95;
                } else if p < self.scroll_y + self.canvas_rows * 0.05 {
                    self.scroll_y = p - self.canvas_rows * 0.05;
                }
            }
        });
        self.clamp();
        action
    }

    /// Draws the canvas and the minimap into `rect`, and handles the mouse.
    pub fn show_canvas(&mut self, ui: &mut egui::Ui, tiles: &mut TileCache) {
        let full = ui.available_rect_before_wrap();
        let ppp = ui.ctx().pixels_per_point();
        let minimap = Rect::from_min_max(pos2(full.right() - MINIMAP_W, full.top()), full.max);
        let canvas = Rect::from_min_max(full.min, pos2(minimap.left() - 4.0, full.bottom()));
        ui.allocate_rect(full, Sense::hover());
        ui.painter().rect_filled(full, 0.0, ui.visuals().panel_fill);
        tiles.set_sources(&self.doc.stores);

        self.canvas_w_px = canvas.width() * ppp;
        if self.fit_pending && self.shown_width() > 0 {
            let room = (canvas.width() - 2.0 * PAGE_INSET).max(canvas.width() * 0.5);
            self.zoom = (room * ppp / self.shown_width() as f32).clamp(MIN_ZOOM, MAX_ZOOM);
            self.fit_pending = false;
        }
        let s = self.zoom / ppp; // points per image px
        self.canvas_rows = canvas.height() as f64 / s as f64;
        self.clamp_scroll();

        // ---- mouse on the canvas
        let resp = ui.interact(canvas, ui.scope_id().with("canvas"), Sense::click_and_drag());
        let row_at = |y: f32, scroll_y: f64| scroll_y + (y - canvas.top()) as f64 / s as f64;
        let h = self.height();
        let boundary = |y: f32, scroll_y: f64| row_at(y, scroll_y).round().clamp(0.0, h as f64) as u32;
        self.hover_row = resp.hover_pos().map(|p| row_at(p.y, self.scroll_y).floor().max(0.0) as u32).filter(|&r| r < h);
        if resp.hovered() {
            let (scroll, zoom_delta, pointer) = ui.input(|i| (i.smooth_scroll_delta, i.zoom_delta(), i.pointer.hover_pos()));
            if zoom_delta != 1.0 {
                let at = pointer.map(|p| (((p.x - canvas.left()) / canvas.width()) as f64, ((p.y - canvas.top()) / canvas.height()) as f64));
                self.set_zoom(self.zoom * zoom_delta, at);
            } else if scroll != Vec2::ZERO {
                self.scroll_y -= (scroll.y * self.wheel_speed / s) as f64;
                self.scroll_x -= (scroll.x * self.wheel_speed / s) as f64;
                self.clamp_scroll();
            }
        }
        let s = self.zoom / ppp;
        // Image pixel under a screen point (row, column of what is shown).
        let pixel_at = |p: Pos2, scroll_x: f64, scroll_y: f64| {
            let (row, col) = (row_at(p.y, scroll_y).floor(), (scroll_x + (p.x - canvas.left()) as f64 / s as f64).floor());
            (row >= 0.0 && col >= 0.0).then_some((row as u32, col as u32))
        };
        let mut picked = false;
        if self.eyedropper && !self.crop_mode {
            if let Some(p) = resp.hover_pos() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
                if let Some(c) = pixel_at(p, self.scroll_x, self.scroll_y).and_then(|(r, c)| self.color_at(r, c)) {
                    // The colour under the pointer, next to it.
                    let at = p + Vec2::new(16.0, 16.0);
                    ui.painter().circle(at + Vec2::splat(10.0), 10.0, c, Stroke::new(2.0, Color32::WHITE));
                    ui.painter().circle_stroke(at + Vec2::splat(10.0), 11.0, Stroke::new(1.0, Color32::from_gray(120)));
                }
            }
            if resp.clicked_by(egui::PointerButton::Primary)
                && let Some(p) = resp.interact_pointer_pos()
            {
                if let Some(c) = pixel_at(p, self.scroll_x, self.scroll_y).and_then(|(r, c)| self.color_at(r, c)) {
                    self.blank_color = c;
                }
                self.eyedropper = false;
                picked = true;
            }
        }
        if self.crop_mode {
            self.crop_mouse(ui, &resp, canvas, s);
        } else if self.eyedropper || picked {
            // The click picks a colour, nothing else.
        } else if resp.drag_started_by(egui::PointerButton::Primary) {
            if let Some(p) = resp.interact_pointer_pos() {
                let b = boundary(p.y, self.scroll_y);
                // Ctrl+drag stretches the selection (or one from the playhead) instead of starting anew.
                let a = if ui.input(|i| i.modifiers.command) { self.range_anchor(b) } else { b };
                self.drag_anchor = Some(a);
                self.in_pt = Some(a.min(b));
                self.out_pt = (a != b).then_some(a.max(b));
                self.playhead = b;
            }
        }
        if !self.crop_mode && !self.eyedropper && !picked && resp.dragged_by(egui::PointerButton::Primary) {
            if let (Some(a), Some(p)) = (self.drag_anchor, resp.interact_pointer_pos()) {
                // Auto-scroll near the edges.
                if p.y < canvas.top() + 12.0 {
                    self.scroll_y -= 20.0 / s as f64;
                } else if p.y > canvas.bottom() - 12.0 {
                    self.scroll_y += 20.0 / s as f64;
                }
                self.clamp_scroll();
                let b = boundary(p.y.clamp(canvas.top(), canvas.bottom()), self.scroll_y);
                self.in_pt = Some(a.min(b));
                self.out_pt = Some(a.max(b));
                self.playhead = b;
            }
        }
        if resp.drag_stopped_by(egui::PointerButton::Primary) {
            self.drag_anchor = None;
        }
        if resp.dragged_by(egui::PointerButton::Middle) || resp.dragged_by(egui::PointerButton::Secondary) {
            let d = resp.drag_delta();
            self.scroll_y -= (d.y / s) as f64;
            self.scroll_x -= (d.x / s) as f64;
            self.clamp_scroll();
        }
        if !self.crop_mode && !picked && resp.clicked() {
            if let Some(p) = resp.interact_pointer_pos() {
                let b = boundary(p.y, self.scroll_y);
                if ui.input(|i| i.modifiers.command) {
                    // Ctrl+click: select everything between the anchor and here.
                    let a = self.range_anchor(b);
                    self.in_pt = Some(a.min(b));
                    self.out_pt = Some(a.max(b));
                } else {
                    self.playhead = b;
                    self.in_pt = None;
                    self.out_pt = None;
                }
            }
        }

        // ---- paint the canvas
        let painter = ui.painter_at(canvas);
        painter.rect_filled(canvas, 0.0, CANVAS_BG);
        let level = level_for(self.zoom);
        let view = ViewXf {
            origin: canvas.min,
            sx: s,
            sy: s,
            scroll_x: self.scroll_x,
            scroll_y: self.scroll_y,
            rows: self.canvas_rows,
            cols: canvas.width() as f64 / s as f64,
            level,
        };
        paint_document(&painter, ui.ctx(), tiles, &self.doc, self.shown_x(), &view);

        if self.show_grid {
            self.paint_grid(&painter, canvas, s);
        }
        self.paint_overlays(&painter, canvas, s);
        if self.crop_mode {
            self.paint_crop(&painter, canvas, s);
        }
        self.show_minimap(ui, tiles, minimap, canvas);
    }

    /// Screen x of source column `col` (crop mode shows source column 0 at image column 0).
    fn x_screen(&self, canvas: Rect, s: f32, col: f64) -> f32 {
        canvas.left() + ((col - self.shown_x().0 as f64 - self.scroll_x) * s as f64) as f32
    }

    /// Source column boundary under screen x.
    fn col_at(&self, canvas: Rect, s: f32, x: f32) -> u32 {
        let c = self.scroll_x + self.shown_x().0 as f64 + (x - canvas.left()) as f64 / s as f64;
        c.round().clamp(0.0, self.full_width() as f64) as u32
    }

    /// Mouse in crop mode: drag a yellow edge, or drag out a new kept range anywhere else.
    fn crop_mouse(&mut self, ui: &egui::Ui, resp: &egui::Response, canvas: Rect, s: f32) {
        const GRAB: f32 = 7.0;
        let (x0, x1) = self.crop_bounds();
        let (sx0, sx1) = (self.x_screen(canvas, s, x0 as f64), self.x_screen(canvas, s, x1 as f64));
        let near = |x: f32| -> Option<CropEdge> {
            let (d0, d1) = ((x - sx0).abs(), (x - sx1).abs());
            if d0 <= GRAB && d0 <= d1 {
                Some(CropEdge::Left)
            } else if d1 <= GRAB {
                Some(CropEdge::Right)
            } else {
                None
            }
        };
        if let Some(p) = resp.hover_pos()
            && (near(p.x).is_some() || self.crop_drag.is_some())
        {
            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
        }
        if resp.drag_started_by(egui::PointerButton::Primary)
            && let Some(p) = resp.interact_pointer_pos()
        {
            // A drag is its own undo step, apart from arrow-key nudges just before it.
            self.end_crop_gesture();
            self.crop_drag = Some(match near(p.x) {
                Some(e) => {
                    self.crop_focus = e;
                    CropDrag::Edge(e)
                }
                None => CropDrag::Range(self.col_at(canvas, s, p.x)),
            });
        }
        if resp.dragged_by(egui::PointerButton::Primary)
            && let (Some(drag), Some(p)) = (self.crop_drag, resp.interact_pointer_pos())
        {
            // Auto-scroll sideways near the edges.
            if p.x < canvas.left() + 12.0 {
                self.scroll_x -= 20.0 / s as f64;
            } else if p.x > canvas.right() - 12.0 {
                self.scroll_x += 20.0 / s as f64;
            }
            self.clamp_scroll();
            let c = self.col_at(canvas, s, p.x.clamp(canvas.left(), canvas.right()));
            let (x0, x1) = self.crop_bounds();
            match drag {
                CropDrag::Edge(CropEdge::Left) => self.set_crop_gesture(c.min(x1 - 1), x1),
                CropDrag::Edge(CropEdge::Right) => self.set_crop_gesture(x0, c.max(x0 + 1)),
                CropDrag::Range(a) if a != c => {
                    self.crop_focus = if c < a { CropEdge::Left } else { CropEdge::Right };
                    self.set_crop_gesture(a.min(c), a.max(c));
                }
                CropDrag::Range(_) => {}
            }
        }
        if resp.drag_stopped_by(egui::PointerButton::Primary) {
            self.crop_drag = None;
            self.end_crop_gesture();
        }
    }

    /// Crop mode: dims the columns that will be removed and draws the kept edges.
    fn paint_crop(&self, painter: &egui::Painter, canvas: Rect, s: f32) {
        let full = self.full_width();
        let (x0, x1) = self.crop_bounds();
        let (sx0, sx1) = (self.x_screen(canvas, s, x0 as f64), self.x_screen(canvas, s, x1 as f64));
        let (img_l, img_r) = (self.x_screen(canvas, s, 0.0), self.x_screen(canvas, s, full as f64));
        let y_top = self.y_screen(canvas, s, 0.0).max(canvas.top());
        let y_bot = self.y_screen(canvas, s, self.height() as f64).min(canvas.bottom());
        let dim = Color32::from_rgba_unmultiplied(20, 24, 32, 140);
        if sx0 > img_l {
            painter.rect_filled(Rect::from_min_max(pos2(img_l, y_top), pos2(sx0, y_bot)), 0.0, dim);
        }
        if img_r > sx1 {
            painter.rect_filled(Rect::from_min_max(pos2(sx1, y_top), pos2(img_r, y_bot)), 0.0, dim);
        }
        let mid = canvas.center().y;
        for (x, edge) in [(sx0, CropEdge::Left), (sx1, CropEdge::Right)] {
            let focused = edge == self.crop_focus;
            painter.line_segment([pos2(x, canvas.top()), pos2(x, canvas.bottom())], Stroke::new(if focused { 3.0 } else { 2.0 }, YELLOW));
            // Grip in the middle of the edge, outlined so it reads on any page.
            let grip = Rect::from_center_size(pos2(x, mid), Vec2::new(8.0, 40.0));
            painter.rect_filled(grip.expand(2.0), 6.0, Color32::WHITE);
            painter.rect_filled(grip, 4.0, YELLOW);
            // How much this edge cuts, next to the grip.
            let (text, pos, align) = match edge {
                CropEdge::Left => (format!("{} px", fmt_int(x0 as u64)), pos2(x + 12.0, mid + 28.0), Align2::LEFT_TOP),
                CropEdge::Right => (format!("{} px", fmt_int((full - x1) as u64)), pos2(x - 12.0, mid + 28.0), Align2::RIGHT_TOP),
            };
            let ink = Color32::from_rgb(0x3d, 0x2f, 0x00);
            if focused {
                pill(painter, pos, align, text, ink, YELLOW, None);
            } else {
                pill(painter, pos, align, text, ink, Color32::WHITE, Some(YELLOW));
            }
        }
    }

    fn y_screen(&self, canvas: Rect, s: f32, row: f64) -> f32 {
        canvas.top() + ((row - self.scroll_y) * s as f64) as f32
    }

    /// A grid over the shown image, from its top-left corner. The step is 1, 2 or 5 × 10ⁿ image
    /// px, the smallest that leaves at least 48 points between lines.
    fn paint_grid(&self, painter: &egui::Painter, canvas: Rect, s: f32) {
        let step = grid_step(s);
        let (w, h) = (self.shown_width() as f64, self.height() as f64);
        let x_of = |c: f64| canvas.left() + ((c - self.scroll_x) * s as f64) as f32;
        let (left, right) = (x_of(0.0).max(canvas.left()), x_of(w).min(canvas.right()));
        let (top, bottom) = (self.y_screen(canvas, s, 0.0).max(canvas.top()), self.y_screen(canvas, s, h).min(canvas.bottom()));
        if left >= right || top >= bottom {
            return;
        }
        let stroke = Stroke::new(1.0, Color32::from_rgba_unmultiplied(0, 160, 220, 110));
        let first = |scroll: f64| (scroll.max(0.0) / step).floor() * step;
        let mut c = first(self.scroll_x);
        while c <= w && x_of(c) <= right {
            painter.vline(painter.round_to_pixel_center(x_of(c)), top..=bottom, stroke);
            c += step;
        }
        let mut r = first(self.scroll_y);
        while r <= h && self.y_screen(canvas, s, r) <= bottom {
            painter.hline(left..=right, painter.round_to_pixel_center(self.y_screen(canvas, s, r)), stroke);
            r += step;
        }
    }

    fn paint_overlays(&self, painter: &egui::Painter, canvas: Rect, s: f32) {
        let heights = self.doc.source_heights();
        // Edit points: where rows were cut out.
        for m in self.doc.edl.marks(&heights).into_iter().filter(|_| self.show_marks) {
            if let EditMark::Cut { at, len, .. } = m {
                let y = self.y_screen(canvas, s, at as f64);
                if y >= canvas.top() - 2.0 && y <= canvas.bottom() + 2.0 {
                    painter.line_segment([pos2(canvas.left(), y), pos2(canvas.right(), y)], Stroke::new(2.0, MAGENTA));
                    pill(painter, pos2(canvas.left() + 12.0, y), Align2::LEFT_CENTER, format!("{} px 잘라냄", fmt_int(len as u64)), Color32::WHITE, MAGENTA, None);
                }
            }
        }
        // Selection.
        if let Some((a, b)) = self.selection() {
            let r = Rect::from_x_y_ranges(canvas.x_range(), self.y_screen(canvas, s, a as f64)..=self.y_screen(canvas, s, b as f64));
            painter.rect_filled(r, 0.0, Color32::from_rgba_unmultiplied(10, 111, 194, 46));
            painter.line_segment([r.left_top(), r.right_top()], Stroke::new(1.5, BLUE));
            painter.line_segment([r.left_bottom(), r.right_bottom()], Stroke::new(1.5, BLUE));
        } else if let Some(p) = self.in_pt.or(self.out_pt) {
            let y = self.y_screen(canvas, s, p as f64);
            painter.line_segment([pos2(canvas.left(), y), pos2(canvas.right(), y)], Stroke::new(1.5, BLUE));
        }
        // Playhead.
        let y = self.y_screen(canvas, s, self.playhead as f64);
        painter.line_segment([pos2(canvas.left(), y), pos2(canvas.right(), y)], Stroke::new(2.0, RED));
        painter.add(egui::Shape::convex_polygon(
            vec![pos2(canvas.left(), y - 6.0), pos2(canvas.left() + 8.0, y), pos2(canvas.left(), y + 6.0)],
            RED,
            Stroke::NONE,
        ));
    }

    fn show_minimap(&mut self, ui: &mut egui::Ui, tiles: &mut TileCache, rect: Rect, canvas: Rect) {
        let h = self.height().max(1) as f64;
        let w = self.shown_width().max(1) as f64;
        let ppp = ui.ctx().pixels_per_point();
        let sy = (rect.height() as f64 / h) as f32;
        let sx = (rect.width() as f64 / w) as f32;
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 0.0, Color32::WHITE);
        let xf = ViewXf {
            origin: rect.min,
            sx,
            sy,
            scroll_x: 0.0,
            scroll_y: 0.0,
            rows: h,
            cols: w,
            level: level_for(sy * ppp),
        };
        paint_document(&painter, ui.ctx(), tiles, &self.doc, self.shown_x(), &xf);
        let y0 = rect.top() + (self.scroll_y.max(0.0) * sy as f64) as f32;
        let y1 = rect.top() + ((self.scroll_y + self.canvas_rows).min(h) * sy as f64) as f32;
        let vr = Rect::from_x_y_ranges(rect.x_range(), y0..=y1.max(y0 + 2.0));
        painter.rect_filled(vr, 0.0, Color32::from_rgba_unmultiplied(10, 111, 194, 36));
        painter.rect_stroke(vr, 0.0, Stroke::new(1.0, BLUE), egui::StrokeKind::Inside);
        let py = rect.top() + (self.playhead as f64 * sy as f64) as f32;
        painter.line_segment([pos2(rect.left(), py), pos2(rect.right(), py)], Stroke::new(1.0, RED));
        let resp = ui.interact(rect, ui.scope_id().with("minimap"), Sense::click_and_drag());
        if resp.clicked() || resp.dragged() {
            if let Some(p) = resp.interact_pointer_pos() {
                let row = ((p.y - rect.top()) / sy) as f64;
                self.scroll_y = row - self.canvas_rows / 2.0;
                self.clamp_scroll();
            }
        }
        let _ = canvas;
    }

    /// The status bar: size, cursor (with its source row), playhead, and the kept width while
    /// a side crop is set.
    pub fn footer_parts(&self) -> Vec<String> {
        let mut parts = vec![format!("{} × {} px", fmt_int(self.width() as u64), fmt_int(self.height() as u64))];
        if let Some(r) = self.hover_row {
            let src = match self.doc.edl.source_row_at(r) {
                Some((s, row)) if self.doc.stores.len() > 1 => format!(" · 원본 #{} {}행", s + 1, fmt_int(row as u64)),
                Some((_, row)) if row != r => format!(" · 원본 {}행", fmt_int(row as u64)),
                Some(_) => String::new(),
                None => " · 공백".into(),
            };
            parts.push(format!("커서 {}행{src}", fmt_int(r as u64)));
        }
        parts.push(format!("재생헤드 {}", fmt_int(self.playhead as u64)));
        if self.doc.edl.crop_x.is_some() || self.crop_mode {
            let (x0, x1) = self.crop_bounds();
            parts.push(format!("남는 폭 {} px", fmt_int((x1 - x0) as u64)));
        }
        parts
    }
}

/// Picks the tile level whose resolution is just above what the screen shows.
fn level_for(zoom_px: f32) -> u8 {
    if zoom_px >= 1.0 {
        0
    } else {
        ((1.0 / zoom_px).log2().floor() as i32).clamp(0, MAX_LEVEL as i32) as u8
    }
}

/// Maps image coordinates to screen points.
struct ViewXf {
    origin: Pos2,
    sx: f32,
    sy: f32,
    scroll_x: f64,
    scroll_y: f64,
    rows: f64,
    cols: f64,
    level: u8,
}

impl ViewXf {
    fn y(&self, row: f64) -> f32 {
        self.origin.y + ((row - self.scroll_y) * self.sy as f64) as f32
    }
    fn x(&self, col: f64) -> f32 {
        self.origin.x + ((col - self.scroll_x) * self.sx as f64) as f32
    }
}

/// Draws the document. `x_range` = source columns to draw (they start at image column 0).
fn paint_document(painter: &egui::Painter, ctx: &egui::Context, tiles: &mut TileCache, doc: &Document, x_range: (u32, u32), xf: &ViewXf) {
    tiles.begin_frame(ctx);
    let width = (x_range.1 - x_range.0) as f64;
    let top = xf.scroll_y;
    let bot = xf.scroll_y + xf.rows;
    let c_lo = xf.scroll_x.max(0.0);
    let c_hi = (xf.scroll_x + xf.cols).min(width);
    if c_hi <= c_lo {
        return;
    }
    let crop_x0 = x_range.0 as f64;
    let mut o = 0f64;
    for seg in &doc.edl.segments {
        let len = seg.len() as f64;
        let (a, b) = (o.max(top), (o + len).min(bot));
        if a < b {
            match *seg {
                Segment::Blank { color, .. } => {
                    let r = Rect::from_x_y_ranges(xf.x(0.0)..=xf.x(width), xf.y(a)..=xf.y(b));
                    painter.rect_filled(r, 0.0, Color32::from_rgba_unmultiplied(color[0], color[1], color[2], color[3]));
                }
                Segment::Source { src, start, len: slen } => {
                    let store_w = doc.stores[src as usize].width() as f64;
                    // Visible source rows of this segment.
                    let s_lo = (start as f64 + (a - o)).floor().max(start as f64) as u32;
                    let s_hi = ((start as f64 + (b - o)).ceil() as u32).min(start + slen);
                    let lvl = xf.level;
                    let rspan = TILE_ROWS << lvl;
                    let cspan = TILE_COLS << lvl;
                    let sc_lo = (c_lo + crop_x0) as u32;
                    let sc_hi = ((c_hi + crop_x0).ceil() as u32).min(store_w as u32);
                    for tr in s_lo / rspan..=(s_hi.saturating_sub(1)) / rspan {
                        for tc in sc_lo / cspan..=(sc_hi.saturating_sub(1)) / cspan {
                            let key = TileKey { src, level: lvl, row: tr, col: tc };
                            let (kr0, kr1) = key.src_rows();
                            let (kc0, kc1) = key.src_cols();
                            let r0 = kr0.max(start);
                            let r1 = kr1.min(start + slen).min(s_hi.max(r0));
                            let r0 = r0.max(s_lo.min(r1));
                            let c0 = kc0.max(sc_lo);
                            let c1 = kc1.min(sc_hi);
                            if r0 >= r1 || c0 >= c1 {
                                continue;
                            }
                            let screen = Rect::from_min_max(
                                pos2(xf.x(c0 as f64 - crop_x0), xf.y(o + (r0 - start) as f64)),
                                pos2(xf.x(c1 as f64 - crop_x0), xf.y(o + (r1 - start) as f64)),
                            );
                            draw_tile_part(painter, ctx, tiles, key, (r0, r1), (c0, c1), screen);
                        }
                    }
                }
            }
        }
        o += len;
        if o >= bot {
            break;
        }
    }
}

fn draw_tile_part(painter: &egui::Painter, ctx: &egui::Context, tiles: &mut TileCache, key: TileKey, rows: (u32, u32), cols: (u32, u32), screen: Rect) {
    let uv_for = |k: TileKey, size: [u32; 2]| {
        let f = k.factor() as f32;
        let (kr0, _) = k.src_rows();
        let (kc0, _) = k.src_cols();
        let v0 = (rows.0 - kr0) as f32 / f / size[1] as f32;
        let v1 = (rows.1 - kr0) as f32 / f / size[1] as f32;
        let u0 = (cols.0 - kc0) as f32 / f / size[0] as f32;
        let u1 = (cols.1 - kc0) as f32 / f / size[0] as f32;
        Rect::from_min_max(pos2(u0, v0), pos2(u1.min(1.0), v1.min(1.0)))
    };
    if let Some(t) = tiles.get(ctx, key) {
        painter.image(t.tex.id(), screen, uv_for(key, t.size), Color32::WHITE);
        return;
    }
    // Not ready yet: show a coarser level if we have one.
    for lvl in key.level + 1..=(key.level + 6).min(MAX_LEVEL) {
        let ck = TileKey { src: key.src, level: lvl, row: rows.0 / (TILE_ROWS << lvl), col: cols.0 / (TILE_COLS << lvl) };
        if let Some(t) = tiles.peek(ck) {
            painter.image(t.tex.id(), screen, uv_for(ck, t.size), Color32::WHITE);
            return;
        }
    }
    painter.rect_filled(screen, 0.0, Color32::from_gray(90));
}

/// A small rounded label on the canvas.
/// The grid step in image px at `s` points per image px: 1, 2 or 5 × 10ⁿ, at least 48 points.
fn grid_step(s: f32) -> f64 {
    let mut base = 1.0;
    loop {
        for m in [1.0, 2.0, 5.0] {
            if base * m * s as f64 >= 48.0 {
                return base * m;
            }
        }
        base *= 10.0;
    }
}

fn pill(painter: &egui::Painter, pos: Pos2, align: Align2, text: String, fg: Color32, bg: Color32, border: Option<Color32>) -> Rect {
    let galley = painter.layout_no_wrap(text, FontId::proportional(11.0), fg);
    let r = align.anchor_size(pos, galley.size() + Vec2::new(12.0, 4.0));
    painter.rect_filled(r, 4.0, bg);
    if let Some(b) = border {
        painter.rect_stroke(r, 4.0, Stroke::new(1.0, b), egui::StrokeKind::Inside);
    }
    painter.galley(r.min + Vec2::new(6.0, 2.0), galley, fg);
    r
}

pub fn fmt_int(v: u64) -> String {
    let s = v.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// History label for a side crop.
fn crop_label(x0: u32, x1: u32, full: u32) -> String {
    if x0 == 0 && x1 >= full {
        "좌우 자르기 없앰".into()
    } else {
        format!("좌우 자름 · 왼쪽 {} · 오른쪽 {} px", fmt_int(x0 as u64), fmt_int(full.saturating_sub(x1) as u64))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wide_editor() -> Editor {
        let img = image::RgbaImage::from_fn(4000, 5000, |x, y| image::Rgba([(x % 256) as u8, (y % 256) as u8, 7, 255]));
        let store = std::sync::Arc::new(crate::store::RowStore::from_rgba(&img).unwrap());
        let doc = Document::new(vec![store], vec![crate::project::Source { name: "t".into(), notes: vec![] }]);
        let mut ed = Editor::new(doc);
        ed.zoom = 1.0;
        ed.canvas_w_px = 1000.0;
        ed.canvas_rows = 800.0;
        ed.scroll_x = 1000.0;
        ed.scroll_y = 2000.0;
        ed
    }

    #[test]
    fn zoom_keeps_the_point_under_the_mouse() {
        let mut ed = wide_editor();
        // The mouse at 30% across, 60% down: image column 1300, row 2480.
        ed.set_zoom(2.0, Some((0.3, 0.6)));
        let cols = ed.canvas_w_px as f64 / ed.zoom as f64;
        assert!((ed.scroll_x + 0.3 * cols - 1300.0).abs() < 1e-6, "{}", ed.scroll_x);
        assert!((ed.scroll_y + 0.6 * ed.canvas_rows - 2480.0).abs() < 1e-6, "{}", ed.scroll_y);
        ed.set_zoom(0.5, Some((0.3, 0.6)));
        let cols = ed.canvas_w_px as f64 / ed.zoom as f64;
        assert!((ed.scroll_x + 0.3 * cols - 1300.0).abs() < 1e-6, "{}", ed.scroll_x);
    }

    #[test]
    fn eyedropper_reads_the_shown_pixel() {
        let mut ed = wide_editor();
        assert_eq!(ed.color_at(300, 260), Some(Color32::from_rgb(4, 44, 7)));
        // After a side crop, columns count from the crop's left edge.
        ed.set_crop(100, 3000);
        assert_eq!(ed.color_at(300, 160), Some(Color32::from_rgb(4, 44, 7)));
        assert_eq!(ed.color_at(5000, 0), None);
    }

    #[test]
    fn zoom_steps_change_zoom() {
        let img = image::RgbaImage::from_pixel(100, 5000, image::Rgba([1, 2, 3, 255]));
        let store = std::sync::Arc::new(crate::store::RowStore::from_rgba(&img).unwrap());
        let doc = Document::new(vec![store], vec![crate::project::Source { name: "t".into(), notes: vec![] }]);
        let mut ed = Editor::new(doc);
        ed.zoom = 1.0;
        ed.zoom_step(true);
        assert!(ed.zoom > 1.3, "{}", ed.zoom);
        ed.zoom_step(false);
        ed.zoom_step(false);
        assert!(ed.zoom < 0.8, "{}", ed.zoom);
        ed.set_zoom(1000.0, None);
        assert_eq!(ed.zoom, MAX_ZOOM);
    }

    #[test]
    fn ctrl_click_anchor() {
        let img = image::RgbaImage::from_pixel(10, 1000, image::Rgba([255, 255, 255, 255]));
        let store = std::sync::Arc::new(crate::store::RowStore::from_rgba(&img).unwrap());
        let doc = Document::new(vec![store], vec![crate::project::Source { name: "t".into(), notes: vec![] }]);
        let mut ed = Editor::new(doc);
        // No selection: from the playhead.
        ed.playhead = 100;
        assert_eq!(ed.range_anchor(400), 100);
        // A selection grows toward the click, or shrinks to it from inside.
        ed.in_pt = Some(200);
        ed.out_pt = Some(300);
        assert_eq!(ed.range_anchor(500), 200);
        assert_eq!(ed.range_anchor(50), 300);
        assert_eq!(ed.range_anchor(280), 200);
    }

    #[test]
    fn grid_step_is_one_two_five() {
        assert_eq!(grid_step(100.0), 1.0);
        assert_eq!(grid_step(30.0), 2.0);
        assert_eq!(grid_step(1.0), 50.0);
        assert_eq!(grid_step(0.94), 100.0);
        assert_eq!(grid_step(0.01), 5000.0);
    }

    #[test]
    fn side_crop_steps_and_undo() {
        // 100 px wide: 12 white columns, content, 20 white columns; a full-width black footer.
        let img = image::RgbaImage::from_fn(100, 300, |x, y| {
            if y >= 295 { image::Rgba([0, 0, 0, 255]) } else if x < 12 || x >= 80 { image::Rgba([255, 255, 255, 255]) } else { image::Rgba([(x * 3) as u8, y as u8, 9, 255]) }
        });
        let store = std::sync::Arc::new(crate::store::RowStore::from_rgba(&img).unwrap());
        let doc = Document::new(vec![store], vec![crate::project::Source { name: "t".into(), notes: vec![] }]);
        let mut ed = Editor::new(doc);

        // One drag of several moves is one undo step.
        ed.set_crop_gesture(5, 100);
        ed.set_crop_gesture(9, 100);
        ed.end_crop_gesture();
        assert_eq!(ed.crop_bounds(), (9, 100));
        assert_eq!(ed.width(), 91);
        ed.undo();
        assert_eq!(ed.crop_bounds(), (0, 100));
        assert!(!ed.can_undo());
        // A gesture that ends where it began leaves no undo step.
        ed.set_crop_gesture(0, 100);
        ed.end_crop_gesture();
        assert!(!ed.can_undo());

        // Arrow keys move the focused edge.
        ed.set_crop_focus(CropEdge::Right);
        ed.nudge_crop(-10);
        assert_eq!(ed.crop_bounds(), (0, 90));
        ed.set_crop_focus(CropEdge::Left);
        ed.nudge_crop(-5);
        assert_eq!(ed.crop_bounds(), (0, 90));

        ed.set_crop(12, 80);
        assert_eq!(ed.width(), 68);
        ed.set_crop(0, 100);
        assert_eq!(ed.doc.edl.crop_x, None);
    }

    #[test]
    fn history_has_labels_and_jumps_several_steps() {
        let img = image::RgbaImage::from_pixel(100, 5000, image::Rgba([1, 2, 3, 255]));
        let store = std::sync::Arc::new(crate::store::RowStore::from_rgba(&img).unwrap());
        let doc = Document::new(vec![store], vec![crate::project::Source { name: "t".into(), notes: vec![] }]);
        let mut ed = Editor::new(doc);
        ed.in_pt = Some(100);
        ed.out_pt = Some(740);
        ed.cut_selection();
        ed.playhead = 1000;
        ed.blank_height = 48;
        ed.insert_blank();
        ed.set_crop_gesture(10, 100);
        ed.set_crop_gesture(12, 90);
        ed.end_crop_gesture();
        assert_eq!(ed.undo_labels(), vec!["좌우 자름 · 왼쪽 12 · 오른쪽 10 px", "48 px 공백 · 1,000행", "640 px 잘라냄 · 100행"]);
        ed.undo_steps(2);
        assert_eq!(ed.undo_labels(), vec!["640 px 잘라냄 · 100행"]);
        assert_eq!(ed.redo_labels(), vec!["48 px 공백 · 1,000행", "좌우 자름 · 왼쪽 12 · 오른쪽 10 px"]);
        assert_eq!(ed.height(), 5000 - 640);
        ed.redo_steps(2);
        assert_eq!(ed.crop_bounds(), (12, 90));
        assert!(!ed.can_redo());
    }

    #[test]
    fn crop_nudges_in_a_row_are_one_step_and_other_edits_end_them() {
        let img = image::RgbaImage::from_pixel(100, 2000, image::Rgba([1, 2, 3, 255]));
        let store = std::sync::Arc::new(crate::store::RowStore::from_rgba(&img).unwrap());
        let doc = Document::new(vec![store], vec![crate::project::Source { name: "t".into(), notes: vec![] }]);
        let mut ed = Editor::new(doc);
        ed.set_crop_mode(true);
        ed.set_crop_focus(CropEdge::Left);

        // nudge, nudge -> blank -> nudge: three steps, the blank's label untouched.
        ed.nudge_crop(5);
        ed.nudge_crop(5);
        ed.playhead = 500;
        ed.blank_height = 40;
        ed.insert_blank();
        ed.nudge_crop(3);
        assert_eq!(ed.undo_labels(), vec!["좌우 자름 · 왼쪽 13 · 오른쪽 0 px", "40 px 공백 · 500행", "좌우 자름 · 왼쪽 10 · 오른쪽 0 px"]);

        // undo, then nudge: the new nudge is its own step and undoes cleanly.
        ed.undo();
        assert_eq!(ed.crop_bounds(), (10, 100));
        ed.nudge_crop(4);
        assert_eq!(ed.undo_labels().len(), 3);
        ed.undo();
        assert_eq!(ed.crop_bounds(), (10, 100));
        assert_eq!(ed.undo_labels(), vec!["40 px 공백 · 500행", "좌우 자름 · 왼쪽 10 · 오른쪽 0 px"]);

        // Leaving crop mode ends the run: nudges before and after are two steps.
        ed.nudge_crop(1);
        ed.set_crop_mode(false);
        ed.set_crop_mode(true);
        ed.nudge_crop(1);
        assert_eq!(ed.undo_labels().len(), 4);

        // Nudges that come back to the start leave no step, and the history skips them.
        ed.nudge_crop(2); // same run as the nudge just before: 11 -> 14 is one step
        ed.set_crop_mode(false);
        ed.set_crop_mode(true);
        let before = ed.undo_labels().len();
        ed.nudge_crop(7);
        ed.nudge_crop(-7);
        assert_eq!(ed.undo_labels().len(), before);
        assert_eq!(before, 4);
        ed.undo_steps(1);
        assert_eq!(ed.crop_bounds(), (11, 100));
    }

    #[test]
    fn formats() {
        assert_eq!(fmt_int(1234567), "1,234,567");
        assert_eq!(fmt_int(12), "12");
        assert_eq!(level_for(1.0), 0);
        assert_eq!(level_for(0.5), 1);
        assert_eq!(level_for(0.3), 1);
        assert_eq!(level_for(0.01), 6);
    }
}
