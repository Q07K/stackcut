//! Debug aid: frame A's bottom strip over frame B's top strip, and a diff map.
use image::{GenericImage, RgbaImage, imageops};
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let fa = image::open(&a[1]).unwrap().to_rgba8();
    let fb = image::open(&a[2]).unwrap().to_rgba8();
    let d: u32 = a[3].parse().unwrap();
    let out = &a[4];
    let (w, h) = fa.dimensions();
    let n = h - d;
    let mut img = RgbaImage::new(w, n * 3);
    img.copy_from(&imageops::crop_imm(&fa, 0, d, w, n).to_image(), 0, 0).unwrap();
    img.copy_from(&imageops::crop_imm(&fb, 0, 0, w, n).to_image(), 0, n).unwrap();
    for y in 0..n { for x in 0..w {
        let p = fa.get_pixel(x, y + d); let q = fb.get_pixel(x, y);
        let df: u32 = (0..3).map(|i| (p[i] as i32 - q[i] as i32).unsigned_abs()).sum();
        let v = (df * 4).min(255) as u8;
        img.put_pixel(x, 2 * n + y, image::Rgba([v, v, v, 255]));
    }}
    imageops::resize(&img, w / 2, n * 3 / 2, imageops::FilterType::Triangle).save(out).unwrap();
    imageops::resize(&fa, w / 4, h / 4, imageops::FilterType::Triangle).save(format!("{out}.a.png")).unwrap();
}
