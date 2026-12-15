//! The app's look: colours, buttons and small controls shared by the home screen, the editor
//! and the dialogs. Light theme, 4 px grid, Pretendard.

use egui::{Color32, CornerRadius, FontId, Margin, Response, Sense, Shadow, Stroke, Ui, Vec2, pos2, vec2};

pub const INK: Color32 = Color32::from_rgb(0x14, 0x14, 0x14);
pub const TEXT: Color32 = Color32::from_rgb(0x50, 0x50, 0x50);
pub const BODY: Color32 = Color32::from_rgb(0x2b, 0x2f, 0x36);
pub const WEAK: Color32 = Color32::from_rgb(0x6e, 0x73, 0x7b);
pub const FAINT: Color32 = Color32::from_rgb(0xa3, 0xa8, 0xb0);
pub const BG: Color32 = Color32::from_rgb(0xf4, 0xf5, 0xf7);
pub const BORDER: Color32 = Color32::from_rgb(0xe6, 0xe8, 0xeb);
pub const LINE: Color32 = Color32::from_rgb(0xdf, 0xe2, 0xe6);
pub const DIVIDER: Color32 = Color32::from_rgb(0xec, 0xee, 0xf1);
pub const HOVER: Color32 = Color32::from_rgb(0xee, 0xf0, 0xf3);
pub const BLUE: Color32 = Color32::from_rgb(0x0a, 0x6f, 0xc2);
pub const BLUE_DARK: Color32 = Color32::from_rgb(0x08, 0x5a, 0x9e);
pub const BLUE_BG: Color32 = Color32::from_rgb(0xea, 0xf3, 0xfb);
pub const BLUE_INK: Color32 = Color32::from_rgb(0x0a, 0x5a, 0x9e);
pub const RED: Color32 = Color32::from_rgb(0xe5, 0x38, 0x3b);
pub const RED_DARK: Color32 = Color32::from_rgb(0xc9, 0x2a, 0x2d);
pub const ORANGE: Color32 = Color32::from_rgb(0xe0, 0x70, 0x00);
pub const WARN_INK: Color32 = Color32::from_rgb(0xb8, 0x54, 0x00);
pub const YELLOW: Color32 = Color32::from_rgb(0xe0, 0xa8, 0x00);
pub const YELLOW_BG: Color32 = Color32::from_rgb(0xff, 0xf6, 0xd6);
pub const YELLOW_INK: Color32 = Color32::from_rgb(0x6b, 0x52, 0x00);

/// Family name of the bundled Pretendard SemiBold.
pub const SEMIBOLD: &str = "pretendard-semibold";

pub fn regular(size: f32) -> FontId {
    FontId::proportional(size)
}

pub fn semibold(size: f32) -> FontId {
    FontId::new(size, egui::FontFamily::Name(SEMIBOLD.into()))
}

/// Light visuals that match the design: grey page, white surfaces, blue accents.
pub fn visuals() -> egui::Visuals {
    let mut v = egui::Visuals::light();
    v.panel_fill = BG;
    v.window_fill = Color32::WHITE;
    v.window_stroke = Stroke::new(1.0, BORDER);
    v.window_corner_radius = CornerRadius::same(12);
    v.menu_corner_radius = CornerRadius::same(8);
    v.window_shadow = Shadow { offset: [0, 12], blur: 32, spread: 0, color: Color32::from_black_alpha(40) };
    v.popup_shadow = Shadow { offset: [0, 8], blur: 24, spread: 0, color: Color32::from_black_alpha(32) };
    v.extreme_bg_color = Color32::WHITE;
    v.faint_bg_color = BG;
    v.hyperlink_color = BLUE;
    v.warn_fg_color = WARN_INK;
    v.error_fg_color = RED_DARK;
    v.selection.bg_fill = Color32::from_rgb(0xc8, 0xe0, 0xf6);
    v.selection.stroke = Stroke::new(1.0, BLUE);
    v.weak_text_color = Some(WEAK);
    let w = &mut v.widgets;
    w.noninteractive.fg_stroke = Stroke::new(1.0, TEXT);
    w.noninteractive.bg_stroke = Stroke::new(1.0, BORDER);
    for (state, fill, stroke) in [
        (&mut w.inactive, Color32::WHITE, LINE),
        (&mut w.hovered, HOVER, Color32::from_rgb(0xc9, 0xce, 0xd5)),
        (&mut w.active, BORDER, Color32::from_rgb(0xb4, 0xba, 0xc2)),
        (&mut w.open, HOVER, LINE),
    ] {
        state.weak_bg_fill = fill;
        state.bg_fill = fill;
        state.bg_stroke = Stroke::new(1.0, stroke);
        state.fg_stroke = Stroke::new(1.0, BODY);
        state.corner_radius = CornerRadius::same(6);
        state.expansion = 0.0;
    }
    v
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// No frame until hovered.
    Tool,
    /// White with a grey border.
    Secondary,
    /// Solid blue.
    Primary,
    /// Solid red, for "버리고 계속".
    Danger,
    /// Frameless with blue text, for "변경".
    Ghost,
}

