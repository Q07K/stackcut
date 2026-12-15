//! Desktop app: a capture stage that hands its result to the editor, and an editor that
//! also opens existing images and saved projects.

mod editor;
mod tiles;
mod widgets;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};

use egui::{Color32, Margin, RichText};

use crate::capture::{self, CaptureOptions};
use crate::export::{self, Compression, ExportOptions, ExportReport, Format};
use crate::project::{self, Document, Source};
use crate::store::RowSource;
use editor::{Action, CropEdge, Editor, fmt_int};
use tiles::TileCache;
use widgets::{BG, BLUE, BLUE_BG, BLUE_INK, BORDER, DIVIDER, INK, Kind, RED, TEXT, WARN_INK, WEAK, YELLOW, YELLOW_BG, YELLOW_INK};

pub const APP_TITLE: &str = "스크롤 캡처";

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

#[derive(Clone, Copy, PartialEq, Eq)]
enum HomeTab {
    Capture,
    Edit,
}

enum JobResult {
    Opened(Document),
    Captured(Document, PathBuf, Vec<String>),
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
    restore_window: bool,
}

struct ExportDialog {
    best: bool,
}

struct Settings {
    out_dir: PathBuf,
    start_delay_ms: u32,
    scroll_to_top: bool,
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
    home_tab: HomeTab,
    tiles: TileCache,
    job: Option<Job>,
    export_dlg: Option<ExportDialog>,
    settings: Settings,
    toast: Option<Toast>,
    confirm_discard: Option<Box<dyn FnOnce(&mut App) + Send>>,
    pending_capture: bool,
    show_keys: bool,
    /// Keyboard focus is dropped until this pass (see the crop-mode Tab handling).
    drop_focus_until: u64,
    last_title: String,
}

/// What the editor's top bar asked for this frame.
#[derive(Default)]
struct BarOut {
    go_home: bool,
    capture: bool,
    save: bool,
    export: bool,
    crop_msg: Option<Toast>,
}

impl App {
    fn new() -> Self {
        let pictures = std::env::var("USERPROFILE").map(|p| PathBuf::from(p).join("Pictures")).unwrap_or_else(|_| PathBuf::from("."));
        Self {
            mode: Mode::Home,
            home_tab: HomeTab::Capture,
            tiles: TileCache::default(),
            job: None,
            export_dlg: None,
            settings: Settings { out_dir: pictures.join("스크롤 캡처"), start_delay_ms: 600, scroll_to_top: true },
            toast: None,
            confirm_discard: None,
            pending_capture: false,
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

    fn start_job(&mut self, title: &str, restore_window: bool, work: impl FnOnce(&Mutex<(f32, String)>, &AtomicBool) -> JobResult + Send + 'static) {
        let (tx, rx) = channel();
        let status = Arc::new(Mutex::new((0.0, String::new())));
        let cancel = Arc::new(AtomicBool::new(false));
        let (s2, c2) = (status.clone(), cancel.clone());
        std::thread::spawn(move || {
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| work(&s2, &c2)))
                .unwrap_or_else(|_| JobResult::Failed("내부 오류가 발생했습니다".into(), String::new()));
            let _ = tx.send(r);
        });
        self.job = Some(Job { title: title.into(), status, cancel, rx, restore_window });
    }

