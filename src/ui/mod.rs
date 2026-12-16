//! Desktop app: open images (joined top to bottom) or a saved project, edit, and export.

mod editor;
mod tiles;
mod widgets;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};

use egui::{Color32, Margin, RichText};

use crate::export::{self, ExportOptions, ExportReport, Format};
use crate::project::Document;
use editor::{Action, CropEdge, Editor, fmt_int};
use tiles::TileCache;
use widgets::{BG, BLUE, BLUE_BG, BLUE_INK, BORDER, DIVIDER, INK, Kind, RED, TEXT, WARN_INK, WEAK, YELLOW, YELLOW_BG, YELLOW_INK};

pub const APP_TITLE: &str = "이미지 이어붙이기";

pub fn run(initial: Vec<PathBuf>) -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(APP_TITLE)
            .with_inner_size([1280.0, 860.0])
            .with_min_inner_size([720.0, 480.0])
            .with_drag_and_drop(true),
        ..Default::default()
    };
    eframe::run_native(
        APP_TITLE,
        options,
        Box::new(move |cc| {
            install_fonts(&cc.egui_ctx);
            install_style(&cc.egui_ctx);
            let mut app = App::new();
            if !initial.is_empty() {
                app.open_paths(initial);
            }
            Ok(Box::new(app))
        }),
    )
}

/// UI text uses Pretendard (bundled, SIL OFL 1.1, see assets/fonts). Numbers in the ruler keep
/// egui's monospace face, with Pretendard behind it for Hangul.
fn install_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    let bundled: [(&str, &'static [u8]); 2] = [
        ("pretendard", include_bytes!("../../assets/fonts/Pretendard-Regular.ttf")),
        (widgets::SEMIBOLD, include_bytes!("../../assets/fonts/Pretendard-SemiBold.ttf")),
    ];
    for (name, bytes) in bundled {
        fonts.font_data.insert(name.into(), Arc::new(egui::FontData::from_static(bytes)));
    }
    fonts.families.entry(egui::FontFamily::Proportional).or_default().insert(0, "pretendard".into());
    fonts.families.entry(egui::FontFamily::Monospace).or_default().push("pretendard".into());
    // Fallbacks from the system (not bundled): Malgun Gothic, and Segoe UI Symbol for ↶ ↷.
    let windir = std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".into());
    for (name, file) in [("malgun", "malgun.ttf"), ("segoe-symbol", "seguisym.ttf")] {
        if let Ok(bytes) = std::fs::read(Path::new(&windir).join("Fonts").join(file)) {
            fonts.font_data.insert(name.into(), Arc::new(egui::FontData::from_owned(bytes)));
            for fam in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
                fonts.families.entry(fam).or_default().push(name.into());
            }
        }
    }
    // SemiBold first, then the regular proportional chain for anything it lacks.
    let mut heading = vec![widgets::SEMIBOLD.to_string()];
    heading.extend(fonts.families[&egui::FontFamily::Proportional].iter().cloned());
    fonts.families.insert(egui::FontFamily::Name(widgets::SEMIBOLD.into()), heading);
    ctx.set_fonts(fonts);
}

/// Light theme only. Spacing on a 4 px grid (2 px and 6 px allowed as half steps).
fn install_style(ctx: &egui::Context) {
    ctx.set_theme(egui::Theme::Light);
    ctx.set_visuals_of(egui::Theme::Light, widgets::visuals());
    ctx.all_styles_mut(|style| {
        let s = &mut style.spacing;
        s.item_spacing = egui::vec2(8.0, 4.0);
        s.button_padding = egui::vec2(8.0, 4.0);
        s.window_margin = Margin::same(12);
        s.menu_margin = Margin::same(4);
        s.menu_spacing = 2.0;
        s.indent = 16.0;
        s.icon_spacing = 4.0;
        s.interact_size = egui::vec2(40.0, 24.0);
        s.scroll.bar_inner_margin = 4.0;
        s.scroll.bar_outer_margin = 0.0;
        style.text_styles.insert(egui::TextStyle::Body, widgets::regular(13.0));
        style.text_styles.insert(egui::TextStyle::Button, widgets::regular(13.0));
        style.text_styles.insert(egui::TextStyle::Heading, widgets::semibold(16.0));
    });
}

enum Mode {
    Home,
    Editor(Box<Editor>),
}

enum JobResult {
    Opened(Document),
    Exported(ExportReport),
    Saved(PathBuf, bool),
    /// A short title and the details (often the system's own words).
    Failed(String, String),
}

struct Job {
    title: String,
    status: Arc<Mutex<(f32, String)>>,
    cancel: Arc<AtomicBool>,
    rx: Receiver<JobResult>,
}

struct Settings {
    /// Where save and export dialogs start when the document has no folder yet.
    out_dir: PathBuf,
    /// Mouse-wheel scroll multiplier on the canvas, kept in the settings file.
    wheel_speed: f32,
}

/// %APPDATA%\stackcut\settings.txt: `key=value` lines.
fn settings_file() -> Option<PathBuf> {
    std::env::var_os("APPDATA").map(|d| PathBuf::from(d).join("stackcut").join("settings.txt"))
}

fn load_wheel_speed() -> f32 {
    let text = settings_file().and_then(|p| std::fs::read_to_string(p).ok()).unwrap_or_default();
    text.lines()
        .find_map(|l| l.strip_prefix("wheel_speed="))
        .and_then(|v| v.trim().parse::<f32>().ok())
        .filter(|v| (0.2..=10.0).contains(v))
        .unwrap_or(1.0)
}

