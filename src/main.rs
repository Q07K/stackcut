// Release builds are GUI apps (no console window); CLI commands attach to the parent console.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use anyhow::{Context, Result, bail};
use scrollcap::export::{self, Compression, ExportOptions, Format};
use scrollcap::project::{self, Document, Source, StitchSummary};
use scrollcap::stitch::{self, StitchParams};

const HELP: &str = "\
스크롤 캡처 (scrollcap)

사용법:
  scrollcap [파일 또는 프로젝트 폴더...]     편집기 열기
  scrollcap capture [-o 저장폴더]             Chrome 창을 스크롤 캡처 (마우스를 움직입니다)
  scrollcap stitch <frames 폴더> -o <프로젝트 폴더>
  scrollcap export <입력...> -f png|slices|tiff|pdf -o <경로> [--best] [--slice-rows N]
  scrollcap --help
";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cli = matches!(args.first().map(String::as_str), Some("capture" | "stitch" | "export" | "--help" | "-h" | "/?"));
    if !cli {
        let paths = args.into_iter().map(PathBuf::from).collect();
        if let Err(e) = scrollcap::ui::run(paths) {
            eprintln!("{e}");
            std::process::exit(1);
        }
        return;
    }
    attach_console();
    let code = match run_cli(&args) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("오류: {e:#}");
            1
        }
    };
    std::process::exit(code);
}

#[cfg(windows)]
fn attach_console() {
    use windows::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};
    // SAFETY: plain Win32 call; failure (no parent console) is harmless.
    unsafe {
        let _ = AttachConsole(ATTACH_PARENT_PROCESS);
    }
}
#[cfg(not(windows))]
fn attach_console() {}

fn flag_value(args: &[String], names: &[&str]) -> Option<String> {
    args.iter().position(|a| names.contains(&a.as_str())).and_then(|i| args.get(i + 1).cloned())
}

fn positional(args: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let mut skip = false;
    for a in args {
        if skip {
            skip = false;
            continue;
        }
        if matches!(a.as_str(), "-o" | "--out" | "-f" | "--format" | "--slice-rows") {
            skip = true;
            continue;
        }
        if a.starts_with("--") {
            continue;
        }
        out.push(a.clone());
    }
    out
}

fn print_progress(p: f32) {
    use std::io::Write;
    eprint!("\r  {:>3.0}%", p * 100.0);
    let _ = std::io::stderr().flush();
}

fn run_cli(args: &[String]) -> Result<()> {
    let never = AtomicBool::new(false);
    match args[0].as_str() {
        "stitch" => {
            let rest = &args[1..];
            let pos = positional(rest);
            let input = PathBuf::from(pos.first().context("frames 폴더를 지정하세요")?);
            let out = PathBuf::from(flag_value(rest, &["-o", "--out"]).context("-o <프로젝트 폴더>를 지정하세요")?);
            // Accept either the capture folder (with frames/) or the frames folder itself.
            let frames_dir = if input.join("frames").is_dir() { input.join("frames") } else { input.clone() };
            let frames = load_dir_pngs(&frames_dir)?;
            if frames.is_empty() {
                bail!("{}에 PNG 프레임이 없습니다", frames_dir.display());
            }
            let hints = project::load_hints(&frames_dir);
            eprintln!("{}장 이어 붙이는 중 (스크롤 힌트 {})", frames.len(), if hints.is_empty() { "없음" } else { "있음" });
            let (store, report) = stitch::stitch(&frames, &StitchParams { shift_hints: hints.clone(), ignore_right: None })?;
            print_report(&report);
            let mut doc = Document::new(vec![Arc::new(store)], vec![Source { name: input.display().to_string(), notes: vec![] }]);
            doc.stitch = Some(StitchSummary::from_report(&report, frames.len()));
            project::save_frames(&frames, &hints, &out)?;
            doc.save_project(&out)?;
            println!("{}", out.display());
            Ok(())
        }
        "export" => {
            let rest = &args[1..];
            let inputs: Vec<PathBuf> = positional(rest).into_iter().map(PathBuf::from).collect();
            if inputs.is_empty() {
                bail!("입력 파일을 지정하세요");
            }
            let format = match flag_value(rest, &["-f", "--format"]).as_deref() {
                Some("png") | None => Format::Png,
                Some("slices") => Format::PngSlices,
                Some("tiff" | "tif") => Format::Tiff,
                Some("pdf") => Format::Pdf,
                Some(other) => bail!("모르는 형식: {other}"),
            };
            let out = PathBuf::from(flag_value(rest, &["-o", "--out"]).context("-o <경로>를 지정하세요")?);
            let mut opts = ExportOptions::default();
            if rest.iter().any(|a| a == "--best") {
                opts.compression = Compression::Best;
            }
            if let Some(v) = flag_value(rest, &["--slice-rows"]) {
                opts.slice_rows = v.parse().context("--slice-rows 값")?;
            }
            let doc = Document::open(&inputs)?;
            let view = doc.view();
            let report = export::export(&view, format, &out, &opts, &print_progress, &never)?;
            eprintln!();
            for w in &report.warnings {
                eprintln!("경고: {w}");
            }
            for f in &report.files {
                println!("{}", f.display());
            }
            Ok(())
        }
        "capture" => {
            let rest = &args[1..];
            let out_dir = flag_value(rest, &["-o", "--out"]).map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
            let target = scrollcap::capture::find_browser_window()?;
            eprintln!("대상: {} ({:?})", target.title, target.content_rect);
            eprintln!("캡처 중에는 마우스를 움직이지 마세요. Esc로 멈춥니다.");
            let progress = |p: scrollcap::capture::Progress| eprintln!("  {p:?}");
            let result = scrollcap::capture::capture_scrolling(&target, &Default::default(), &progress, &never)?;
            if result.frames.is_empty() {
                bail!("캡처된 화면이 없습니다");
            }
            let params = StitchParams { shift_hints: result.shift_hints.clone(), ignore_right: None };
            let (store, report) = stitch::stitch(&result.frames, &params)?;
            print_report(&report);
            let folder = out_dir.join(project::capture_folder_name());
            project::save_frames(&result.frames, &result.shift_hints, &folder)?;
            let mut doc = Document::new(vec![Arc::new(store)], vec![Source { name: result.target.title.clone(), notes: vec![] }]);
            doc.stitch = Some(StitchSummary::from_report(&report, result.frames.len()));
            doc.save_project(&folder)?;
            println!("{}", folder.display());
            Ok(())
        }
        _ => {
            print!("{HELP}");
            Ok(())
        }
    }
}

fn load_dir_pngs(dir: &std::path::Path) -> Result<Vec<image::RgbaImage>> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("png")))
        .collect();
    files.sort();
    files.iter().map(|p| Ok(image::open(p)?.to_rgba8())).collect()
}

fn print_report(r: &stitch::StitchReport) {
    eprintln!(
        "결과 {}x{} px, 고정 머리글 {} px, 바닥글 {} px, 오른쪽 {} px 제외",
        r.width, r.height, r.top_band, r.bottom_band, r.crop_right
    );
    for (i, (p, y)) in r.pairs.iter().zip(&r.seams).enumerate() {
        let flag = if p.ambiguous { " (반복 무늬: 확인 필요)" } else if p.confidence < 0.9 { " (확인 필요)" } else { "" };
        eprintln!("  이음매 {:>3}: {}행, 이동 {} px, 신뢰도 {:.2}{flag}", i + 1, y, p.shift, p.confidence);
    }
}