    fn open_paths(&mut self, paths: Vec<PathBuf>) {
        self.start_job("여는 중", false, move |st, _| {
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

    fn start_capture(&mut self, ctx: &egui::Context) {
        let out_dir = self.settings.out_dir.clone();
        let opts = CaptureOptions { start_delay_ms: self.settings.start_delay_ms, scroll_to_top: self.settings.scroll_to_top, ..Default::default() };
        // Get out of the way: the capture reads the screen, so our window must not cover Chrome.
        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
        self.start_job("캡처 중", true, move |st, cancel| {
            std::thread::sleep(std::time::Duration::from_millis(350));
            let set = |p: f32, t: String| *st.lock().unwrap() = (p, t);
            set(0.0, "Chrome 창을 찾는 중".into());
            let target = match capture::find_browser_window() {
                Ok(t) => t,
                Err(e) => return JobResult::Failed("Chrome 창을 찾지 못했습니다".into(), format!("{e:#}")),
            };
            let progress = |p: capture::Progress| match p {
                capture::Progress::Started { title, .. } => set(0.0, format!("캡처 시작: {title}")),
                capture::Progress::Frame { index } => set(0.0, format!("{}장 캡처함 · Esc로 중단", index + 1)),
                capture::Progress::Finished { frames, .. } => set(0.5, format!("{frames}장 캡처 완료, 이어 붙이는 중")),
            };
            let result = match capture::capture_scrolling(&target, &opts, &progress, cancel) {
                Ok(r) => r,
                Err(e) => return JobResult::Failed("캡처하지 못했습니다".into(), format!("{e:#}")),
            };
            let frames = result.joiner.frames();
            if frames == 0 {
                return JobResult::Failed("캡처된 화면이 없습니다".into(), String::new());
            }
            let mut notes = Vec::new();
            if result.cancelled {
                notes.push(format!("캡처를 중간에 멈췄습니다. 받은 {frames}장만 이어 붙였습니다."));
            }
            if result.too_tall {
                notes.push("페이지가 너무 길어서 1,000,000 px에서 멈췄습니다.".into());
            }
            set(0.6, "이어 붙이는 중".into());
            let (store, _) = match result.joiner.finish() {
                Ok(v) => v,
                Err(e) => return JobResult::Failed("이어 붙이지 못했습니다".into(), format!("{e:#}")),
            };
            let folder = out_dir.join(project::capture_folder_name());
            set(0.8, format!("저장 중: {}", folder.display()));
            let source = Source { name: result.target.title.clone(), notes: Vec::new() };
            let mut doc = Document::new(vec![Arc::new(store)], vec![source]);
            if let Err(e) = doc.save_project(&folder) {
                return JobResult::Failed("프로젝트를 저장하지 못했습니다".into(), format!("{e:#}"));
            }
            JobResult::Captured(doc, folder, notes)
        });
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
        self.start_job("저장 중", false, move |_, _| match doc.save_project(&folder) {
            Ok(()) => JobResult::Saved(folder, first),
            Err(e) => JobResult::Failed("저장하지 못했습니다".into(), format!("{e:#}")),
        });
    }

    /// Exports one lossless PNG.
    fn run_export(&mut self, dlg: &ExportDialog) {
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
        let best = dlg.best;
        let opts = ExportOptions { compression: if best { Compression::Best } else { Compression::Fast }, ..Default::default() };
        self.start_job("내보내는 중", false, move |st, cancel| {
            let view = crate::edl::EditedView::new(&stores, &edl);
            // The smallest PNG is compressed in one go after 20%, with no progress inside.
            let progress = |p: f32| {
                let text = if best && (0.2..0.95).contains(&p) { "압축하는 중 · 긴 이미지는 몇 분 걸립니다".to_string() } else { format!("{:.0}%", p * 100.0) };
                *st.lock().unwrap() = (p, text);
            };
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
        if job.restore_window {
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        }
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
            JobResult::Captured(doc, folder, notes) => {
                self.mode = Mode::Editor(Box::new(Editor::new(doc)));
                let mut t = Toast::info("캡처를 저장했습니다").line(folder.display().to_string());
                for n in notes {
                    t = t.warn(n);
                }
                self.toast = Some(t);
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
        let ctx = ui.ctx().clone();
        egui::CentralPanel::no_frame().show(ui, |ui| {
            ui.painter().rect_filled(ui.max_rect(), 0.0, BG);
            egui::ScrollArea::vertical().show(ui, |ui| {
                ui.vertical_centered(|ui| {
                    ui.add_space(96.0);
                    ui.label(RichText::new(APP_TITLE).font(widgets::semibold(28.0)).color(INK));
                    ui.add_space(24.0);
                    self.home_tabs(ui);
                    ui.add_space(24.0);
                    widgets::card(24).show(ui, |ui| {
                        ui.set_width(432.0);
                        match self.home_tab {
                            HomeTab::Capture => self.home_capture(ui, &ctx),
                            HomeTab::Edit => self.home_edit(ui),
                        }
                    });
                    ui.add_space(48.0);
                });
            });
        });
    }

    /// 캡처 | 편집: the person mostly captures, so capture comes first and is the default.
    fn home_tabs(&mut self, ui: &mut egui::Ui) {
        let w = 2.0 * 96.0 + 2.0 + 8.0;
        ui.allocate_ui(egui::vec2(w, 40.0), |ui| {
            egui::Frame::new().fill(BORDER).corner_radius(8).inner_margin(Margin::same(4)).show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    for (tab, label) in [(HomeTab::Capture, "캡처"), (HomeTab::Edit, "편집")] {
                        let on = self.home_tab == tab;
                        let (rect, resp) = ui.allocate_exact_size(egui::vec2(96.0, 32.0), egui::Sense::click());
                        if on {
                            ui.painter().rect_filled(rect.translate(egui::vec2(0.0, 1.0)), 6, Color32::from_black_alpha(16));
                            ui.painter().rect_filled(rect, 6, Color32::WHITE);
                        } else if resp.hovered() {
                            ui.painter().rect_filled(rect, 6, Color32::from_white_alpha(90));
                        }
                        let font = if on { widgets::semibold(14.0) } else { widgets::regular(14.0) };
                        ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, label, font, if on { INK } else { TEXT });
                        if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                            self.home_tab = tab;
                        }
                    }
                });
            });
        });
    }

