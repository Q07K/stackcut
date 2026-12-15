//! Debug aid: how far did the page move between two capture frames?
//! Usage: cargo run --release --example shift_probe -- a.png b.png [ignore_right_px]


fn main() {
    let args: Vec<String> = std::env::args().collect();
    let a = image::open(&args[1]).unwrap().to_rgba8();
    let b = image::open(&args[2]).unwrap().to_rgba8();
    println!("measure_movement: {:?}", scrollcap::stitch::measure_movement(&a, &b));
    let ignore: u32 = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(80);
    let (w, h) = a.dimensions();
    assert_eq!((w, h), b.dimensions());
    let cols = w - ignore;
    let row = |img: &image::RgbaImage, y: u32| -> Vec<u8> {
        let mut v = Vec::with_capacity(cols as usize * 3);
        for x in 0..cols {
            let p = img.get_pixel(x, y);
            v.extend_from_slice(&p.0[..3]);
        }
        v
    };
    let ra: Vec<Vec<u8>> = (0..h).map(|y| row(&a, y)).collect();
    let rb: Vec<Vec<u8>> = (0..h).map(|y| row(&b, y)).collect();
    let uniform = |r: &Vec<u8>| r.chunks(3).all(|p| p == &r[..3]);
    let same_rows = (0..h).filter(|&y| ra[y as usize] == rb[y as usize]).count();
    println!("{w}x{h}, rows identical at the same y: {same_rows}");
    // Exact matches per shift d: b[y] == a[y + d].
    let mut best: Vec<(f64, u32, usize, usize, f64)> = Vec::new();
    for d in 1..h - 8 {
        let n = (h - d) as usize;
        let mut exact = 0;
        let mut inf = 0;
        let mut diff = 0u64;
        for y in 0..n {
            let (ar, br) = (&ra[y + d as usize], &rb[y]);
            if ar == br {
                exact += 1;
                if !uniform(ar) {
                    inf += 1;
                }
            }
            if y % 4 == 0 {
                diff += ar.iter().zip(br).map(|(p, q)| (*p as i32 - *q as i32).unsigned_abs() as u64).sum::<u64>();
            }
        }
        let mad = diff as f64 / ((n / 4).max(1) as f64 * ar_len(cols));
        best.push((exact as f64 / n as f64, d, exact, inf, mad));
    }
    let mut by_ratio = best.clone();
    by_ratio.sort_by(|x, y| y.0.partial_cmp(&x.0).unwrap());
    println!("best by exact-row ratio (ratio, shift, exact, informative, mean abs diff):");
    for e in by_ratio.iter().take(8) {
        println!("  {:.3}  d={}  exact={} inf={}  mad={:.2}", e.0, e.1, e.2, e.3, e.4);
    }
    let mut by_mad = best;
    by_mad.sort_by(|x, y| x.4.partial_cmp(&y.4).unwrap());
    println!("best by mean abs diff:");
    for e in by_mad.iter().take(8) {
        println!("  mad={:.2}  d={}  exact={} inf={}  ratio={:.3}", e.4, e.1, e.2, e.3, e.0);
    }
    let _ = a.get_pixel(0, 0);
}

fn ar_len(cols: u32) -> f64 {
    cols as f64 * 3.0
}
