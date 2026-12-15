//! Non-destructive edit list (EDL).
//!
//! The edited image is an ordered list of segments, like clips on a video timeline:
//! "rows `start..start+len` of source `src`" or "a blank band of one colour". Cutting a
//! range drops those rows and closes the gap; inserting a blank pushes later rows down.
//! Source pixels are never modified, so every save is lossless and every edit can be undone.

use serde::{Deserialize, Serialize};

use crate::store::RowSource;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Segment {
    /// Rows `start..start + len` of source number `src`.
    Source { src: u32, start: u32, len: u32 },
    /// A solid band `height` rows tall.
    Blank { height: u32, color: [u8; 4] },
}

impl Segment {
    pub fn len(&self) -> u32 {
        match *self {
            Segment::Source { len, .. } => len,
            Segment::Blank { height, .. } => height,
        }
    }

    fn sub(&self, from: u32, to: u32) -> Segment {
        debug_assert!(from <= to && to <= self.len());
        match *self {
            Segment::Source { src, start, .. } => Segment::Source { src, start: start + from, len: to - from },
            Segment::Blank { color, .. } => Segment::Blank { height: to - from, color },
        }
    }
}

/// One user-visible edit, derived from the segment list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditMark {
    /// Source rows `start..start + len` were removed; they belonged at output row `at`.
    Cut { at: u32, src: u32, start: u32, len: u32 },
    /// A blank band at output row `at`, segment index `seg`.
    Blank { at: u32, height: u32, color: [u8; 4], seg: usize },
}

