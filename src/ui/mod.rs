//! Desktop app: a capture stage that hands its result to the editor, and an editor that
//! also opens existing images and saved projects.

mod editor;
mod tiles;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};

use egui::{Color32, RichText};

use crate::capture::{self, CaptureOptions};
use crate::export::{self, Compression, ExportOptions, ExportReport, Format};
use crate::project::{self, Document, Source, StitchSummary};
use crate::stitch::{self, StitchParams};
use crate::store::RowSource;
use editor::{Action, CropEdge, Editor, fmt_int, mark_label};
use tiles::TileCache;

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
            let mut app = App::new();
            if !initial.is_empty() {
                app.open_paths(initial);
            }
            Ok(Box::new(app))
        }),
    )
}

/// egui's built-in fonts have no Hangul: use the system's Malgun Gothic (not bundled).
fn install_fonts(ctx: &egui::Context) {
    let windir = std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".into());
    let mut fonts = egui::FontDefinitions::default();
    // Malgun Gothic for Hangul, Segoe UI Symbol for ✂ ↶ ↷ ⚠ ▭ (system fonts, not bundled).
    for (name, file) in [("malgun", "malgun.ttf"), ("segoe-symbol", "seguisym.ttf")] {
        if let Ok(bytes) = std::fs::read(Path::new(&windir).join("Fonts").join(file)) {
            fonts.font_data.insert(name.into(), Arc::new(egui::FontData::from_owned(bytes)));
            for fam in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
                fonts.families.entry(fam).or_default().push(name.into());
            }
        }
    }
    ctx.set_fonts(fonts);
}

enum Mode {
    Home,
    Editor(Box<Editor>),
}

enum JobResult {
    Opened(Document),
    Captured(Document, Vec<String>),
    Exported(ExportReport),
    Saved(PathBuf, bool),
    Failed(String),
}

struct Job {
    title: String,
    status: Arc<Mutex<(f32, String)>>,
    cancel: Arc<AtomicBool>,
    rx: Receiver<JobResult>,
    restore_window: bool,
}

struct ExportDialog {
    format: Format,
    best: bool,
    slice_rows: u32,
}

struct Settings {
    out_dir: PathBuf,
    start_delay_ms: u32,
    scroll_to_top: bool,
}

pub struct App {
    mode: Mode,
    tiles: TileCache,
    job: Option<Job>,
    export_dlg: Option<ExportDialog>,
    settings: Settings,
    message: Option<(String, bool)>,
    confirm_discard: Option<Box<dyn FnOnce(&mut App) + Send>>,
    pending_capture: bool,
    last_title: String,
}

impl App {
    fn new() -> Self {
        let pictures = std::env::var("USERPROFILE").map(|p| PathBuf::from(p).join("Pictures")).unwrap_or_else(|_| PathBuf::from("."));
        Self {
            mode: Mode::Home,
            tiles: TileCache::default(),
            job: None,
            export_dlg: None,
            settings: Settings { out_dir: pictures.join("스크롤 캡처"), start_delay_ms: 600, scroll_to_top: true },
            message: None,
            confirm_discard: None,
            pending_capture: false,
            last_title: String::new(),
        }
    }