    fn home_capture(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 48.0), egui::Sense::click());
        let fill = if resp.hovered() { widgets::BLUE_DARK } else { BLUE };
        ui.painter().rect_filled(rect, 8, fill);
        ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, "▶  캡처 시작", widgets::semibold(16.0), Color32::WHITE);
        if resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text("Chrome 창을 맨 위부터 끝까지 스크롤하며 찍습니다. Esc로 멈춥니다.").clicked() {
            self.start_capture(ctx);
        }
        ui.add_space(20.0);
        let row = |ui: &mut egui::Ui, add: &mut dyn FnMut(&mut egui::Ui)| {
            let top = ui.cursor().top();
            ui.painter().hline(ui.max_rect().x_range(), top, egui::Stroke::new(1.0, DIVIDER));
            ui.allocate_ui_with_layout(egui::vec2(ui.available_width(), 48.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                ui.set_min_height(48.0);
                add(ui);
            });
        };
        row(ui, &mut |ui| {
            ui.label(RichText::new("맨 위에서 시작").color(INK));
            ui.label(RichText::new("· Home 키").color(WEAK));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                widgets::switch(ui, &mut self.settings.scroll_to_top).on_hover_text("캡처 전에 Home 키로 페이지 맨 위로 이동합니다");
            });
        });
        row(ui, &mut |ui| {
            ui.label(RichText::new("시작 전 대기").color(INK));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let delay = &mut self.settings.start_delay_ms;
                widgets::tray(ui, 128.0, |ui| {
                    if widgets::icon_button(ui, "−", 28.0, *delay > 0).clicked() {
                        *delay = delay.saturating_sub(100);
                    }
                    ui.add_sized([64.0, 28.0], egui::DragValue::new(delay).range(0..=10_000).speed(10.0).suffix(" ms"));
                    if widgets::icon_button(ui, "+", 28.0, *delay < 10_000).clicked() {
                        *delay = (*delay + 100).min(10_000);
                    }
                });
            });
        });
        let mut change = false;
        row(ui, &mut |ui| {
            ui.label(RichText::new("저장 폴더").color(INK));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                change = widgets::button(ui, Kind::Ghost, "변경", 28.0, true).clicked();
                let full = self.settings.out_dir.display().to_string();
                ui.add(egui::Label::new(RichText::new(short_path(&self.settings.out_dir)).color(TEXT)).truncate()).on_hover_text(full);
                ui.label(RichText::new("📁").color(WEAK));
            });
        });
        if change && let Some(d) = rfd::FileDialog::new().set_directory(&self.settings.out_dir).pick_folder() {
            self.settings.out_dir = d;
        }
    }

    fn home_edit(&mut self, ui: &mut egui::Ui) {
        let w = (ui.available_width() - 12.0) / 2.0;
        let mut pick = None;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 12.0;
            for (i, (glyph, label, tip)) in [
                ("📄", "파일 열기", "PNG · JPEG · BMP · TIFF · WebP · GIF, 여러 장이면 위에서 아래로 이어 붙입니다. 창에 끌어다 놓아도 됩니다."),
                ("📁", "폴더 열기", "저장해 둔 캡처 프로젝트 폴더를 엽니다"),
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
        if ed.crop_mode && ctx.input(|i| i.key_pressed(egui::Key::Tab)) {
            self.drop_focus_until = ctx.cumulative_pass_nr() + 3;
        }
        let mut out = BarOut::default();
        match ed.handle_keys(&ctx) {
            Action::Save => out.save = true,
            Action::Export => out.export = true,
            Action::None => {}
        }

        let bar = egui::Frame::new().fill(Color32::WHITE).inner_margin(Margin::symmetric(12, 12)).stroke(egui::Stroke::new(1.0, BORDER));
        egui::Panel::top("toolbar").frame(bar).show(ui, |ui| top_bar(ui, ed, &mut out));

        egui::Panel::bottom("status").frame(egui::Frame::new().fill(Color32::WHITE).inner_margin(Margin::symmetric(12, 6)).stroke(egui::Stroke::new(1.0, BORDER))).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 16.0;
                for p in ed.footer_parts() {
                    ui.label(RichText::new(p).size(12.0).color(TEXT));
                }
            });
        });

        let side = egui::Frame::new().fill(Color32::WHITE).inner_margin(Margin::symmetric(12, 16)).stroke(egui::Stroke::new(1.0, BORDER));
        egui::Panel::right("side").frame(side).resizable(false).exact_size(280.0).show(ui, |ui| {
            ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
                if widgets::button(ui, Kind::Tool, "⌨  단축키 보기", 32.0, true).clicked() {
                    self.show_keys = !self.show_keys;
                }
                ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| side_panel(ui, ed));
                });
            });
        });

        egui::CentralPanel::no_frame().show(ui, |ui| {
            ed.show_canvas(ui, &mut self.tiles);
        });
        // In crop mode Tab switches the edge; keep egui from also moving keyboard focus into
        // the width fields (it does so a frame later), which would swallow the arrow keys.
        let pass = ctx.cumulative_pass_nr();
        if pass <= self.drop_focus_until && let Some(id) = ctx.memory(|m| m.focused()) {
            ctx.memory_mut(|m| m.surrender_focus(id));
        }

        if let Some(t) = out.crop_msg.take() {
            self.toast = Some(t);
        }
        if out.capture {
            self.guard_discard(|app| {
                app.pending_capture = true;
            });
        }
        if out.go_home {
            self.guard_discard(|app| app.mode = Mode::Home);
        }
        if out.save {
            self.save_project();
        }
        if out.export && self.export_dlg.is_none() {
            self.export_dlg = Some(ExportDialog { best: true });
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
        if let Some(dlg) = &mut self.export_dlg {
            let mut go = false;
            let mut close = false;
            let (w, h) = match &self.mode {
                Mode::Editor(ed) => (ed.width(), ed.height()),
                _ => (0, 0),
            };
            let resp = egui::Modal::new(egui::Id::unique("export")).frame(widgets::dialog_frame()).show(ctx, |ui| {
                ui.set_width(392.0);
                ui.label(RichText::new("내보내기").font(widgets::semibold(16.0)).color(INK));
                ui.add_space(8.0);
                egui::Frame::new().fill(BG).corner_radius(8).inner_margin(Margin::same(12)).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        let (rect, _) = ui.allocate_exact_size(egui::vec2(40.0, 40.0), egui::Sense::hover());
                        ui.painter().rect_filled(rect, 8, BLUE_BG);
                        ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, "PNG", widgets::semibold(11.0), BLUE);
                        ui.vertical(|ui| {
                            ui.label(RichText::new("PNG 한 장 · 무손실").font(widgets::semibold(13.0)).color(INK));
                            ui.label(RichText::new(format!("{} × {} px", fmt_int(w as u64), fmt_int(h as u64))).color(WEAK));
                        });
                    });
                });
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.checkbox(&mut dlg.best, RichText::new("용량 최소로").color(widgets::BODY));
                    ui.label(RichText::new("· 화질 그대로, 약 15% 작음 · 긴 이미지는 몇 분 걸림").color(WEAK));
                });
                if h > export::png::LIBPNG_DEFAULT_MAX_ROWS {
                    ui.label(RichText::new("높이가 100만 px를 넘으면 일부 뷰어가 이 PNG를 열지 못합니다. 아래쪽을 잘라 두 번에 나눠 내보내는 방법도 있습니다.").color(WARN_INK));
                } else if w as u64 * h as u64 > 500_000_000 {
                    ui.label(RichText::new("5억 픽셀이 넘어서 Windows 사진 앱이나 브라우저가 못 열 수 있습니다.").color(WARN_INK));
                }
                ui.add_space(16.0);
                widgets::right_buttons(ui, |ui| {
                    go = widgets::button(ui, Kind::Primary, "저장 위치 선택…", 32.0, true).clicked();
                    close = widgets::button(ui, Kind::Secondary, "닫기", 32.0, true).clicked();
                });
            });
            if go {
                let d = self.export_dlg.take().unwrap();
                self.run_export(&d);
            } else if close || resp.should_close() {
                self.export_dlg = None;
            }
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
    ("Delete", "구간 자르기"),
    ("Esc", "선택 취소"),
    ("B", "공백 넣기 (옆 버튼에서 높이·색)"),
    ("C", "좌우 여백 자르기 (노란 선 드래그, ←→, Tab, Enter)"),
    ("Ctrl+Z · Ctrl+Y", "실행 취소 · 다시 실행 (우클릭으로 기록)"),
    ("Ctrl+0 · Ctrl+1", "가로폭을 창에 맞춤 · 100%"),
    ("Ctrl+S", "저장"),
    ("Ctrl+Shift+S", "내보내기"),
];