/// A button in the app's style. `height` is usually 32.
pub fn button(ui: &mut Ui, kind: Kind, text: &str, height: f32, enabled: bool) -> Response {
    button_colored(ui, kind, text, height, enabled, None)
}

/// Like [`button`], with the text in `ink` (a red "구간 자르기").
pub fn button_colored(ui: &mut Ui, kind: Kind, text: &str, height: f32, enabled: bool, ink: Option<Color32>) -> Response {
    let font = match kind {
        Kind::Primary | Kind::Danger | Kind::Ghost => semibold(13.0),
        _ => regular(13.0),
    };
    let pad = match kind {
        Kind::Primary | Kind::Danger => 16.0,
        Kind::Ghost => 8.0,
        _ => 12.0,
    };
    let galley = ui.painter().layout_no_wrap(text.to_owned(), font, Color32::PLACEHOLDER);
    let size = vec2(galley.size().x + pad * 2.0, height);
    // Not focusable: Tab belongs to the editor (crop mode switches edges with it), and Enter must
    // not press whatever button Tab landed on.
    let sense = if enabled { Sense::CLICK } else { Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(size, sense);
    if ui.is_rect_visible(rect) {
        let hot = enabled && resp.hovered();
        let down = enabled && resp.is_pointer_button_down_on();
        let (fill, stroke, fg) = match kind {
            Kind::Tool => (if down { BORDER } else if hot { HOVER } else { Color32::TRANSPARENT }, None, BODY),
            Kind::Secondary => (if down { BORDER } else if hot { BG } else { Color32::WHITE }, Some(LINE), BODY),
            Kind::Primary => (if hot || down { BLUE_DARK } else { BLUE }, None, Color32::WHITE),
            Kind::Danger => (if hot || down { RED_DARK } else { RED }, None, Color32::WHITE),
            Kind::Ghost => (if hot || down { BLUE_BG } else { Color32::TRANSPARENT }, None, BLUE),
        };
        let fg = if enabled { ink.unwrap_or(fg) } else { FAINT };
        let fill = if enabled { fill } else if matches!(kind, Kind::Primary | Kind::Danger) { BORDER } else { fill };
        let radius = if kind == Kind::Ghost { 4 } else { 6 };
        ui.painter().rect_filled(rect, radius, fill);
        if let Some(s) = stroke {
            ui.painter().rect_stroke(rect, radius, Stroke::new(1.0, s), egui::StrokeKind::Inside);
        }
        let pos = rect.center() - galley.size() / 2.0;
        ui.painter().galley(pos, galley, fg);
    }
    if enabled { resp.on_hover_cursor(egui::CursorIcon::PointingHand) } else { resp }
}

/// A square icon button (a glyph such as ← ↶ ↷).
pub fn icon_button(ui: &mut Ui, glyph: &str, size: f32, enabled: bool) -> Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(size), if enabled { Sense::CLICK } else { Sense::hover() });
    if ui.is_rect_visible(rect) {
        let hot = enabled && resp.hovered();
        let down = enabled && resp.is_pointer_button_down_on();
        let fill = if down { BORDER } else if hot { HOVER } else { Color32::TRANSPARENT };
        ui.painter().rect_filled(rect, 6, fill);
        ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, glyph, regular(16.0), if enabled { BODY } else { FAINT });
    }
    resp
}