fn save_wheel_speed(v: f32) {
    if let Some(p) = settings_file() {
        let _ = p.parent().map(std::fs::create_dir_all);
        let _ = std::fs::write(p, format!("wheel_speed={v}\n"));
    }
}

/// A note at the bottom of the window: a title, detail lines (warnings in orange), and 확인.
#[derive(Clone)]
struct Toast {
    title: String,
    lines: Vec<(String, bool)>,
    error: bool,
}

impl Toast {
    fn info(title: impl Into<String>) -> Self {
        Self { title: title.into(), lines: Vec::new(), error: false }
    }
    fn error(title: impl Into<String>, detail: impl Into<String>) -> Self {
        let detail = detail.into();
        let lines = if detail.is_empty() { Vec::new() } else { vec![(detail, false)] };
        Self { title: title.into(), lines, error: true }
    }
    fn line(mut self, text: impl Into<String>) -> Self {
        self.lines.push((text.into(), false));
        self
    }
    fn warn(mut self, text: impl Into<String>) -> Self {
        self.lines.push((text.into(), true));
        self
    }
}

pub struct App {
    mode: Mode,
    /// Width the editor toolbar's one row needs (the window is kept at least this wide).
    bar_w: f32,
    tiles: TileCache,
    job: Option<Job>,
    settings: Settings,
    toast: Option<Toast>,
    confirm_discard: Option<Box<dyn FnOnce(&mut App) + Send>>,
    show_keys: bool,
    /// Keyboard focus is dropped until this pass (see the crop-mode Tab handling).
    drop_focus_until: u64,
    last_title: String,
}

/// What the editor's top bar asked for this frame.
#[derive(Default)]
struct BarOut {
    go_home: bool,
    save: bool,
    export: bool,
}

impl App {
    fn new() -> Self {
        let pictures = std::env::var("USERPROFILE").map(|p| PathBuf::from(p).join("Pictures")).unwrap_or_else(|_| PathBuf::from("."));
        Self {
            mode: Mode::Home,
            tiles: TileCache::default(),
            job: None,
            settings: Settings { out_dir: pictures, wheel_speed: load_wheel_speed() },
            toast: None,
            confirm_discard: None,
            bar_w: 0.0,
            show_keys: false,
            drop_focus_until: 0,
            last_title: String::new(),
        }
    }

    fn editor_dirty(&self) -> bool {
        matches!(&self.mode, Mode::Editor(e) if e.dirty)
    }

    /// Runs `f` now, or after the user confirms discarding unsaved edits.
    fn guard_discard(&mut self, f: impl FnOnce(&mut App) + Send + 'static) {
        if self.editor_dirty() {
            self.confirm_discard = Some(Box::new(f));
        } else {
            f(self);
        }
    }

