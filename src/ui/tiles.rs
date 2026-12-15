//! GPU tiles of the source images, for display only.
//!
//! Tiles are keyed by *source* rows, not output rows, so cutting or inserting never
//! invalidates them. Zoomed-out views use downsampled levels (level L = 1/2^L size); the
//! pixels saved to disk never go through this cache.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

use egui::{ColorImage, TextureHandle, TextureOptions};

use crate::store::{RowSource, RowStore};

/// Tile height in tile pixels.
pub const TILE_ROWS: u32 = 256;
/// Tile width in tile pixels.
pub const TILE_COLS: u32 = 2048;
pub const MAX_LEVEL: u8 = 12;
/// Textures kept on the GPU (about 2 MB each at typical widths).
const MAX_TILES: usize = 160;
const MAX_PENDING: usize = 24;

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub struct TileKey {
    pub src: u32,
    pub level: u8,
    pub row: u32,
    pub col: u32,
}

impl TileKey {
    pub fn factor(&self) -> u32 {
        1 << self.level
    }
    /// Source rows covered: [start, end) before clamping to the image.
    pub fn src_rows(&self) -> (u32, u32) {
        let span = TILE_ROWS * self.factor();
        (self.row * span, self.row * span + span)
    }
    pub fn src_cols(&self) -> (u32, u32) {
        let span = TILE_COLS * self.factor();
        (self.col * span, self.col * span + span)
    }
}

pub struct Tile {
    pub tex: TextureHandle,
    /// Tile size in tile pixels.
    pub size: [u32; 2],
    last_used: u64,
}

pub struct TileCache {
    stores: Vec<Arc<RowStore>>,
    generation: u64,
    tiles: HashMap<TileKey, Tile>,
    pending: HashSet<TileKey>,
    tx: Sender<(u64, TileKey, ColorImage)>,
    rx: Receiver<(u64, TileKey, ColorImage)>,
    frame: u64,
}

impl Default for TileCache {
    fn default() -> Self {
        let (tx, rx) = channel();
        Self {
            stores: Vec::new(),
            generation: 0,
            tiles: HashMap::new(),
            pending: HashSet::new(),
            tx,
            rx,
            frame: 0,
        }
    }
}

impl TileCache {
    /// Points the cache at a new document's sources (drops all tiles).
    pub fn set_sources(&mut self, stores: &[Arc<RowStore>]) {
        let same = stores.len() == self.stores.len() && stores.iter().zip(&self.stores).all(|(a, b)| Arc::ptr_eq(a, b));
        if same {
            return;
        }
        self.stores = stores.to_vec();
        self.generation += 1;
        self.tiles.clear();
        self.pending.clear();
    }

    /// Call once per frame before drawing: uploads finished tiles and evicts old ones.
    pub fn begin_frame(&mut self, ctx: &egui::Context) {
        self.frame += 1;
        while let Ok((generation, key, img)) = self.rx.try_recv() {
            if generation != self.generation {
                continue;
            }
            self.pending.remove(&key);
            let size = [img.width() as u32, img.height() as u32];
            let opts = TextureOptions { magnification: egui::TextureFilter::Nearest, ..TextureOptions::LINEAR };
            let tex = ctx.load_texture(format!("tile-{}-{}-{}-{}", key.src, key.level, key.row, key.col), img, opts);
            self.tiles.insert(key, Tile { tex, size, last_used: self.frame });
        }
        if self.tiles.len() > MAX_TILES {
            let mut ages: Vec<(u64, TileKey)> = self.tiles.iter().map(|(k, t)| (t.last_used, *k)).collect();
            ages.sort_unstable_by_key(|a| a.0);
            for (_, k) in ages.into_iter().take(self.tiles.len() - MAX_TILES) {
                self.tiles.remove(&k);
            }
        }
    }


    /// Returns the tile if it is ready; otherwise schedules it.
    pub fn get(&mut self, ctx: &egui::Context, key: TileKey) -> Option<&Tile> {
        if self.tiles.contains_key(&key) {
            let t = self.tiles.get_mut(&key).unwrap();
            t.last_used = self.frame;
            return Some(t);
        }
        self.request(ctx, key);
        None
    }

    /// A ready tile only (no scheduling), used for coarser fallbacks.
    pub fn peek(&mut self, key: TileKey) -> Option<&Tile> {
        let frame = self.frame;
        self.tiles.get_mut(&key).map(|t| {
            t.last_used = frame;
            &*t
        })
    }

    fn request(&mut self, ctx: &egui::Context, key: TileKey) {
        if self.pending.contains(&key) || self.pending.len() >= MAX_PENDING {
            return;
        }
        let Some(store) = self.stores.get(key.src as usize).cloned() else { return };
        self.pending.insert(key);
        let tx = self.tx.clone();
        let generation = self.generation;
        let ctx = ctx.clone();
        rayon::spawn(move || {
            let img = render_tile(&*store, key);
            let _ = tx.send((generation, key, img));
            ctx.request_repaint();
        });
    }
}

/// Renders one tile. Level 0 copies pixels; higher levels average up to 4x4 samples.
pub fn render_tile(src: &dyn RowSource, key: TileKey) -> ColorImage {
    let f = key.factor();
    let (r0, r1) = key.src_rows();
    let (c0, c1) = key.src_cols();
    let (r1, c1) = (r1.min(src.height()), c1.min(src.width()));
    let th = (r1.saturating_sub(r0)).div_ceil(f).max(1) as usize;
    let tw = (c1.saturating_sub(c0)).div_ceil(f).max(1) as usize;
    let mut out = vec![0u8; tw * th * 4];
    let mut row = vec![0u8; src.width() as usize * 4];
    let samples = f.min(4);
    let step = (f / samples).max(1);
    let mut acc = vec![0u32; tw * 4];
    for ty in 0..th {
        acc.iter_mut().for_each(|a| *a = 0);
        let mut nrows = 0u32;
        for s in 0..samples {
            let y = r0 + ty as u32 * f + s * step + step / 2;
            if y >= r1 {
                continue;
            }
            src.read_row(y, &mut row);
            nrows += 1;
            for tx in 0..tw {
                for t in 0..samples {
                    let x = (c0 + tx as u32 * f + t * step + step / 2).min(c1 - 1) as usize * 4;
                    for c in 0..4 {
                        acc[tx * 4 + c] += row[x + c] as u32;
                    }
                }
            }
        }
        let n = (nrows * samples).max(1);
        let o = &mut out[ty * tw * 4..(ty + 1) * tw * 4];
        for (i, v) in o.iter_mut().enumerate() {
            *v = (acc[i] / n) as u8;
        }
    }
    ColorImage::from_rgba_unmultiplied([tw, th], &out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn level0_tile_is_exact() {
        let img = image::RgbaImage::from_fn(10, 300, |x, y| image::Rgba([x as u8, y as u8, 5, 255]));
        let t = render_tile(&img, TileKey { src: 0, level: 0, row: 1, col: 0 });
        assert_eq!(t.resolution(), [10, 300 - TILE_ROWS as usize]);
        assert_eq!(t.pixels()[0], egui::Color32::from_rgba_unmultiplied(0, TILE_ROWS as u8, 5, 255));
    }

    #[test]
    fn downsampled_tile_size() {
        let img = image::RgbaImage::from_pixel(1000, 3000, image::Rgba([10, 20, 30, 255]));
        let t = render_tile(&img, TileKey { src: 0, level: 3, row: 0, col: 0 });
        assert_eq!(t.resolution(), [125, 256]);
        assert_eq!(t.pixels()[77], egui::Color32::from_rgb(10, 20, 30));
    }
}