/// The editor's top bar. Wraps the right-hand group onto a second row when the window is narrow.
fn top_bar(ui: &mut egui::Ui, ed: &mut Editor, out: &mut BarOut) {
    const RIGHT_W: f32 = 480.0;
    let mut wrap = false;
    ui.horizontal(|ui| {
        bar_left(ui, ed, out);
        wrap = ui.available_width() < RIGHT_W + 140.0;
        if !wrap {
            bar_right(ui, ed, out);
        }
    });
    if wrap {
        ui.add_space(8.0);
        ui.horizontal(|ui| bar_right(ui, ed, out));
    }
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
    widgets::tray(ui, 252.0, |ui| {
        if widgets::button(ui, Kind::Tool, "위쪽 자르기", 28.0, true).on_hover_text("재생헤드 위쪽을 전부 잘라냅니다").clicked() {
            ed.trim_above();
        }
        if widgets::button(ui, Kind::Tool, "아래쪽 자르기", 28.0, true).on_hover_text("재생헤드 아래쪽을 전부 잘라냅니다").clicked() {
            ed.trim_below();
        }
        let has = ed.selection().is_some();
        let tip = if has { "선택 구간 자르기 (Delete)" } else { "먼저 지울 구간을 드래그해서 선택하세요" };
        if widgets::button_colored(ui, Kind::Tool, "구간 자르기", 28.0, has, Some(widgets::RED_DARK)).on_hover_text(tip).on_disabled_hover_text(tip).clicked() {
            ed.cut_selection();
        }
    });
    let blank = widgets::button(ui, Kind::Tool, "공백 넣기", 32.0, true).on_hover_text(format!("재생헤드 위치에 {} px 빈 영역 (B)", fmt_int(ed.blank_height as u64)));
    if blank.clicked() {
        ed.insert_blank();
    }
    blank_settings(ui, ed);
    if widgets::button(ui, Kind::Tool, "좌우 여백", 32.0, true).on_hover_text("좌우 여백 자르기 (C): 양옆의 남는 부분을 잘라냅니다").clicked() {
        ed.set_crop_mode(true);
    }
    widgets::vsep(ui, 4.0);
}

