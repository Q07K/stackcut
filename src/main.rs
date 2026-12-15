// Release builds are GUI apps (no console window); CLI commands attach to the parent console.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::PathBuf;
use std::sync::atomic::AtomicBool;

use anyhow::{Context, Result, bail};
use stackcut::export::{self, Compression, ExportOptions, Format};
use stackcut::project::Document;

const HELP: &str = "\
이미지 이어붙이기 (stackcut)

사용법:
  stackcut [이미지 또는 프로젝트 폴더...]     편집기 열기 (이미지 여러 장은 위에서 아래로 이어 붙임)
  stackcut export <입력...> -f png|slices|tiff|pdf -o <경로> [--best] [--slice-rows N]
  stackcut --help
";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cli = matches!(args.first().map(String::as_str), Some("export" | "--help" | "-h" | "/?"));
    if !cli {
        let paths = args.into_iter().map(PathBuf::from).collect();
        if let Err(e) = stackcut::ui::run(paths) {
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
        _ => {
            print!("{HELP}");
            Ok(())
        }
    }
}