    fn start_job(&mut self, title: &str, work: impl FnOnce(&Mutex<(f32, String)>, &AtomicBool) -> JobResult + Send + 'static) {
        let (tx, rx) = channel();
        let status = Arc::new(Mutex::new((0.0, String::new())));
        let cancel = Arc::new(AtomicBool::new(false));
        let (s2, c2) = (status.clone(), cancel.clone());
        std::thread::spawn(move || {
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| work(&s2, &c2)))
                .unwrap_or_else(|_| JobResult::Failed("내부 오류가 발생했습니다".into(), String::new()));
            let _ = tx.send(r);
        });
        self.job = Some(Job { title: title.into(), status, cancel, rx });
    }

    fn open_paths(&mut self, paths: Vec<PathBuf>) {
        self.start_job("여는 중", move |st, _| {
            st.lock().unwrap().1 = format!("{}개 파일", paths.len());
            match Document::open(&paths) {
                Ok(d) => JobResult::Opened(d),
                Err(e) => JobResult::Failed("열 수 없습니다".into(), format!("{e:#}")),
            }
        });
    }

    fn pick_and_open(&mut self) {
        let files = rfd::FileDialog::new()
            .set_title("편집할 이미지 열기 (여러 개를 고르면 위에서 아래로 이어 붙입니다)")
            .add_filter("이미지", &["png", "jpg", "jpeg", "bmp", "tif", "tiff", "webp", "gif"])
            .add_filter("프로젝트", &["json"])
            .pick_files();
        if let Some(mut files) = files {
            files.sort();
            self.guard_discard(move |app| app.open_paths(files));
        }
    }

    fn pick_and_open_project(&mut self) {
        if let Some(dir) = rfd::FileDialog::new().set_title("폴더 열기").set_directory(&self.settings.out_dir).pick_folder() {
            self.guard_discard(move |app| app.open_paths(vec![dir]));
        }
    }

    fn save_project(&mut self) {
        let Mode::Editor(ed) = &self.mode else { return };
        let folder = match &ed.doc.folder {
            Some(f) => f.clone(),
            None => {
                let Some(parent) = rfd::FileDialog::new().set_title("프로젝트를 저장할 폴더 선택").set_directory(&self.settings.out_dir).pick_folder() else {
                    return;
                };
                let stem = ed.doc.sources.first().map(|s| s.name.clone()).unwrap_or_default();
                let stem = Path::new(&stem).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "편집".into());
                parent.join(format!("{stem}_편집"))
            }
        };
        let mut doc = ed.doc.clone();
        let first = doc.folder.as_deref() != Some(folder.as_path());
        self.start_job("저장 중", move |_, _| match doc.save_project(&folder) {
            Ok(()) => JobResult::Saved(folder, first),
            Err(e) => JobResult::Failed("저장하지 못했습니다".into(), format!("{e:#}")),
        });
    }

    /// Exports one lossless PNG.
    /// Asks where to save, then writes the PNG.
    fn run_export(&mut self) {
        let Mode::Editor(ed) = &self.mode else { return };
        let stem = ed
            .doc
            .folder
            .as_ref()
            .and_then(|f| f.file_name())
            .map(|s| s.to_string_lossy().into_owned())
            .or_else(|| ed.doc.sources.first().and_then(|s| Path::new(&s.name).file_stem().map(|x| x.to_string_lossy().into_owned())))
            .unwrap_or_else(|| "결과".into());
        let start_dir = ed.doc.folder.clone().unwrap_or_else(|| self.settings.out_dir.clone());
        let Some(path) = rfd::FileDialog::new().set_title("내보내기").set_directory(&start_dir).set_file_name(format!("{stem}.png")).add_filter("PNG 이미지", &["png"]).save_file() else {
            return;
        };
        let stores = ed.doc.stores.clone();
        let edl = ed.doc.edl.clone();
        let opts = ExportOptions::default();
        self.start_job("내보내는 중", move |st, cancel| {
            let view = crate::edl::EditedView::new(&stores, &edl);
            let progress = |p: f32| *st.lock().unwrap() = (p, format!("{:.0}%", p * 100.0));
            match export::export(&view, Format::Png, &path, &opts, &progress, cancel) {
                Ok(r) => JobResult::Exported(r),
                Err(e) if cancel.load(Ordering::Relaxed) => JobResult::Failed("내보내기를 취소했습니다".into(), format!("{e}")),
                Err(e) => JobResult::Failed("내보내지 못했습니다".into(), format!("{e:#}")),
            }
        });
    }

    fn poll_job(&mut self, ctx: &egui::Context) {
        let Some(job) = &self.job else { return };
        let Ok(result) = job.rx.try_recv() else {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
            return;
        };
        self.job = None;
        match result {
            JobResult::Opened(doc) => {
                let notes: Vec<String> = doc.sources.iter().flat_map(|s| s.notes.iter().map(move |n| format!("{}: {n}", s.name))).collect();
                self.mode = Mode::Editor(Box::new(Editor::new(doc)));
                if !notes.is_empty() {
                    let mut t = Toast::info("열면서 확인할 점");
                    for n in notes {
                        t = t.warn(n);
                    }
                    self.toast = Some(t);
                }
            }
            JobResult::Saved(folder, first) => {
                if let Mode::Editor(ed) = &mut self.mode {
                    ed.doc.folder = Some(folder.clone());
                    ed.dirty = false;
                }
                if first {
                    self.toast = Some(Toast::info("저장했습니다").line(folder.display().to_string()));
                }
            }
            JobResult::Exported(r) => {
                let mut t = Toast::info("내보냈습니다");
                if let Some(f) = r.files.first() {
                    t = t.line(f.display().to_string());
                }
                if !r.warnings.is_empty() {
                    t = t.warn("높이가 100만 px를 넘어서 일부 뷰어는 이 PNG를 열지 못할 수 있습니다.");
                }
                self.toast = Some(t);
            }
            JobResult::Failed(title, detail) => self.toast = Some(Toast::error(title, detail)),
        }
    }

    fn home_ui(&mut self, ui: &mut egui::Ui) {
        egui::CentralPanel::no_frame().show(ui, |ui| {
            ui.painter().rect_filled(ui.max_rect(), 0.0, BG);
            egui::ScrollArea::vertical().show(ui, |ui| {
                ui.vertical_centered(|ui| {
                    ui.add_space(96.0);
                    ui.label(RichText::new(APP_TITLE).font(widgets::semibold(28.0)).color(INK));
                    ui.add_space(24.0);
                    ui.label(RichText::new("이미지를 위에서 아래로 이어 붙이고, 자르고, 공백을 넣어 한 장으로 내보냅니다").color(WEAK));
                    ui.add_space(24.0);
                    widgets::card(24).show(ui, |ui| {
                        ui.set_width(432.0);
                        self.home_edit(ui);
                    });
                    ui.add_space(48.0);
                });
            });
        });
    }

    fn home_edit(&mut self, ui: &mut egui::Ui) {
        let w = (ui.available_width() - 12.0) / 2.0;
        let mut pick = None;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 12.0;
            for (i, (glyph, label, tip)) in [
                ("📄", "이미지 열기", "PNG · JPEG · BMP · TIFF · WebP · GIF, 여러 장이면 위에서 아래로 이어 붙입니다. 창에 끌어다 놓아도 됩니다."),
                ("📁", "프로젝트 열기", "저장해 둔 프로젝트 폴더를 엽니다"),
            ]
            .into_iter()
            .enumerate()
            {
                let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, 144.0), egui::Sense::click());
                let hot = resp.hovered();
                ui.painter().rect_filled(rect, 12, if hot { Color32::from_rgb(0xf5, 0xf9, 0xfd) } else { Color32::WHITE });
                ui.painter().rect_stroke(rect, 12, egui::Stroke::new(1.0, if hot { BLUE } else { widgets::LINE }), egui::StrokeKind::Inside);
                ui.painter().text(rect.center() - egui::vec2(0.0, 16.0), egui::Align2::CENTER_CENTER, glyph, widgets::regular(28.0), BLUE);
                ui.painter().text(rect.center() + egui::vec2(0.0, 24.0), egui::Align2::CENTER_CENTER, label, widgets::semibold(15.0), INK);
                if resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(tip).clicked() {
                    pick = Some(i);
                }
            }
        });
        match pick {
            Some(0) => self.pick_and_open(),
            Some(_) => self.pick_and_open_project(),
            None => {}
        }
    }

    fn editor_ui(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let Mode::Editor(ed) = &mut self.mode else { return };
        // Read before handle_keys, which consumes Tab.
        // Tab in the left width field is let through, so egui moves focus to the right one.
        let left_field = ctx.data(|d| d.get_temp::<egui::Id>(egui::Id::unique(CROP_LEFT_FIELD)));
        if ed.crop_mode && ctx.input(|i| i.key_pressed(egui::Key::Tab)) && (left_field.is_none() || ctx.memory(|m| m.focused()) != left_field) {
            self.drop_focus_until = ctx.cumulative_pass_nr() + 3;
        }
        let mut out = BarOut::default();
        match ed.handle_keys(&ctx) {
            Action::Save => out.save = true,
            Action::Export => out.export = true,
            Action::None => {}
        }

        let bar = egui::Frame::new().fill(Color32::WHITE).inner_margin(Margin::symmetric(12, 12)).stroke(egui::Stroke::new(1.0, BORDER));
        let need = self.bar_w;
        let need = egui::Panel::top("toolbar").frame(bar).show(ui, |ui| top_bar(ui, ed, &mut out, need)).inner;
        // The window may not get narrower than the toolbar's one row (plus the bar's margins).
        if (need - self.bar_w).abs() >= 1.0 {
            self.bar_w = need;
            ctx.send_viewport_cmd(egui::ViewportCommand::MinInnerSize(egui::vec2((need + 24.0).ceil().max(720.0), 480.0)));
        }

        // Bottom bar: the image's numbers on the left, the shortcut list at the right end.
        egui::Panel::bottom("status").frame(egui::Frame::new().fill(Color32::WHITE).inner_margin(Margin::symmetric(12, 4)).stroke(egui::Stroke::new(1.0, BORDER))).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 16.0;
                for p in ed.footer_parts() {
                    ui.label(RichText::new(p).size(12.0).color(TEXT));
                }
                // The selection, with a button to drop it (the crop width is in the footer already).
                if !ed.crop_mode && let Some((a, b)) = ed.selection() {
                    selection_chip(ui, ed, b - a);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if widgets::button(ui, Kind::Tool, "⌨  단축키 보기", 24.0, true).clicked() {
                        self.show_keys = !self.show_keys;
                    }
                    widgets::vsep(ui, 0.0);
                    widgets::toggle(ui, "그리드", &mut ed.show_grid, 24.0).on_hover_text("이미지 위에 격자를 그립니다");
                    widgets::toggle(ui, "선", &mut ed.show_marks, 24.0).on_hover_text("잘라낸 자리의 선을 보입니다");
                    widgets::vsep(ui, 0.0);
                    let r = ui
                        .add_sized([56.0, 24.0], egui::DragValue::new(&mut self.settings.wheel_speed).range(0.2..=10.0).speed(0.02).prefix("×").max_decimals(1))
                        .on_hover_text("마우스 휠로 스크롤하는 속도 (기본 ×1)");
                    if r.drag_stopped() || r.lost_focus() {
                        save_wheel_speed(self.settings.wheel_speed);
                    }
                    ui.label(RichText::new("휠 속도").size(12.0).color(TEXT));
                });
            });
        });

        ed.wheel_speed = self.settings.wheel_speed;
        egui::CentralPanel::no_frame().show(ui, |ui| {
            ed.show_canvas(ui, &mut self.tiles);
        });
        // In crop mode Tab switches the edge; keep egui from also moving keyboard focus into
        // the width fields (it does so a frame later), which would swallow the arrow keys.
        let pass = ctx.cumulative_pass_nr();
        if pass <= self.drop_focus_until && let Some(id) = ctx.memory(|m| m.focused()) {
            ctx.memory_mut(|m| m.surrender_focus(id));
        }

        if out.go_home {
            self.guard_discard(|app| app.mode = Mode::Home);
        }
        if out.save {
            self.save_project();
        }
        if out.export && self.job.is_none() {
            self.run_export();
        }
    }

    fn dialogs(&mut self, ctx: &egui::Context) {
        if let Some(job) = &self.job {
            let (p, text) = job.status.lock().unwrap().clone();
            egui::Modal::new(egui::Id::unique("job")).frame(widgets::dialog_frame()).show(ctx, |ui| {
                ui.set_width(352.0);
                ui.horizontal(|ui| {
                    if p <= 0.0 {
                        ui.add(egui::Spinner::new().size(20.0).color(BLUE));
                    }
                    ui.label(RichText::new(&job.title).font(widgets::semibold(16.0)).color(INK));
                    if p > 0.0 {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(RichText::new(format!("{:.0}%", p * 100.0)).font(widgets::semibold(13.0)).color(INK));
                        });
                    }
                });
                ui.add_space(4.0);
                if p > 0.0 {
                    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 8.0), egui::Sense::hover());
                    ui.painter().rect_filled(rect, 4, DIVIDER);
                    let mut done = rect;
                    done.set_width(rect.width() * p.clamp(0.0, 1.0));
                    ui.painter().rect_filled(done, 4, BLUE);
                    if !text.ends_with('%') {
                        ui.label(RichText::new(&text).color(WEAK));
                    }
                } else {
                    ui.label(RichText::new(&text).color(TEXT));
                }
                ui.add_space(16.0);
                widgets::right_buttons(ui, |ui| {
                    if widgets::button(ui, Kind::Secondary, "취소", 32.0, true).clicked() {
                        job.cancel.store(true, Ordering::Relaxed);
                    }
                });
            });
        }
        if self.confirm_discard.is_some() {
            let mut choice = None;
            egui::Modal::new(egui::Id::unique("discard")).frame(widgets::dialog_frame()).show(ctx, |ui| {
                ui.set_width(372.0);
                ui.label(RichText::new("저장하지 않은 편집이 있습니다").font(widgets::semibold(16.0)).color(INK));
                ui.add_space(8.0);
                ui.label("계속하면 저장하지 않은 편집 목록은 사라집니다. 원본 이미지는 그대로입니다.");
                ui.add_space(16.0);
                widgets::right_buttons(ui, |ui| {
                    if widgets::button(ui, Kind::Danger, "버리고 계속", 32.0, true).clicked() {
                        choice = Some(true);
                    }
                    if widgets::button(ui, Kind::Secondary, "취소", 32.0, true).clicked() {
                        choice = Some(false);
                    }
                });
            });
            if let Some(c) = choice {
                let f = self.confirm_discard.take().unwrap();
                if c {
                    if let Mode::Editor(ed) = &mut self.mode {
                        ed.dirty = false;
                    }
                    f(self);
                }
            }
        }
        if self.show_keys {
            let mut open = true;
            egui::Window::new("단축키").open(&mut open).collapsible(false).resizable(false).default_width(360.0).show(ctx, |ui| {
                egui::Grid::new("keys").num_columns(2).spacing([16.0, 6.0]).show(ui, |ui| {
                    for (k, what) in KEYS {
                        ui.label(RichText::new(*k).font(widgets::semibold(12.0)).color(INK));
                        ui.label(*what);
                        ui.end_row();
                    }
                });
            });
            self.show_keys = open;
        }
        if let Some(t) = self.toast.clone() {
            let mut close = false;
            egui::Area::new(egui::Id::unique("toast")).anchor(egui::Align2::CENTER_BOTTOM, [0.0, -48.0]).order(egui::Order::Foreground).show(ctx, |ui| {
                widgets::card(16).shadow(egui::Shadow { offset: [0, 8], blur: 24, spread: 0, color: Color32::from_black_alpha(30) }).show(ui, |ui| {
                    ui.set_width(448.0);
                    ui.horizontal_top(|ui| {
                        ui.spacing_mut().item_spacing.x = 12.0;
                        let (rect, _) = ui.allocate_exact_size(egui::vec2(20.0, 20.0), egui::Sense::hover());
                        ui.painter().circle_filled(rect.center(), 10.0, if t.error { RED } else { BLUE });
                        ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, if t.error { "!" } else { "✓" }, widgets::semibold(12.0), Color32::WHITE);
                        ui.vertical(|ui| {
                            ui.label(RichText::new(&t.title).font(widgets::semibold(13.0)).color(INK));
                            for (line, warn) in &t.lines {
                                ui.add(egui::Label::new(RichText::new(line).color(if *warn { WARN_INK } else { WEAK })).wrap());
                            }
                            ui.add_space(8.0);
                            widgets::right_buttons(ui, |ui| {
                                close = widgets::button(ui, Kind::Primary, "확인", 32.0, true).clicked();
                            });
                        });
                    });
                });
            });
            if close {
                self.toast = None;
            }
        }
    }
}