/// Colours offered for a blank, before the full picker.
const BLANK_PALETTE: [Color32; 12] = [
    Color32::WHITE,
    Color32::from_rgb(0xf4, 0xf5, 0xf7),
    Color32::from_rgb(0xd9, 0xdc, 0xe1),
    Color32::from_rgb(0x9a, 0x9f, 0xa8),
    Color32::from_rgb(0x4b, 0x50, 0x58),
    Color32::BLACK,
    Color32::from_rgb(0xff, 0xf3, 0xd6),
    Color32::from_rgb(0xfd, 0xe2, 0xe4),
    Color32::from_rgb(0xe3, 0xf2, 0xe1),
    Color32::from_rgb(0xdf, 0xec, 0xfb),
    Color32::from_rgb(0xec, 0xe4, 0xf8),
    Color32::from_rgb(0x1f, 0x2a, 0x44),
];

/// The blank's height and colour: a button showing both, opening a panel to set them.
fn blank_settings(ui: &mut egui::Ui, ed: &mut Editor) {
    let label = format!("{} px", fmt_int(ed.blank_height as u64));
    let galley = ui.painter().layout_no_wrap(label.clone(), widgets::regular(13.0), widgets::BODY);
    let size = egui::vec2(12.0 + 16.0 + 8.0 + galley.size().x + 8.0 + 12.0, 32.0);
    let (rect, resp) = ui.allocate_exact_size(size, egui::Sense::click());
    let fill = if resp.is_pointer_button_down_on() { widgets::BORDER } else if resp.hovered() { widgets::HOVER } else { Color32::TRANSPARENT };
    let p = ui.painter();
    p.rect_filled(rect, 6.0, fill);
    let sw = egui::Rect::from_center_size(egui::pos2(rect.left() + 12.0 + 8.0, rect.center().y), egui::vec2(16.0, 16.0));
    p.rect_filled(sw, 4.0, ed.blank_color);
    p.rect_stroke(sw, 4.0, egui::Stroke::new(1.0, widgets::LINE), egui::StrokeKind::Inside);
    p.galley(egui::pos2(sw.right() + 8.0, rect.center().y - galley.size().y / 2.0), galley, widgets::BODY);
    p.text(egui::pos2(rect.right() - 12.0, rect.center().y), egui::Align2::RIGHT_CENTER, "▾", widgets::regular(10.0), WEAK);
    let resp = resp.on_hover_text("공백 높이와 색 설정");

    egui::Popup::from_toggle_button_response(&resp).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
        ui.set_width(232.0);
        ui.spacing_mut().item_spacing = egui::vec2(8.0, 8.0);
        ui.label(RichText::new("공백 높이").font(widgets::semibold(12.0)).color(WEAK));
        ui.horizontal(|ui| {
            // Typed by hand: digits only, applied as they are typed.
            let id = egui::Id::unique("blank_h");
            let mut text = ui.data_mut(|d| d.get_temp::<String>(id)).unwrap_or_else(|| ed.blank_height.to_string());
            let r = ui.add(egui::TextEdit::singleline(&mut text).desired_width(96.0));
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
            ui.label("px");
        });
        ui.horizontal(|ui| {
            for v in [20u32, 40, 80, 160] {
                if widgets::button(ui, Kind::Secondary, &v.to_string(), 28.0, true).clicked() {
                    ed.blank_height = v;
                }
            }
        });
        ui.separator();
        ui.horizontal(|ui| {
            ui.label(RichText::new("색").font(widgets::semibold(12.0)).color(WEAK));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if widgets::button(ui, Kind::Secondary, "스포이드", 28.0, true).on_hover_text("이미지에서 색을 찍어 가져옵니다 (Esc 취소)").clicked() {
                    ed.eyedropper = true;
                    ui.close();
                }
            });
        });
        egui::Grid::new("blank_palette").spacing(egui::vec2(8.0, 8.0)).show(ui, |ui| {
            for (i, &c) in BLANK_PALETTE.iter().enumerate() {
                let (r, resp) = ui.allocate_exact_size(egui::vec2(28.0, 28.0), egui::Sense::click());
                let chosen = ed.blank_color == c;
                ui.painter().rect_filled(r, 6.0, c);
                let stroke = if chosen { egui::Stroke::new(2.0, widgets::BLUE) } else { egui::Stroke::new(1.0, widgets::LINE) };
                ui.painter().rect_stroke(r, 6.0, stroke, egui::StrokeKind::Inside);
                if resp.clicked() {
                    ed.blank_color = c;
                }
                if i % 6 == 5 {
                    ui.end_row();
                }
            }
        });
        egui::color_picker::color_picker_color32(ui, &mut ed.blank_color, egui::color_picker::Alpha::Opaque);
        ui.horizontal(|ui| {
            ui.label("HEX");
            let [r, g, b, _] = ed.blank_color.to_array();
            let id = egui::Id::unique("blank_hex");
            let mut text = ui.data_mut(|d| d.get_temp::<String>(id)).unwrap_or_else(|| format!("#{r:02X}{g:02X}{b:02X}"));
            let resp = ui.add(egui::TextEdit::singleline(&mut text).desired_width(96.0));
            if resp.changed() {
                let hex = text.trim().trim_start_matches('#');
                if hex.len() == 6
                    && let Ok(v) = u32::from_str_radix(hex, 16)
                {
                    ed.blank_color = Color32::from_rgb((v >> 16) as u8, (v >> 8) as u8, v as u8);
                }
            }
            if resp.has_focus() {
                ui.data_mut(|d| d.insert_temp(id, text));
            } else {
                ui.data_mut(|d| d.remove::<String>(id));
            }
        });
        // Blanks already in the image take the colour in one go.
        let (n, same) = ed.blanks_in_color();
        if n > 0 {
            ui.separator();
            let tip = if same == n { "넣은 공백이 모두 이 색입니다".to_string() } else { format!("넣은 공백 {n}개를 모두 이 색으로 바꿉니다 (실행 취소 가능)") };
            if widgets::button(ui, Kind::Secondary, &format!("넣은 공백 {n}개 모두 이 색으로"), 32.0, same < n).on_hover_text(&tip).on_disabled_hover_text(&tip).clicked() {
                ed.recolor_blanks();
            }
        }
    });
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
    let r = ui.add_sized([88.0, 32.0], egui::DragValue::new(&mut left).range(0..=x1 - 1).suffix(" px")).on_hover_text("왼쪽에서 자를 폭");
    if r.changed() {
        ed.set_crop_focus(CropEdge::Left);
        ed.set_crop_gesture(left, x1);
    }
    if r.drag_stopped() || r.lost_focus() {
        ed.end_crop_gesture();
    }
    ui.label("오른쪽");
    let mut right = full - x1;
    let r = ui.add_sized([88.0, 32.0], egui::DragValue::new(&mut right).range(0..=full - x0 - 1).suffix(" px")).on_hover_text("오른쪽에서 자를 폭");
    if r.changed() {
        ed.set_crop_focus(CropEdge::Right);
        ed.set_crop_gesture(x0, full - right);
    }
    if r.drag_stopped() || r.lost_focus() {
        ed.end_crop_gesture();
    }
}