/// A thin vertical divider between groups in a bar.
pub fn vsep(ui: &mut Ui, margin: f32) {
    let (rect, _) = ui.allocate_exact_size(vec2(1.0 + margin * 2.0, 24.0), Sense::hover());
    ui.painter().vline(rect.center().x, rect.y_range(), Stroke::new(1.0, BORDER));
}

/// A grey rounded tray that holds a few related buttons, laid out left to right even inside a
/// right-to-left bar. `width` is the tray's outer width.
pub fn tray<R>(ui: &mut Ui, width: f32, add: impl FnOnce(&mut Ui) -> R) -> R {
    ui.allocate_ui_with_layout(vec2(width, 32.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
        egui::Frame::new()
            .fill(BG)
            .corner_radius(6)
            .inner_margin(Margin::same(2))
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                ui.horizontal(add).inner
            })
            .inner
    })
    .inner
}

/// A white card: rounded, softly shadowed.
pub fn card(padding: i8) -> egui::Frame {
    egui::Frame::new()
        .fill(Color32::WHITE)
        .corner_radius(12)
        .inner_margin(Margin::same(padding))
        .shadow(Shadow { offset: [0, 8], blur: 24, spread: 0, color: Color32::from_black_alpha(16) })
}

/// A dialog: a white card with a deeper shadow.
pub fn dialog_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(Color32::WHITE)
        .corner_radius(12)
        .inner_margin(Margin::same(24))
        .shadow(Shadow { offset: [0, 16], blur: 40, spread: 0, color: Color32::from_black_alpha(40) })
}

/// An on/off switch, 36 × 20.
pub fn switch(ui: &mut Ui, on: &mut bool) -> Response {
    let (rect, mut resp) = ui.allocate_exact_size(vec2(36.0, 20.0), Sense::click());
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    let t = ui.ctx().animate_bool(resp.id, *on);
    let track = if *on { BLUE } else { Color32::from_rgb(0xc9, 0xce, 0xd5) };
    ui.painter().rect_filled(rect, 10, track);
    let x = egui::lerp(rect.left() + 10.0..=rect.right() - 10.0, t);
    ui.painter().circle_filled(pos2(x, rect.center().y), 8.0, Color32::WHITE);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// A small grey section title in a side panel.
pub fn section_title(ui: &mut Ui, text: &str) {
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        ui.add_space(8.0);
        ui.label(egui::RichText::new(text).font(semibold(12.0)).color(WEAK));
    });
    ui.add_space(4.0);
}

/// A full-width row in a side panel; clickable when `click` is true.
pub fn list_row(ui: &mut Ui, click: bool, add: impl FnOnce(&mut Ui)) -> Response {
    let w = ui.available_width();
    let inner = egui::Frame::new().inner_margin(Margin::same(8)).corner_radius(6).show(ui, |ui| {
        ui.set_width(w - 16.0);
        ui.horizontal(add);
    });
    let resp = ui.interact(inner.response.rect, inner.response.id.with("row"), if click { Sense::click() } else { Sense::hover() });
    if click && resp.hovered() {
        ui.painter().rect_filled(inner.response.rect, 6, Color32::from_black_alpha(8));
    }
    if click { resp.on_hover_cursor(egui::CursorIcon::PointingHand) } else { resp }
}

/// A coloured 8 × 8 dot that marks a kind of edit or a seam.
pub fn dot(ui: &mut Ui, color: Color32, round: bool) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(8.0), Sense::hover());
    ui.painter().rect_filled(rect, if round { 4 } else { 2 }, color);
}

/// Buttons in a row at the right end of the available width; `add` lays them out right to
/// left, so add the primary action first.
pub fn right_buttons(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        add(ui);
    });
}