/// The shortcut list behind "단축키 보기".
const KEYS: &[(&str, &str)] = &[
    ("드래그", "지울 구간 선택"),
    ("클릭", "재생헤드 옮기기"),
    ("휠 · Ctrl+휠", "스크롤 · 확대/축소"),
    ("가운데·오른쪽 드래그", "화면 이동"),
    ("↑ ↓", "재생헤드 1px (Shift 10, Ctrl 100)"),
    ("Ctrl+클릭", "재생헤드부터 클릭한 곳까지 선택"),
    ("D", "구간 자르기"),
    ("Esc", "선택 취소"),
    ("B", "공백 넣기 (높이는 옆 칸, 색은 스포이드)"),
    ("C", "좌우 여백 자르기 (노란 선 드래그, ←→, Tab, Enter, 690 버튼)"),
    ("Ctrl+Z · Ctrl+Y", "실행 취소 · 다시 실행 (우클릭으로 기록)"),
    ("Ctrl+0 · Ctrl+1", "가로폭을 창에 맞춤 · 100%"),
    ("Ctrl+S", "저장"),
    ("Ctrl+Shift+S", "내보내기"),
];

/// The editor's top bar, always one row. `need` is the width the row took last frame: the row is
/// laid out at least that wide, and scrolls sideways if the window is narrower (the window's
/// minimum width keeps that from happening unless the screen itself is too narrow). Returns the
/// width the row needs.
fn top_bar(ui: &mut egui::Ui, ed: &mut Editor, out: &mut BarOut, need: f32) -> f32 {
    /// Least gap between the two groups.
    const MIDDLE: f32 = 16.0;
    let w = ui.available_width().max(need);
    egui::ScrollArea::horizontal()
        .id_salt("toolbar")
        .show(ui, |ui| {
            ui.allocate_ui_with_layout(egui::vec2(w, 32.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                ui.set_width(w);
                let x0 = ui.cursor().left();
                bar_left(ui, ed, out);
                let left = ui.cursor().left() - x0;
                let right = bar_right(ui, ed, out);
                left + MIDDLE + right
            })
            .inner
        })
        .inner
}