/// Right-hand side of the bar: what the edit is about now, zoom, then the file actions.
fn bar_right(ui: &mut egui::Ui, ed: &mut Editor, out: &mut BarOut) {
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        if ed.crop_mode {
            if widgets::button(ui, Kind::Primary, "완료", 32.0, true).on_hover_text("완료 (Enter)").clicked() {
                ed.set_crop_mode(false);
            }
            let full = ed.full_width();
            if widgets::button(ui, Kind::Secondary, "원래 폭", 32.0, ed.doc.edl.crop_x.is_some()).on_hover_text("좌우 여백 자르기를 없앱니다").clicked() {
                ed.set_crop(0, full);
            }
            if widgets::button(ui, Kind::Tool, "여백 자동 찾기", 32.0, true).on_hover_text("양옆에 위아래 끝까지 같은 색인 여백이 있으면 그만큼 자릅니다").clicked() {
                out.crop_msg = Some(match ed.auto_crop_margins() {
                    Some((a, b)) => Toast::info("여백을 잘랐습니다").line(format!("왼쪽 {} px · 오른쪽 {} px", fmt_int(a as u64), fmt_int((full - b) as u64))),
                    None => Toast::info("양옆에 한 가지 색으로 된 여백을 찾지 못했습니다"),
                });
            }
        } else {
            if widgets::button(ui, Kind::Primary, "내보내기", 32.0, true).on_hover_text("내보내기 (Ctrl+Shift+S)").clicked() {
                out.export = true;
            }
            if widgets::button(ui, Kind::Secondary, "저장", 32.0, true).on_hover_text("저장 (Ctrl+S): 편집 목록만 저장하고 원본은 그대로 둡니다").clicked() {
                out.save = true;
            }
            if widgets::button(ui, Kind::Secondary, "새 캡처", 32.0, true).clicked() {
                out.capture = true;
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
        // Whatever is left in the middle shows the state of the current edit.
        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
            ui.add_space(4.0);
            if ed.crop_mode {
                let (x0, x1) = ed.crop_bounds();
                ui.add(egui::Label::new(RichText::new(format!("→ 남는 폭 {} px", fmt_int((x1 - x0) as u64))).color(WEAK)).truncate())
                    .on_hover_text(format!("원래 {} px", fmt_int(ed.full_width() as u64)));
            } else if let Some((a, b)) = ed.selection() {
                selection_chip(ui, ed, b - a);
            }
        });
    });
}

