//! Makes a fake scroll capture for testing without touching the real desktop:
//! renders a tall page like index.html (1,000 px colour bands, a ruler every 100 px,
//! a label block at the top of each band, a sticky header and a scrollbar) and writes the
//! viewport frames a wheel scroll would produce.
//!
//! cargo run --release --example fake_capture -- <out_dir> [page_height] [viewport] [step]

use image::{Rgba, RgbaImage};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let out = std::path::PathBuf::from(args.first().map(String::as_str).unwrap_or("fake_capture"));
    let page_h: u32 = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(20_000);
    let vh: u32 = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(900);
    let step: u32 = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(625);
    let w = 1200u32;
    let header = 60u32;
    let bar = 15u32;

    let page = RgbaImage::from_fn(w, page_h, |x, y| {
        let band = y / 1000;
        let (r, g, b) = hsl((band * 47 % 360) as f32, 0.7, if band % 2 == 1 { 0.86 } else { 0.92 });
        let in_band = y % 1000;
        if in_band < 2 {
            return Rgba([70, 70, 70, 255]);
        }
        // Ruler ticks every 100 px at both edges.
        if (x < 40 || (x >= w - 40 - bar && x < w - bar)) && y % 100 == 0 {
            return Rgba([110, 110, 110, 255]);
        }
        // "Label": a block pattern encoding the band number (unique per band).
        if (8..36).contains(&in_band) && (52..52 + 16 * 12).contains(&x) {
            let bit = (x - 52) / 12;
            let on = (band >> (bit % 16)) & 1 == 1 || (in_band - 8) / 7 == bit % 4;
            return if on { Rgba([30, 30, 30, 255]) } else { Rgba([r, g, b, 255]) };
        }
        if y >= page_h - 160 {
            return Rgba([17, 17, 17, 255]);
        }
        Rgba([r, g, b, 255])
    });

    let frames_dir = out.join("frames");
    std::fs::create_dir_all(&frames_dir).unwrap();
    let max_pos = page_h - vh;
    let mut pos = 0;
    let mut i = 1;
    let mut hints: Vec<Option<u32>> = Vec::new();
    loop {
        let p = pos.min(max_pos);
        let mut f = image::imageops::crop_imm(&page, 0, p, w, vh).to_image();
        // Sticky header.
        for y in 0..header {
            for x in 0..w {
                f.put_pixel(x, y, if y == header - 1 { Rgba([200, 200, 200, 255]) } else { Rgba([255, 255, 255, 255]) });
            }
        }
        for y in 20..40 {
            for x in 20..220 {
                f.put_pixel(x, y, Rgba([40, 90, 200, 255]));
            }
        }
        // Scrollbar with a moving thumb.
        let thumb_h = (vh as f32 * vh as f32 / page_h as f32).max(30.0) as u32;
        let thumb_y = (p as f32 / max_pos as f32 * (vh - thumb_h) as f32) as u32;
        for y in 0..vh {
            for x in w - bar..w {
                let on = y >= thumb_y && y < thumb_y + thumb_h;
                f.put_pixel(x, y, if on { Rgba([140, 140, 140, 255]) } else { Rgba([241, 241, 241, 255]) });
            }
        }
        f.save(frames_dir.join(format!("{i:04}.png"))).unwrap();
        i += 1;
        if p == max_pos {
            break;
        }
        pos += step;
        // What the capture would report: the requested step (the last one is really shorter).
        hints.push(Some(step));
    }
    std::fs::write(frames_dir.join("hints.json"), format!("[{}]", hints.iter().map(|h| h.unwrap().to_string()).collect::<Vec<_>>().join(","))).unwrap();
    page.save(out.join("expected_page.png")).unwrap();
    println!("{} frames in {}", i - 1, frames_dir.display());
}

fn hsl(h: f32, s: f32, l: f32) -> (u8, u8, u8) {
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let hp = h / 60.0;
    let x = c * (1.0 - (hp % 2.0 - 1.0).abs());
    let (r, g, b) = match hp as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let m = l - c / 2.0;
    (((r + m) * 255.0) as u8, ((g + m) * 255.0) as u8, ((b + m) * 255.0) as u8)
}