fn doc_name(ed: &Editor) -> String {
    ed.doc
        .folder
        .as_ref()
        .and_then(|f| f.file_name())
        .map(|s| s.to_string_lossy().into_owned())
        .or_else(|| ed.doc.sources.first().map(|s| s.name.clone()))
        .unwrap_or_default()
}

fn bar_left(ui: &mut egui::Ui, ed: &mut Editor, out: &mut BarOut) {
    if widgets::icon_button(ui, "←", 32.0, true).on_hover_text("처음 화면으로").clicked() {
        out.go_home = true;
    }
    ui.allocate_ui_with_layout(egui::vec2(160.0, 32.0), egui::Layout::top_down(egui::Align::Min), |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        ui.add(egui::Label::new(RichText::new(doc_name(ed)).font(widgets::semibold(14.0)).color(INK)).truncate());
        let (state, color) = if ed.dirty { ("저장 안 됨", WEAK) } else { ("저장됨", WEAK) };
        ui.label(RichText::new(state).size(12.0).color(color));
    });
    widgets::vsep(ui, 8.0);
    if ed.crop_mode {
        crop_controls(ui, ed);
        return;
    }
    history_button(ui, ed, true);
    history_button(ui, ed, false);
    ui.add_space(4.0);
    if widgets::button(ui, Kind::Tool, "좌우 여백", 32.0, true).on_hover_text("좌우 여백 자르기 (C): 양옆의 남는 부분을 잘라냅니다").clicked() {
        ed.set_crop_mode(true);
    }
    widgets::tray(ui, 252.0, |ui| {
        if widgets::button(ui, Kind::Tool, "위쪽 자르기", 28.0, true).on_hover_text("재생헤드 위쪽을 전부 잘라냅니다").clicked() {
            ed.trim_above();
        }
        if widgets::button(ui, Kind::Tool, "아래쪽 자르기", 28.0, true).on_hover_text("재생헤드 아래쪽을 전부 잘라냅니다").clicked() {
            ed.trim_below();
        }
        let has = ed.selection().is_some();
        let tip = if has { "선택 구간 자르기 (D)" } else { "먼저 지울 구간을 드래그해서 선택하세요" };
        if widgets::button_colored(ui, Kind::Tool, "구간 자르기", 28.0, has, Some(widgets::RED_DARK)).on_hover_text(tip).on_disabled_hover_text(tip).clicked() {
            ed.cut_selection();
        }
    });
    // Blank: its colour, its height, then insert, all in one group like the cuts.
    widgets::tray(ui, 272.0, |ui| {
        if eyedropper_button(ui, ed.eyedropper).on_hover_text("스포이드: 이미지에서 공백 색을 찍어 옵니다 (Esc 취소)").clicked() {
            ed.eyedropper = !ed.eyedropper;
        }
        let [r, g, b, _] = ed.blank_color.to_array();
        let (sw, resp) = ui.allocate_exact_size(egui::vec2(24.0, 28.0), egui::Sense::hover());
        let sw = egui::Rect::from_center_size(sw.center(), egui::vec2(18.0, 18.0));
        ui.painter().rect_filled(sw, 4.0, ed.blank_color);
        ui.painter().rect_stroke(sw, 4.0, egui::Stroke::new(1.0, widgets::FAINT), egui::StrokeKind::Inside);
        resp.on_hover_text(format!("공백 색 #{r:02X}{g:02X}{b:02X}"));
        blank_height(ui, ed);
        if widgets::button(ui, Kind::Tool, "공백 넣기", 28.0, true).on_hover_text("재생헤드 위치에 공백 넣기 (B)").clicked() {
            ed.insert_blank();
        }
    });
    widgets::vsep(ui, 4.0);
}