impl EditMark {
    pub fn at(&self) -> u32 {
        match *self {
            EditMark::Cut { at, .. } | EditMark::Blank { at, .. } => at,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Edl {
    pub segments: Vec<Segment>,
    /// Horizontal crop `[x0, x1)` applied to every row, if any.
    #[serde(default)]
    pub crop_x: Option<(u32, u32)>,
}

impl Edl {
    /// All sources stacked top to bottom, unedited.
    pub fn identity(source_heights: &[u32]) -> Self {
        let segments = source_heights
            .iter()
            .enumerate()
            .filter(|(_, h)| **h > 0)
            .map(|(i, &h)| Segment::Source { src: i as u32, start: 0, len: h })
            .collect();
        Self { segments, crop_x: None }
    }

    pub fn height(&self) -> u32 {
        self.segments.iter().map(|s| s.len()).sum()
    }

    /// The kept columns `[x0, x1)` for images `full_w` wide (the whole width when not cropped).
    pub fn crop_bounds(&self, full_w: u32) -> (u32, u32) {
        match self.crop_x {
            Some((a, b)) if a < b && b <= full_w => (a, b),
            _ => (0, full_w),
        }
    }

    /// Keeps columns `[x0, x1)` (at least one), clamped to `full_w`; the whole width clears the crop.
    pub fn set_crop(&mut self, x0: u32, x1: u32, full_w: u32) {
        let x1 = x1.min(full_w);
        let x0 = x0.min(x1.saturating_sub(1));
        self.crop_x = if x1 <= x0 || (x0 == 0 && x1 == full_w) { None } else { Some((x0, x1)) };
    }

    /// Output row where each segment starts.
    pub fn offsets(&self) -> Vec<u32> {
        let mut y = 0;
        self.segments
            .iter()
            .map(|s| {
                let start = y;
                y += s.len();
                start
            })
            .collect()
    }

    /// Segment index and offset inside it for output row `y`.
    pub fn locate(&self, offsets: &[u32], y: u32) -> Option<(usize, u32)> {
        if y >= self.height() {
            return None;
        }
        let i = offsets.partition_point(|&o| o <= y) - 1;
        Some((i, y - offsets[i]))
    }

    /// The source row shown at output row `y` (None for blank rows).
    pub fn source_row_at(&self, y: u32) -> Option<(u32, u32)> {
        let offsets = self.offsets();
        match self.locate(&offsets, y)? {
            (i, off) => match self.segments[i] {
                Segment::Source { src, start, .. } => Some((src, start + off)),
                Segment::Blank { .. } => None,
            },
        }
    }

    /// Output row that shows source row `row` of `src` (None if that row was cut).
    pub fn output_row_of(&self, src: u32, row: u32) -> Option<u32> {
        let mut y = 0;
        for seg in &self.segments {
            if let Segment::Source { src: s, start, len } = *seg {
                if s == src && row >= start && row < start + len {
                    return Some(y + row - start);
                }
            }
            y += seg.len();
        }
        None
    }

    /// Removes output rows `[y0, y1)` and closes the gap.
    pub fn cut(&mut self, y0: u32, y1: u32) {
        let total = self.height();
        let (y0, y1) = (y0.min(total), y1.min(total));
        if y0 >= y1 {
            return;
        }
        let mut out = Vec::with_capacity(self.segments.len() + 1);
        let mut p = 0;
        for seg in &self.segments {
            let len = seg.len();
            let (s, e) = (p, p + len);
            if e <= y0 || s >= y1 {
                out.push(*seg);
            } else {
                if s < y0 {
                    out.push(seg.sub(0, y0 - s));
                }
                if e > y1 {
                    out.push(seg.sub(y1 - s, len));
                }
            }
            p = e;
        }
        self.segments = out;
        self.normalize();
    }

    /// Removes everything above output row `y`.
    pub fn trim_top(&mut self, y: u32) {
        self.cut(0, y);
    }

    /// Removes everything from output row `y` down.
    pub fn trim_bottom(&mut self, y: u32) {
        let h = self.height();
        self.cut(y, h);
    }

    /// Inserts a solid band before output row `y` (at the end if `y` is past the bottom).
    pub fn insert_blank(&mut self, y: u32, height: u32, color: [u8; 4]) {
        if height == 0 {
            return;
        }
        self.insert_segment(y, Segment::Blank { height, color });
    }

    /// Number of blank bands.
    pub fn blank_count(&self) -> usize {
        self.segments.iter().filter(|s| matches!(s, Segment::Blank { .. })).count()
    }

    /// Gives every blank band `color`.
    pub fn recolor_blanks(&mut self, color: [u8; 4]) {
        for s in &mut self.segments {
            if let Segment::Blank { color: c, .. } = s {
                *c = color;
            }
        }
        self.normalize();
    }

    fn insert_segment(&mut self, y: u32, new: Segment) {
        let mut out = Vec::with_capacity(self.segments.len() + 2);
        let mut p = 0;
        let mut placed = false;
        for seg in &self.segments {
            let len = seg.len();
            if !placed && y <= p {
                out.push(new);
                placed = true;
            }
            if !placed && y > p && y < p + len {
                out.push(seg.sub(0, y - p));
                out.push(new);
                out.push(seg.sub(y - p, len));
                placed = true;
            } else {
                out.push(*seg);
            }
            p += len;
        }
        if !placed {
            out.push(new);
        }
        self.segments = out;
        self.normalize();
    }

    /// Drops empty segments and merges neighbours that continue each other.
    pub fn normalize(&mut self) {
        let mut out: Vec<Segment> = Vec::with_capacity(self.segments.len());
        for seg in self.segments.drain(..) {
            if seg.len() == 0 {
                continue;
            }
            if let Some(last) = out.last_mut() {
                match (last, seg) {
                    (Segment::Source { src: a, start: s, len: l }, Segment::Source { src: b, start: t, len: m })
                        if *a == b && *s + *l == t =>
                    {
                        *l += m;
                        continue;
                    }
                    (Segment::Blank { height: h, color: c }, Segment::Blank { height: g, color: d }) if *c == d => {
                        *h += g;
                        continue;
                    }
                    _ => {}
                }
            }
            out.push(seg);
        }
        self.segments = out;
    }

    /// Every cut and every blank, top to bottom.
    pub fn marks(&self, source_heights: &[u32]) -> Vec<EditMark> {
        let n = source_heights.len();
        let mut next = vec![0u32; n];
        let mut done = vec![false; n];
        let mut marks = Vec::new();
        let mut y = 0;
        let finish_before = |upto: usize, y: u32, next: &mut Vec<u32>, done: &mut Vec<bool>, marks: &mut Vec<EditMark>| {
            for s in 0..upto.min(n) {
                if !done[s] {
                    if next[s] < source_heights[s] {
                        marks.push(EditMark::Cut { at: y, src: s as u32, start: next[s], len: source_heights[s] - next[s] });
                        next[s] = source_heights[s];
                    }
                    done[s] = true;
                }
            }
        };
        for (i, seg) in self.segments.iter().enumerate() {
            match *seg {
                Segment::Source { src, start, len } => {
                    let s = src as usize;
                    finish_before(s, y, &mut next, &mut done, &mut marks);
                    if s < n && start > next[s] {
                        marks.push(EditMark::Cut { at: y, src, start: next[s], len: start - next[s] });
                    }
                    if s < n {
                        next[s] = next[s].max(start + len);
                    }
                }
                Segment::Blank { height, color } => {
                    marks.push(EditMark::Blank { at: y, height, color, seg: i });
                }
            }
            y += seg.len();
        }
        finish_before(n, y, &mut next, &mut done, &mut marks);
        marks
    }

    /// Undoes one edit: puts cut rows back, or removes a blank band.
    pub fn restore(&mut self, mark: &EditMark) {
        match *mark {
            EditMark::Cut { at, src, start, len } => {
                self.insert_segment(at, Segment::Source { src, start, len });
            }
            EditMark::Blank { seg, .. } => {
                if seg < self.segments.len() && matches!(self.segments[seg], Segment::Blank { .. }) {
                    self.segments.remove(seg);
                    self.normalize();
                }
            }
        }
    }
}

/// The edited image as a row source, for the viewer and the exporters.
pub struct EditedView<'a, S: RowSource> {
    sources: &'a [S],
    edl: &'a Edl,
    offsets: Vec<u32>,
    height: u32,
    x0: u32,
    x1: u32,
    width_full: u32,
    has_alpha: bool,
}

impl<'a, S: RowSource> EditedView<'a, S> {
    /// All sources must share one width (the widest is used; narrower rows are padded transparent).
    pub fn new(sources: &'a [S], edl: &'a Edl) -> Self {
        let width_full = sources.iter().map(|s| s.width()).max().unwrap_or(1);
        let (x0, x1) = edl.crop_bounds(width_full);
        let blank_alpha = edl.segments.iter().any(|s| matches!(s, Segment::Blank { color, .. } if color[3] != 255));
        let narrow = sources.iter().any(|s| s.width() != width_full);
        let has_alpha = blank_alpha || narrow || sources.iter().any(|s| s.has_alpha());
        Self { sources, edl, offsets: edl.offsets(), height: edl.height(), x0, x1, width_full, has_alpha }
    }
}

impl<S: RowSource> RowSource for EditedView<'_, S> {
    fn width(&self) -> u32 {
        self.x1 - self.x0
    }
    fn height(&self) -> u32 {
        self.height
    }
    fn read_row(&self, y: u32, out: &mut [u8]) {
        let (i, off) = self.edl.locate(&self.offsets, y).expect("row inside the edited image");
        match self.edl.segments[i] {
            Segment::Source { src, start, .. } => {
                let s = &self.sources[src as usize];
                let sw = s.width();
                if sw == self.width_full && self.x0 == 0 && self.x1 == sw {
                    s.read_row(start + off, out);
                } else {
                    let mut row = vec![0u8; sw as usize * 4];
                    s.read_row(start + off, &mut row);
                    out.fill(0);
                    let from = self.x0.min(sw) as usize * 4;
                    let to = self.x1.min(sw) as usize * 4;
                    out[..to - from].copy_from_slice(&row[from..to]);
                }
            }
            Segment::Blank { color, .. } => {
                for px in out.chunks_exact_mut(4) {
                    px.copy_from_slice(&color);
                }
            }
        }
    }
    fn has_alpha(&self) -> bool {
        self.has_alpha
    }
}

/// Finds plain side margins: columns at the left and right that hold the page's edge colour
/// (within a small tolerance) on nearly every sampled row. A few rows may break the margin
/// (a full-width footer, a progress bar, a floating button): the narrowest margins of the
/// most extreme 2% of rows are ignored. Returns the columns to keep `[x0, x1)`, or None when
/// there is nothing to trim (or every sampled row is one flat colour).
pub fn detect_side_margins(src: &dyn RowSource, rows: impl IntoIterator<Item = u32>) -> Option<(u32, u32)> {
    const TOL: u8 = 6;
    let w = src.width() as usize;
    if w < 2 {
        return None;
    }
    let close = |a: &[u8; 4], b: &[u8; 4]| (0..4).all(|c| a[c].abs_diff(b[c]) <= TOL);
    let mut buf = vec![0u8; w * 4];
    let mut samples: Vec<([u8; 4], [u8; 4], usize, usize)> = Vec::new();
    for y in rows {
        src.read_row(y, &mut buf);
        let (px, _) = buf.as_chunks::<4>();
        samples.push((px[0], px[w - 1], 0, 0));
        let (cl, cr, _, _) = *samples.last().unwrap();
        let l = px.iter().take_while(|p| close(p, &cl)).count();
        let r = px.iter().rev().take_while(|p| close(p, &cr)).count();
        let s = samples.last_mut().unwrap();
        (s.2, s.3) = (l, r);
    }
    if samples.is_empty() {
        return None;
    }
    // The edge colour of each side is the one most rows start with.
    let most_common = |pick: fn(&([u8; 4], [u8; 4], usize, usize)) -> [u8; 4]| {
        let mut best = (samples[0].0, 0usize);
        for s in &samples {
            let c = pick(s);
            let n = samples.iter().filter(|t| close(&pick(t), &c)).count();
            if n > best.1 {
                best = (c, n);
            }
        }
        best.0
    };
    let (el, er) = (most_common(|s| s.0), most_common(|s| s.1));
    let skip = samples.len() / 50;
    let margin = |runs: Vec<usize>| -> usize {
        let mut runs = runs;
        runs.sort_unstable();
        runs[skip.min(runs.len() - 1)]
    };
    // Rows whose edge is another colour count as having no margin on that side.
    let left = margin(samples.iter().map(|s| if close(&s.0, &el) { s.2 } else { 0 }).collect());
    let right = margin(samples.iter().map(|s| if close(&s.1, &er) { s.3 } else { 0 }).collect());
    if (left == 0 && right == 0) || left + right >= w {
        return None;
    }
    Some((left as u32, (w - right) as u32))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::collect_rows;

    #[test]
    fn recolor_blanks_changes_every_blank() {
        let mut e = Edl::identity(&[100]);
        e.insert_blank(10, 5, W);
        e.insert_blank(60, 7, [1, 2, 3, 255]);
        assert_eq!(e.blank_count(), 2);
        e.recolor_blanks([9, 9, 9, 255]);
        let colors: Vec<[u8; 4]> = e.segments.iter().filter_map(|s| match *s { Segment::Blank { color, .. } => Some(color), _ => None }).collect();
        assert_eq!(colors, vec![[9, 9, 9, 255]; 2]);
        assert_eq!(e.height(), 112);
    }

    #[test]
    fn set_crop_clamps_and_clears() {
        let mut e = Edl::identity(&[10]);
        e.set_crop(3, 8, 10);
        assert_eq!(e.crop_bounds(10), (3, 8));
        e.set_crop(9, 4, 10); // inverted: keeps one column at the right edge
        assert_eq!(e.crop_bounds(10), (3, 4));
        e.set_crop(0, 50, 10);
        assert_eq!(e.crop_x, None);
        assert_eq!(e.crop_bounds(10), (0, 10));
    }

    #[test]
    fn side_margins_found() {
        let white = image::Rgba([255, 255, 255, 255]);
        let img = image::RgbaImage::from_fn(100, 40, |x, y| {
            if (10..85).contains(&x) && y % 3 == 0 && (x + y) % 7 == 0 { image::Rgba([0, 0, 0, 255]) } else { white }
        });
        // The content touches column 10 and column 84 somewhere.
        let mut img = img;
        img.put_pixel(10, 1, image::Rgba([1, 2, 3, 255]));
        img.put_pixel(84, 2, image::Rgba([1, 2, 3, 255]));
        assert_eq!(detect_side_margins(&img, 0..40), Some((10, 85)));
        // A flat image has nothing to trim.
        let flat = image::RgbaImage::from_pixel(20, 5, white);
        assert_eq!(detect_side_margins(&flat, 0..5), None);
        // Content to the edge: nothing to trim.
        let mut edge = flat.clone();
        edge.put_pixel(0, 2, image::Rgba([0, 0, 0, 255]));
        edge.put_pixel(19, 3, image::Rgba([0, 0, 0, 255]));
        assert_eq!(detect_side_margins(&edge, 0..5), None);
    }

    fn src(start: u32, len: u32) -> Segment {
        Segment::Source { src: 0, start, len }
    }
    const W: [u8; 4] = [255, 255, 255, 255];

    #[test]
    fn cut_middle_closes_gap() {
        let mut e = Edl::identity(&[100]);
        e.cut(30, 50);
        assert_eq!(e.segments, vec![src(0, 30), src(50, 50)]);
        assert_eq!(e.height(), 80);
        assert_eq!(e.source_row_at(30), Some((0, 50)));
    }

    #[test]
    fn trims() {
        let mut e = Edl::identity(&[100]);
        e.trim_top(10);
        e.trim_bottom(80);
        assert_eq!(e.segments, vec![src(10, 80)]);
    }

    #[test]
    fn insert_blank_splits_segment() {
        let mut e = Edl::identity(&[100]);
        e.insert_blank(40, 5, W);
        assert_eq!(e.segments, vec![src(0, 40), Segment::Blank { height: 5, color: W }, src(40, 60)]);
        assert_eq!(e.height(), 105);
        assert_eq!(e.source_row_at(45), Some((0, 40)));
        assert_eq!(e.source_row_at(42), None);
    }

    #[test]
    fn cut_across_blank_shrinks_it() {
        let mut e = Edl::identity(&[100]);
        e.insert_blank(40, 10, W);
        // rows 35..45: 5 source rows + 5 blank rows
        e.cut(35, 45);
        assert_eq!(e.segments, vec![src(0, 35), Segment::Blank { height: 5, color: W }, src(40, 60)]);
    }

    #[test]
    fn insert_at_end_and_start() {
        let mut e = Edl::identity(&[10]);
        e.insert_blank(0, 2, W);
        e.insert_blank(999, 3, [0, 0, 0, 255]);
        assert_eq!(e.height(), 15);
        assert!(matches!(e.segments[0], Segment::Blank { height: 2, .. }));
        assert!(matches!(e.segments[2], Segment::Blank { height: 3, .. }));
    }

    #[test]
    fn marks_and_restore_round_trip() {
        let heights = [100];
        let mut e = Edl::identity(&heights);
        e.trim_top(5);
        e.cut(20, 30); // removes source rows 25..35
        e.insert_blank(50, 4, W);
        e.trim_bottom(e.height() - 7); // drop last 7 rows
        let marks = e.marks(&heights);
        assert_eq!(
            marks,
            vec![
                EditMark::Cut { at: 0, src: 0, start: 0, len: 5 },
                EditMark::Cut { at: 20, src: 0, start: 25, len: 10 },
                EditMark::Blank { at: 50, height: 4, color: W, seg: 2 },
                EditMark::Cut { at: 82, src: 0, start: 93, len: 7 },
            ]
        );
        // Undo every edit, last first, and we are back to the identity.
        for m in marks.iter().rev() {
            e.restore(m);
        }
        assert_eq!(e, Edl::identity(&heights));
    }

    #[test]
    fn multi_source_marks() {
        let heights = [10, 20];
        let mut e = Edl::identity(&heights);
        e.cut(8, 12); // last 2 rows of src 0, first 2 rows of src 1
        let marks = e.marks(&heights);
        assert_eq!(
            marks,
            vec![
                EditMark::Cut { at: 8, src: 0, start: 8, len: 2 },
                EditMark::Cut { at: 8, src: 1, start: 0, len: 2 },
            ]
        );
    }

    #[test]
    fn edited_view_reads_exact_pixels() {
        let img = image::RgbaImage::from_fn(3, 10, |x, y| image::Rgba([y as u8, x as u8, 7, 255]));
        let mut e = Edl::identity(&[10]);
        e.cut(2, 4);
        e.insert_blank(3, 2, [9, 9, 9, 255]);
        let sources = [img.clone()];
        let v = EditedView::new(&sources, &e);
        assert_eq!(v.height(), 10);
        let rows = collect_rows(&v);
        let row = |y: usize| &rows[y * 12..y * 12 + 12];
        assert_eq!(row(0)[0], 0);
        assert_eq!(row(2)[0], 4); // first row after the cut is source row 4
        assert_eq!(row(3), &[9, 9, 9, 255].repeat(3)[..]);
        assert_eq!(row(5)[0], 5);
        assert!(!v.has_alpha());
    }

    #[test]
    fn crop_x_is_applied() {
        let img = image::RgbaImage::from_fn(4, 2, |x, _| image::Rgba([x as u8, 0, 0, 255]));
        let mut e = Edl::identity(&[2]);
        e.crop_x = Some((1, 3));
        let sources = [img];
        let v = EditedView::new(&sources, &e);
        assert_eq!(v.width(), 2);
        let mut row = vec![0; 8];
        v.read_row(0, &mut row);
        assert_eq!(row, vec![1, 0, 0, 255, 2, 0, 0, 255]);
    }
}