/// "154 px 선택 ×": the selection, with a button that clears it.
fn selection_chip(ui: &mut egui::Ui, ed: &mut Editor, rows: u32) {
    let mut clear = false;
    egui::Frame::new().fill(BLUE_BG).corner_radius(6).inner_margin(Margin { left: 12, right: 4, top: 4, bottom: 4 }).show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            widgets::dot(ui, BLUE, false);
            ui.label(RichText::new(format!("{} px 선택", fmt_int(rows as u64))).font(widgets::semibold(13.0)).color(BLUE_INK));
            let (rect, resp) = ui.allocate_exact_size(egui::vec2(24.0, 24.0), egui::Sense::click());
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

/// Where the image came from.
fn side_panel(ui: &mut egui::Ui, ed: &Editor) {
    ui.spacing_mut().item_spacing.y = 4.0;
    widgets::section_title(ui, "원본");
    for (i, s) in ed.doc.sources.iter().enumerate() {
        let st = &ed.doc.stores[i];
        widgets::list_row(ui, false, |ui| {
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                ui.add(egui::Label::new(RichText::new(&s.name).color(INK)).truncate());
                let info = format!("{} × {} px", fmt_int(st.width() as u64), fmt_int(st.height() as u64));
                ui.label(RichText::new(info).color(WEAK));
                for n in &s.notes {
                    ui.add(egui::Label::new(RichText::new(n).color(WARN_INK)).wrap());
                }
            });
        });
    }
    if let Some(f) = &ed.doc.folder {
        widgets::list_row(ui, false, |ui| {
            ui.add(egui::Label::new(RichText::new(f.display().to_string()).size(12.0).color(WEAK)).wrap());
        });
    }
}

/// The last two parts of a path ("Pictures\스크롤 캡처").
fn short_path(p: &Path) -> String {
    let parts: Vec<_> = p.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
    match parts.len() {
        0 => String::new(),
        1 => parts[0].clone(),
        n => format!("{}\\{}", parts[n - 2], parts[n - 1]),
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.poll_job(&ctx);
        if self.pending_capture && self.job.is_none() {
            self.pending_capture = false;
            self.start_capture(&ctx);
        }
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