    fn info(&mut self, text: impl Into<String>) {
        self.message = Some((text.into(), false));
    }
    fn error(&mut self, text: impl Into<String>) {
        self.message = Some((text.into(), true));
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
                .unwrap_or_else(|_| JobResult::Failed("내부 오류가 발생했습니다".into()));
            let _ = tx.send(r);
        });
        self.job = Some(Job { title: title.into(), status, cancel, rx, restore_window });
    }

    fn open_paths(&mut self, paths: Vec<PathBuf>) {
        self.start_job("여는 중", false, move |st, _| {
            st.lock().unwrap().1 = format!("{}개 파일", paths.len());
            match Document::open(&paths) {
                Ok(d) => JobResult::Opened(d),
                Err(e) => JobResult::Failed(format!("열 수 없습니다: {e:#}")),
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
        if let Some(dir) = rfd::FileDialog::new().set_title("프로젝트 폴더 열기").set_directory(&self.settings.out_dir).pick_folder() {
            self.guard_discard(move |app| app.open_paths(vec![dir]));
        }
    }

    fn start_capture(&mut self, ctx: &egui::Context) {
        let out_dir = self.settings.out_dir.clone();
        let opts = CaptureOptions { start_delay_ms: self.settings.start_delay_ms, scroll_to_top: self.settings.scroll_to_top, ..Default::default() };
        // Get out of the way: the capture reads the screen, so our window must not cover Chrome.
        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
        self.start_job("Chrome 캡처", true, move |st, cancel| {
            std::thread::sleep(std::time::Duration::from_millis(350));
            let set = |p: f32, t: String| *st.lock().unwrap() = (p, t);
            set(0.0, "Chrome 창을 찾는 중".into());
            let target = match capture::find_browser_window() {
                Ok(t) => t,
                Err(e) => return JobResult::Failed(format!("{e:#}")),
            };
            let progress = |p: capture::Progress| match p {
                capture::Progress::Started { title, .. } => set(0.0, format!("캡처 시작: {title}")),
                capture::Progress::Frame { index } => set(0.0, format!("{}장 캡처함 (Esc로 중단)", index + 1)),
                capture::Progress::Finished { frames, .. } => set(0.5, format!("{frames}장 캡처 완료, 이어 붙이는 중")),
            };
            let result = match capture::capture_scrolling(&target, &opts, &progress, cancel) {
                Ok(r) => r,
                Err(e) => return JobResult::Failed(format!("캡처 실패: {e:#}")),
            };
            if result.frames.is_empty() {
                return JobResult::Failed("캡처된 화면이 없습니다".into());
            }
            let mut notes = Vec::new();
            if result.cancelled {
                notes.push(format!("캡처를 중간에 멈췄습니다. 받은 {}장만 이어 붙였습니다.", result.frames.len()));
            }
            if !result.unstable.is_empty() {
                notes.push(format!("{}장은 화면이 계속 움직여서 안정되기 전에 찍혔습니다.", result.unstable.len()));
            }
            set(0.6, "이어 붙이는 중".into());
            let params = StitchParams { shift_hints: result.shift_hints.clone(), ignore_right: None };
            let (store, report) = match stitch::stitch(&result.frames, &params) {
                Ok(v) => v,
                Err(e) => return JobResult::Failed(format!("이어 붙이기 실패: {e:#}")),
            };
            let weak = report.weak_seams(0.9).len();
            if weak > 0 {
                notes.push(format!("확인이 필요한 이음매가 {weak}곳 있습니다. 오른쪽 목록에서 확인하세요."));
            }
            let folder = out_dir.join(project::capture_folder_name());
            set(0.8, format!("저장 중: {}", folder.display()));
            if let Err(e) = project::save_frames(&result.frames, &result.shift_hints, &folder) {
                return JobResult::Failed(format!("원본 프레임 저장 실패: {e:#}"));
            }
            let source = Source { name: result.target.title.clone(), notes: Vec::new() };
            let mut doc = Document::new(vec![Arc::new(store)], vec![source]);
            doc.stitch = Some(StitchSummary::from_report(&report, result.frames.len()));
            if let Err(e) = doc.save_project(&folder) {
                return JobResult::Failed(format!("프로젝트 저장 실패: {e:#}"));
            }
            notes.insert(0, format!("저장 위치: {}", folder.display()));
            JobResult::Captured(doc, notes)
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
        self.start_job("프로젝트 저장", false, move |_, _| match doc.save_project(&folder) {
            Ok(()) => JobResult::Saved(folder, first),
            Err(e) => JobResult::Failed(format!("저장 실패: {e:#}")),
        });
    }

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
        let path = match dlg.format {
            Format::PngSlices => rfd::FileDialog::new().set_title("조각을 저장할 폴더 선택").set_directory(&start_dir).pick_folder().map(|p| p.join(format!("{stem}_조각"))),
            f => {
                let (label, ext) = match f {
                    Format::Png => ("PNG 이미지", "png"),
                    Format::Tiff => ("TIFF 이미지", "tif"),
                    _ => ("PDF 문서", "pdf"),
                };
                rfd::FileDialog::new().set_title("내보내기").set_directory(&start_dir).set_file_name(format!("{stem}.{ext}")).add_filter(label, &[ext]).save_file()
            }
        };
        let Some(path) = path else { return };
        let stores = ed.doc.stores.clone();
        let edl = ed.doc.edl.clone();
        let format = dlg.format;
        let opts = ExportOptions { compression: if dlg.best { Compression::Best } else { Compression::Fast }, slice_rows: dlg.slice_rows };
        self.start_job("내보내기", false, move |st, cancel| {
            let view = crate::edl::EditedView::new(&stores, &edl);
            let progress = |p: f32| *st.lock().unwrap() = (p, format!("{:.0}%", p * 100.0));
            match export::export(&view, format, &path, &opts, &progress, cancel) {
                Ok(r) => JobResult::Exported(r),
                Err(e) if cancel.load(Ordering::Relaxed) => JobResult::Failed(format!("내보내기를 취소했습니다 ({e})")),
                Err(e) => JobResult::Failed(format!("내보내기 실패: {e:#}")),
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
                    self.info(notes.join("\n"));
                }
            }
            JobResult::Captured(doc, notes) => {
                self.mode = Mode::Editor(Box::new(Editor::new(doc)));
                self.info(notes.join("\n"));
            }
            JobResult::Saved(folder, first) => {
                if let Mode::Editor(ed) = &mut self.mode {
                    ed.doc.folder = Some(folder.clone());
                    ed.dirty = false;
                }
                if first {
                    self.info(format!("저장했습니다: {}", folder.display()));
                }
            }
            JobResult::Exported(r) => {
                let mut text = match r.files.len() {
                    0 => "내보냈습니다".to_string(),
                    1 => format!("내보냈습니다: {}", r.files[0].display()),
                    n => format!("{n}개 파일로 내보냈습니다: {}", r.files[0].parent().map(|p| p.display().to_string()).unwrap_or_default()),
                };
                for w in &r.warnings {
                    text.push_str("\n⚠ ");
                    text.push_str(w);
                }
                self.info(text);
            }
            JobResult::Failed(e) => self.error(e),
        }
    }

    fn home_ui(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        egui::CentralPanel::default_margins().show(ui, |ui| {
            ui.add_space(24.0);
            ui.vertical_centered(|ui| {
                ui.heading(RichText::new(APP_TITLE).size(28.0));
                ui.label("Chrome 페이지를 스크롤하며 원본 해상도로 캡처하고, 한 장으로 이어 붙여 손실 없이 편집합니다.");
            });
            ui.add_space(24.0);
            ui.columns(2, |cols| {
                cols[0].group(|ui| {
                    ui.heading("1. 캡처");
                    ui.label("Chrome에서 캡처할 페이지를 열어 두고 시작을 누르세요. 이 창은 잠시 최소화되고, 페이지를 맨 위부터 끝까지 스크롤하며 찍습니다.");
                    ui.label(RichText::new("캡처 중에는 마우스를 움직이지 마세요. Esc를 누르면 멈춥니다.").weak());
                    ui.add_space(8.0);
                    ui.checkbox(&mut self.settings.scroll_to_top, "맨 위로 이동한 뒤 시작 (Home 키)");
                    ui.horizontal(|ui| {
                        ui.label("시작 전 대기");
                        ui.add(egui::DragValue::new(&mut self.settings.start_delay_ms).range(0..=10_000).suffix(" ms"));
                    });
                    ui.horizontal(|ui| {
                        ui.label("저장 폴더");
                        ui.label(RichText::new(self.settings.out_dir.display().to_string()).monospace());
                        if ui.button("변경…").clicked() {
                            if let Some(d) = rfd::FileDialog::new().set_directory(&self.settings.out_dir).pick_folder() {
                                self.settings.out_dir = d;
                            }
                        }
                    });
                    ui.add_space(8.0);
                    if ui.add_sized([220.0, 40.0], egui::Button::new(RichText::new("▶ Chrome 캡처 시작").size(16.0))).clicked() {
                        self.start_capture(&ctx);
                    }
                });
                cols[1].group(|ui| {
                    ui.heading("2. 편집");
                    ui.label("캡처가 끝나면 바로 편집기로 넘어옵니다. 이미 가진 이미지나 저장해 둔 프로젝트도 열 수 있습니다.");
                    ui.label(RichText::new("PNG · JPEG · BMP · TIFF · WebP · GIF. 여러 장을 고르면 위에서 아래로 이어 붙입니다. 창에 끌어다 놓아도 됩니다.").weak());
                    ui.add_space(8.0);
                    if ui.add_sized([220.0, 34.0], egui::Button::new("이미지 열기…")).clicked() {
                        self.pick_and_open();
                    }
                    if ui.add_sized([220.0, 34.0], egui::Button::new("프로젝트 폴더 열기…")).clicked() {
                        self.pick_and_open_project();
                    }
                });
            });
        });
    }

    fn editor_ui(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let Mode::Editor(ed) = &mut self.mode else { return };
        let mut request = ed.handle_keys(&ctx);
        let mut go_home = false;
        let mut open = false;
        let mut capture = false;
        let mut crop_msg: Option<(String, bool)> = None;
        let mut clear_crop = false;

        egui::Panel::top("toolbar").show(ui, |ui| {
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                if ui.button("처음").on_hover_text("처음 화면").clicked() {
                    go_home = true;
                }
                if ui.button("열기…").clicked() {
                    open = true;
                }
                if ui.button("▶ 새 캡처").clicked() {
                    capture = true;
                }
                if ui.button("저장").on_hover_text("프로젝트 저장 (Ctrl+S): 편집 목록만 저장하고 원본은 그대로 둡니다").clicked() {
                    request = Action::Save;
                }
                if ui.button("내보내기…").on_hover_text("PNG · PDF · TIFF (Ctrl+E)").clicked() {
                    request = Action::Export;
                }
                ui.separator();
                if ui.add_enabled(ed.can_undo(), egui::Button::new("↶")).on_hover_text("실행 취소 (Ctrl+Z)").clicked() {
                    ed.undo();
                }
                if ui.add_enabled(ed.can_redo(), egui::Button::new("↷")).on_hover_text("다시 실행 (Ctrl+Y)").clicked() {
                    ed.redo();
                }
                ui.separator();
                if ui.button("시작점 [I]").on_hover_text("재생헤드 위치를 자를 구간의 시작으로").clicked() {
                    ed.in_pt = Some(ed.playhead);
                }
                if ui.button("끝점 [O]").on_hover_text("재생헤드 위치를 자를 구간의 끝으로").clicked() {
                    ed.out_pt = Some(ed.playhead);
                }
                if ui.add_enabled(ed.selection().is_some(), egui::Button::new("✂ 구간 잘라내기")).on_hover_text("선택 구간을 지우고 위아래를 붙입니다 (Delete)").clicked() {
                    ed.cut_selection();
                }
                if ui.button("위쪽 전부 자르기").on_hover_text("재생헤드 위를 모두 지웁니다").clicked() {
                    ed.trim_above();
                }
                if ui.button("아래쪽 전부 자르기").on_hover_text("재생헤드 아래를 모두 지웁니다").clicked() {
                    ed.trim_below();
                }
                ui.separator();
                if ui.button("공백 넣기 [B]").on_hover_text("재생헤드 위치에 빈 영역을 끼워 넣습니다").clicked() {
                    ed.insert_blank();
                }
                ui.add(egui::DragValue::new(&mut ed.blank_height).range(1..=100_000).suffix(" px"));
                ui.color_edit_button_srgba(&mut ed.blank_color);
                ui.separator();
                let mut crop_on = ed.crop_mode;
                if ui.toggle_value(&mut crop_on, "↔ 양옆 자르기 [C]").on_hover_text("왼쪽·오른쪽 가장자리를 잘라 폭을 줄입니다").changed() {
                    ed.set_crop_mode(crop_on);
                }
                ui.separator();
                if ui.button("−").clicked() {
                    ed.zoom_step(false);
                }
                let mut pct = ed.zoom * 100.0;
                if ui.add_sized([68.0, 20.0], egui::DragValue::new(&mut pct).range(0.2..=6400.0).speed(1.0).suffix("%").max_decimals(1)).changed() {
                    ed.set_zoom(pct / 100.0, None);
                }
                if ui.button("+").clicked() {
                    ed.zoom_step(true);
                }
                if ui.button("100%").on_hover_text("원본 픽셀 1:1 (Ctrl+1)").clicked() {
                    let p = ed.playhead as f64;
                    ed.set_zoom(1.0, Some(p));
                }
                if ui.button("폭 맞춤").on_hover_text("Ctrl+0").clicked() {
                    ed.fit_width();
                }
            });
            if ed.crop_mode {
                ui.add_space(2.0);
                ui.horizontal_wrapped(|ui| {
                    let full = ed.full_width();
                    let (x0, x1) = ed.crop_bounds();
                    ui.label(RichText::new("양옆 자르기").strong());
                    ui.label("왼쪽");
                    let mut left = x0;
                    let r = ui.add(egui::DragValue::new(&mut left).range(0..=x1 - 1).suffix(" px")).on_hover_text("왼쪽에서 자를 폭");
                    if r.changed() {
                        ed.set_crop_focus(CropEdge::Left);
                        ed.set_crop_gesture(left, x1);
                    }
                    if r.drag_stopped() || r.lost_focus() {
                        ed.end_crop_gesture();
                    }
                    ui.label("오른쪽");
                    let mut right = full - x1;
                    let r = ui.add(egui::DragValue::new(&mut right).range(0..=full - x0 - 1).suffix(" px")).on_hover_text("오른쪽에서 자를 폭");
                    if r.changed() {
                        ed.set_crop_focus(CropEdge::Right);
                        ed.set_crop_gesture(x0, full - right);
                    }
                    if r.drag_stopped() || r.lost_focus() {
                        ed.end_crop_gesture();
                    }
                    ui.label(RichText::new(format!("→ 남는 폭 {} px (원래 {} px)", fmt_int((x1 - x0) as u64), fmt_int(full as u64))).weak());
                    ui.separator();
                    if ui.button("여백 자동 찾기").on_hover_text("양옆에 위아래 끝까지 같은 색인 여백이 있으면 그만큼 자릅니다").clicked() {
                        crop_msg = Some(match ed.auto_crop_margins() {
                            Some((a, b)) => (format!("여백을 잘랐습니다: 왼쪽 {} px · 오른쪽 {} px", fmt_int(a as u64), fmt_int((full - b) as u64)), false),
                            None => ("양옆에 한 가지 색으로 된 여백을 찾지 못했습니다.".to_string(), false),
                        });
                    }
                    if ui.add_enabled(ed.doc.edl.crop_x.is_some(), egui::Button::new("원래 폭")).on_hover_text("양옆 자르기를 없앱니다").clicked() {
                        ed.set_crop(0, full);
                    }
                    if ui.button("완료 [Enter]").clicked() {
                        ed.set_crop_mode(false);
                    }
                });
            }
            ui.add_space(2.0);
        });

        egui::Panel::bottom("status").show(ui, |ui| {
            ui.label(RichText::new(ed.status_text()).monospace().size(12.0));
        });

        let mut jump = None;
        let mut restore = None;
        egui::Panel::right("side").resizable(true).default_size(280.0).show(ui, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                ui.heading("편집 목록");
                let marks = ed.doc.edl.marks(&ed.doc.source_heights());
                if let Some((x0, x1)) = ed.doc.edl.crop_x {
                    let full = ed.full_width();
                    ui.horizontal(|ui| {
                        if ui.link(format!("↔ 양옆 자름  왼쪽 {} px · 오른쪽 {} px", fmt_int(x0 as u64), fmt_int(full.saturating_sub(x1) as u64))).clicked() {
                            ed.set_crop_mode(true);
                        }
                        if ui.small_button("되돌리기").clicked() {
                            clear_crop = true;
                        }
                    });
                }
                if marks.is_empty() && ed.doc.edl.crop_x.is_none() {
                    ui.label(RichText::new("아직 편집하지 않았습니다. 원본은 항상 그대로 남습니다.").weak());
                }
                for m in &marks {
                    ui.horizontal(|ui| {
                        if ui.link(mark_label(m)).clicked() {
                            jump = Some(m.at());
                        }
                        if ui.small_button("되돌리기").clicked() {
                            restore = Some(*m);
                        }
                    });
                }
                if let Some(st) = &ed.doc.stitch {
                    ui.separator();
                    ui.heading("이음매");
                    ui.label(format!("프레임 {}장 · 고정 머리글 {} px · 고정 바닥글 {} px · 오른쪽 {} px 제외", st.frames, st.top_band, st.bottom_band, st.crop_right));
                    let mut any = false;
                    for &(seam, conf) in &st.seams {
                        let amb = st.ambiguous.contains(&seam);
                        if conf >= 0.9 && !amb {
                            continue;
                        }
                        any = true;
                        let out = ed.doc.edl.output_row_of(0, seam);
                        let why = if amb { "반복 무늬라 위치가 여러 곳에 맞음" } else { "겹치는 부분이 적거나 다름" };
                        let text = format!("⚠ {}행  신뢰도 {:.2}  ({why})", out.map(|o| fmt_int(o as u64)).unwrap_or_else(|| "잘림".into()), conf);
                        if ui.link(RichText::new(text).color(Color32::from_rgb(230, 130, 0))).clicked() {
                            if let Some(o) = out {
                                jump = Some(o);
                            }
                        }
                    }
                    if !any {
                        ui.label(RichText::new("모든 이음매가 정확히 맞았습니다.").weak());
                    } else {
                        ui.label(RichText::new("이음매 근처를 확대해서 겹친 줄이 있으면 구간을 잘라내세요. 원본 프레임은 frames 폴더에 있습니다.").weak());
                    }
                }
                ui.separator();
                ui.heading("원본");
                for (i, s) in ed.doc.sources.iter().enumerate() {
                    let st = &ed.doc.stores[i];
                    ui.label(format!("{}. {}  ({} × {} px)", i + 1, s.name, fmt_int(st.width() as u64), fmt_int(st.height() as u64)));
                    for n in &s.notes {
                        ui.label(RichText::new(format!("  · {n}")).weak());
                    }
                }
                if let Some(f) = &ed.doc.folder {
                    ui.label(RichText::new(format!("프로젝트: {}", f.display())).weak());
                }
                ui.separator();
                ui.label(RichText::new("조작: 드래그 = 구간 선택 · 클릭 = 재생헤드 · 휠 = 스크롤 · Ctrl+휠 = 확대/축소 · 가운데/오른쪽 드래그 = 이동 · ↑↓ 1px, Shift 10px, Ctrl 100px · I/O = 시작점/끝점 · Delete = 잘라내기 · B = 공백 · C = 양옆 자르기 (노란 선 드래그, ←→, Tab, Enter)").weak().size(11.5));
            });
        });
        if let Some(m) = restore {
            ed.restore_mark(m);
        }
        if clear_crop {
            let full = ed.full_width();
            ed.set_crop(0, full);
        }
        if let Some(j) = jump {
            ed.jump_to(j);
        }

        egui::CentralPanel::no_frame().show(ui, |ui| {
            ed.show_canvas(ui, &mut self.tiles);
        });
        if let Some(m) = crop_msg {
            self.message = Some(m);
        }

        if open {
            self.pick_and_open();
        }
        if capture {
            self.guard_discard(|app| {
                app.pending_capture = true;
            });
        }
        if go_home {
            self.guard_discard(|app| app.mode = Mode::Home);
        }
        match request {
            Action::Save => self.save_project(),
            Action::Export => {
                if self.export_dlg.is_none() {
                    self.export_dlg = Some(ExportDialog { format: Format::Png, best: false, slice_rows: 8192 });
                }
            }
            Action::None => {}
        }
    }

    fn dialogs(&mut self, ctx: &egui::Context) {
        if let Some(job) = &self.job {
            let (p, text) = job.status.lock().unwrap().clone();
            egui::Modal::new(egui::Id::unique("job")).show(ctx, |ui| {
                ui.set_min_width(360.0);
                ui.heading(&job.title);
                ui.label(text);
                if p > 0.0 {
                    ui.add(egui::ProgressBar::new(p));
                } else {
                    ui.spinner();
                }
                if ui.button("취소").clicked() {
                    job.cancel.store(true, Ordering::Relaxed);
                }
            });
        }
        if let Some(dlg) = &mut self.export_dlg {
            let mut go = false;
            let mut close = false;
            let height = match &self.mode {
                Mode::Editor(ed) => (ed.width(), ed.height()),
                _ => (0, 0),
            };
            egui::Modal::new(egui::Id::unique("export")).show(ctx, |ui| {
                ui.set_min_width(420.0);
                ui.heading("내보내기");
                ui.label(format!("{} × {} px, 무손실", fmt_int(height.0 as u64), fmt_int(height.1 as u64)));
                ui.add_space(6.0);
                ui.radio_value(&mut dlg.format, Format::Png, "PNG 한 장");
                ui.radio_value(&mut dlg.format, Format::PngSlices, "PNG 여러 조각 (아주 긴 이미지를 보기 좋게 나눔)");
                ui.radio_value(&mut dlg.format, Format::Tiff, "TIFF (Deflate 무손실, 4 GB를 넘으면 BigTIFF)");
                ui.radio_value(&mut dlg.format, Format::Pdf, "PDF (조각마다 한 페이지, 무손실)");
                if matches!(dlg.format, Format::PngSlices | Format::Pdf) {
                    ui.horizontal(|ui| {
                        ui.label("조각 최대 높이");
                        ui.add(egui::DragValue::new(&mut dlg.slice_rows).range(256..=65_535).suffix(" px"));
                    });
                }
                if dlg.format == Format::Png && height.1 > 1_000_000 {
                    ui.colored_label(Color32::from_rgb(230, 130, 0), "높이가 100만 px를 넘으면 일부 뷰어가 이 PNG를 열지 못합니다. 조각이나 PDF도 함께 만들어 두세요.");
                } else if dlg.format == Format::Png && (height.0 as u64 * height.1 as u64) > 500_000_000 {
                    ui.colored_label(Color32::from_rgb(230, 130, 0), "5억 픽셀이 넘어서 Windows 사진 앱이나 브라우저가 못 열 수 있습니다.");
                }
                ui.checkbox(&mut dlg.best, "더 작게 압축 (느림, 화질은 같음)");
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.button("저장 위치 선택…").clicked() {
                        go = true;
                    }
                    if ui.button("닫기").clicked() {
                        close = true;
                    }
                });
            });
            if go {
                let d = self.export_dlg.take().unwrap();
                self.run_export(&d);
            } else if close {
                self.export_dlg = None;
            }
        }
        if self.confirm_discard.is_some() {
            let mut choice = None;
            egui::Modal::new(egui::Id::unique("discard")).show(ctx, |ui| {
                ui.heading("저장하지 않은 편집이 있습니다");
                ui.label("계속하면 저장하지 않은 편집 목록은 사라집니다. 원본 이미지는 그대로입니다.");
                ui.horizontal(|ui| {
                    if ui.button("버리고 계속").clicked() {
                        choice = Some(true);
                    }
                    if ui.button("취소").clicked() {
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
        if let Some((text, is_err)) = self.message.clone() {
            let mut close = false;
            egui::Window::new(if is_err { "문제가 생겼습니다" } else { "알림" })
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_BOTTOM, [0.0, -40.0])
                .show(ctx, |ui| {
                    ui.set_max_width(560.0);
                    if is_err {
                        ui.colored_label(Color32::from_rgb(220, 60, 60), &text);
                    } else {
                        ui.label(&text);
                    }
                    if ui.button("확인").clicked() {
                        close = true;
                    }
                });
            if close {
                self.message = None;
            }
        }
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
            Mode::Editor(ed) => {
                let name = ed.doc.folder.as_ref().and_then(|f| f.file_name()).map(|s| s.to_string_lossy().into_owned())
                    .or_else(|| ed.doc.sources.first().map(|s| s.name.clone())).unwrap_or_default();
                format!("{}{} - {APP_TITLE}", if ed.dirty { "● " } else { "" }, name)
            }
            Mode::Home => APP_TITLE.to_string(),
        };
        if title != self.last_title {
            self.last_title = title.clone();
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title));
        }
    }
}