/// Blank heights offered next to the height field.
const BLANK_PRESETS: [u32; 5] = [20, 40, 80, 160, 200];

/// The blank height: typed in (digits only, applied as typed), or picked from the presets.
fn blank_height(ui: &mut egui::Ui, ed: &mut Editor) {
    let id = egui::Id::unique("blank_h");
    let mut text = ui.data_mut(|d| d.get_temp::<String>(id)).unwrap_or_else(|| ed.blank_height.to_string());
    let r = ui.add(egui::TextEdit::singleline(&mut text).desired_width(48.0).font(widgets::regular(13.0))).on_hover_text("공백 높이 (px)");
    text.retain(|c| c.is_ascii_digit());
    if r.changed()
        && let Ok(v) = text.parse::<u32>()
    {
        ed.blank_height = v.clamp(1, 100_000);
    }
    // Kept only while typing; otherwise it shows the height as it is.
    if r.has_focus() {
        ui.data_mut(|d| d.insert_temp(id, text));
    } else {
        ui.data_mut(|d| d.remove::<String>(id));
    }
    let more = widgets::button(ui, Kind::Tool, "px ▾", 28.0, true).on_hover_text("자주 쓰는 높이");
    egui::Popup::from_toggle_button_response(&more).show(|ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        for v in BLANK_PRESETS {
            let on = ed.blank_height == v;
            let b = egui::Button::new(RichText::new(format!("{v} px")).color(if on { widgets::BLUE } else { widgets::BODY })).frame_when_inactive(false).min_size(egui::vec2(96.0, 28.0));
            if ui.add(b).clicked() {
                ed.blank_height = v;
                ui.close();
            }
        }
    });
}

/// A 28 px button with an eyedropper drawn on it; blue while the eyedropper is on.
fn eyedropper_button(ui: &mut egui::Ui, on: bool) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(28.0, 28.0), egui::Sense::click());
    let fill = if on {
        widgets::BLUE_BG
    } else if resp.is_pointer_button_down_on() {
        widgets::BORDER
    } else if resp.hovered() {
        widgets::HOVER
    } else {
        Color32::TRANSPARENT
    };
    let ink = if on { widgets::BLUE } else { widgets::BODY };
    let p = ui.painter();
    p.rect_filled(rect, 4.0, fill);
    if on {
        p.rect_stroke(rect, 4.0, egui::Stroke::new(1.0, widgets::BLUE), egui::StrokeKind::Inside);
    }
    // An eyedropper on a 24-unit grid, drawn 18 px: a hollow glass tube from the tip at the
    // bottom left up to a collar, and a rubber bulb at the top right.
    let s = 18.0 / 24.0;
    let o = rect.center() - egui::vec2(12.0 * s, 12.0 * s);
    let at = |x: f32, y: f32| o + egui::vec2(x * s, y * s);
    let thin = egui::Stroke::new(1.5, ink);
    let thick = |p: &egui::Painter, a: egui::Pos2, b: egui::Pos2, w: f32| {
        // A bar with round ends.
        p.line_segment([a, b], egui::Stroke::new(w, ink));
        p.circle_filled(a, w / 2.0, ink);
        p.circle_filled(b, w / 2.0, ink);
    };
    p.add(egui::Shape::line(vec![at(12.0, 9.0), at(3.0, 18.0), at(3.0, 21.0), at(6.0, 21.0), at(15.0, 12.0)], thin));
    p.line_segment([at(2.0, 22.0), at(3.0, 21.0)], thin);
    thick(p, at(11.0, 8.0), at(16.0, 13.0), 3.0);
    thick(p, at(14.5, 9.5), at(19.0, 5.0), 5.5);
    resp
}

/// Undo or redo, with the history list on right-click (like a browser's back button).
fn history_button(ui: &mut egui::Ui, ed: &mut Editor, undo: bool) {
    let (glyph, tip, enabled) = if undo { ("↶", "실행 취소 (Ctrl+Z) · 우클릭: 기록", ed.can_undo()) } else { ("↷", "다시 실행 (Ctrl+Y) · 우클릭: 기록", ed.can_redo()) };
    let resp = widgets::icon_button(ui, glyph, 32.0, enabled).on_hover_text(tip);
    if resp.clicked() {
        if undo { ed.undo() } else { ed.redo() }
    }
    if !enabled {
        return;
    }
    let labels: Vec<String> = if undo { ed.undo_labels() } else { ed.redo_labels() }.into_iter().map(String::from).collect();
    let mut pick = None;
    resp.context_menu(|ui| {
        ui.set_width(264.0);
        ui.label(RichText::new(if undo { "되돌릴 편집" } else { "다시 할 편집" }).font(widgets::semibold(12.0)).color(WEAK));
        let item = |ui: &mut egui::Ui, text: String, now: bool| {
            let b = egui::Button::new(RichText::new(text).color(widgets::BODY)).frame_when_inactive(false).min_size(egui::vec2(264.0, 28.0));
            let b = if now { b.right_text(RichText::new("지금").size(12.0).color(WEAK)) } else { b };
            ui.add(b).clicked()
        };
        egui::ScrollArea::vertical().max_height(360.0).show(ui, |ui| {
            for (i, l) in labels.iter().enumerate() {
                if item(ui, l.clone(), undo && i == 0) {
                    pick = Some(i + 1);
                    ui.close();
                }
            }
        });
        if undo {
            ui.separator();
            if item(ui, "처음 상태로".into(), false) {
                pick = Some(labels.len());
                ui.close();
            }
        }
    });
    if let Some(n) = pick {
        if undo { ed.undo_steps(n) } else { ed.redo_steps(n) }
    }
}

/// A typed or pasted width: "1,380", " 690 px" and "690" all read as numbers (a calculator
/// copies with thousands separators).
fn parse_px(text: &str) -> Option<f64> {
    let digits: String = text.chars().filter(|c| !c.is_whitespace() && *c != ',').collect();
    digits.trim_end_matches("px").parse().ok()
}

/// Key under which the left crop width field keeps its widget id (see the Tab handling).
const CROP_LEFT_FIELD: &str = "crop_left_field";

/// Columns the 690 button cuts from each side.
const SIDE_PRESET: u32 = 690;

/// Side-crop mode: the mode chip and the two widths, in place of the edit buttons.
fn crop_controls(ui: &mut egui::Ui, ed: &mut Editor) {
    egui::Frame::new().fill(YELLOW_BG).corner_radius(6).inner_margin(Margin::symmetric(12, 7)).show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            widgets::dot(ui, YELLOW, false);
            ui.label(RichText::new("좌우 여백 자르기").font(widgets::semibold(13.0)).color(YELLOW_INK));
        });
    })
    .response
    .on_hover_text("노란 선을 끌거나 남길 폭을 드래그하세요 · ←→ 선택한 선 1px (Shift 10, Ctrl 100) · Tab 선 바꾸기 · Enter 완료");
    let full = ed.full_width();
    let (x0, x1) = ed.crop_bounds();
    ui.label("왼쪽");
    let mut left = x0;
    let r = ui.add_sized([88.0, 32.0], egui::DragValue::new(&mut left).range(0..=x1 - 1).suffix(" px").custom_parser(parse_px)).on_hover_text("왼쪽에서 자를 폭 · Tab 오른쪽 칸으로");
    ui.data_mut(|d| d.insert_temp(egui::Id::unique(CROP_LEFT_FIELD), r.id));
    if r.gained_focus() {
        ed.set_crop_focus(CropEdge::Left);
    }
    if r.changed() {
        ed.set_crop_focus(CropEdge::Left);
        ed.set_crop_gesture(left, x1);
    }
    if r.drag_stopped() || r.lost_focus() {
        ed.end_crop_gesture();
    }
    ui.label("오른쪽");
    let mut right = full - x1;
    let r = ui.add_sized([88.0, 32.0], egui::DragValue::new(&mut right).range(0..=full - x0 - 1).suffix(" px").custom_parser(parse_px)).on_hover_text("오른쪽에서 자를 폭");
    if r.gained_focus() {
        ed.set_crop_focus(CropEdge::Right);
    }
    if r.changed() {
        ed.set_crop_focus(CropEdge::Right);
        ed.set_crop_gesture(x0, full - right);
    }
    if r.drag_stopped() || r.lost_focus() {
        ed.end_crop_gesture();
    }
    // The width this user always cuts from both sides, in one click.
    let tip = format!("양옆을 {SIDE_PRESET} px씩 자릅니다");
    if widgets::button(ui, Kind::Secondary, &SIDE_PRESET.to_string(), 32.0, full > 2 * SIDE_PRESET).on_hover_text(&tip).on_disabled_hover_text("이미지 폭이 너무 좁습니다").clicked() {
        ed.set_crop(SIDE_PRESET, full - SIDE_PRESET);
    }
}

/// Right-hand side of the bar: what the edit is about now, zoom, then the file actions.
/// The right-hand group, laid out from the right edge. Returns the width its buttons take.
fn bar_right(ui: &mut egui::Ui, ed: &mut Editor, out: &mut BarOut) -> f32 {
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        if ed.crop_mode {
            if widgets::button(ui, Kind::Primary, "완료", 32.0, true).on_hover_text("완료 (Enter)").clicked() {
                ed.set_crop_mode(false);
            }
            let full = ed.full_width();
            if widgets::button(ui, Kind::Secondary, "원래 폭", 32.0, ed.doc.edl.crop_x.is_some()).on_hover_text("좌우 여백 자르기를 없앱니다").clicked() {
                ed.set_crop(0, full);
            }
        } else {
            if widgets::button(ui, Kind::Primary, "내보내기", 32.0, true).on_hover_text("내보내기 (Ctrl+Shift+S)").clicked() {
                out.export = true;
            }
            if widgets::button(ui, Kind::Secondary, "저장", 32.0, true).on_hover_text("저장 (Ctrl+S): 편집 목록만 저장하고 원본은 그대로 둡니다").clicked() {
                out.save = true;
            }
        }
        widgets::vsep(ui, 4.0);
        widgets::tray(ui, 120.0, |ui| {
            if widgets::icon_button(ui, "−", 28.0, true).on_hover_text("축소 (Ctrl+−)").clicked() {
                ed.zoom_step(false);
            }
            let mut pct = ed.zoom * 100.0;
            let r = ui.add_sized([56.0, 28.0], egui::DragValue::new(&mut pct).range(0.2..=6400.0).speed(1.0).suffix("%").max_decimals(0)).on_hover_text("배율 · Ctrl+1 = 100%");
            if r.changed() {
                ed.set_zoom(pct / 100.0, None);
            }
            if widgets::icon_button(ui, "+", 28.0, true).on_hover_text("확대 (Ctrl++)").clicked() {
                ed.zoom_step(true);
            }
        });
        ui.min_rect().width()
    })
    .inner
}

/// "154 px 선택 ×": the selection, with a button that clears it.
fn selection_chip(ui: &mut egui::Ui, ed: &mut Editor, rows: u32) {
    let mut clear = false;
    egui::Frame::new().fill(BLUE_BG).corner_radius(6).inner_margin(Margin { left: 10, right: 2, top: 2, bottom: 2 }).show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            widgets::dot(ui, BLUE, false);
            ui.label(RichText::new(format!("{} px 선택", fmt_int(rows as u64))).font(widgets::semibold(12.0)).color(BLUE_INK));
            let (rect, resp) = ui.allocate_exact_size(egui::vec2(20.0, 20.0), egui::Sense::click());
            if resp.hovered() {
                ui.painter().rect_filled(rect, 4, Color32::from_rgb(0xd6, 0xe8, 0xf7));
            }
            ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, "×", widgets::regular(16.0), BLUE_INK);
            clear = resp.on_hover_text("선택 취소 (Esc)").clicked();
        });
    });
    if clear {
        ed.in_pt = None;
        ed.out_pt = None;
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.poll_job(&ctx);
        // Files dropped on the window.
        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).filter(|p| !p.as_os_str().is_empty()).collect());
        if !dropped.is_empty() && self.job.is_none() {
            let mut dropped = dropped;
            dropped.sort();
            self.guard_discard(move |app| app.open_paths(dropped));
        }
        match self.mode {
            Mode::Home => self.home_ui(ui),
            Mode::Editor(_) => self.editor_ui(ui),
        }
        self.dialogs(&ctx);
        // Window title shows the document and unsaved state.
        let title = match &self.mode {
            Mode::Editor(ed) => format!("{}{} - {APP_TITLE}", if ed.dirty { "● " } else { "" }, doc_name(ed)),
            Mode::Home => APP_TITLE.to_string(),
        };
        if title != self.last_title {
            self.last_title = title.clone();
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::parse_px;

    #[test]
    fn pasted_widths_parse() {
        assert_eq!(parse_px("690"), Some(690.0));
        assert_eq!(parse_px("1,380"), Some(1380.0));
        assert_eq!(parse_px(" 690 px\n"), Some(690.0));
        assert_eq!(parse_px("abc"), None);
    }
}
