//! Which parts of the window take the mouse. Clicks beside Nova go to whatever is behind her.

use serde::Deserialize;

#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// Where the page drew something solid: one bit for each cell, row by row, lowest bit first.
#[derive(Default)]
pub struct Mask {
    pub columns: usize,
    pub rows: usize,
    pub window: (f64, f64),
    pub bits: Vec<u8>,
}

impl Mask {
    pub fn ok(&self) -> bool {
        (1..=1024).contains(&self.columns)
            && (1..=1024).contains(&self.rows)
            && self.bits.len() >= (self.columns * self.rows).div_ceil(8)
            && [self.window.0, self.window.1].iter().all(|n| n.is_finite() && *n > 0.0)
    }

    fn solid(&self, column: usize, row: usize) -> bool {
        let i = row * self.columns + column;
        self.bits[i / 8] & (1 << (i % 8)) != 0
    }

    /// One box for each run of solid cells, a cell larger on every side so thin parts stay easy to hit.
    fn boxes(&self) -> Vec<Rect> {
        let (w, h) = (self.window.0 / self.columns as f64, self.window.1 / self.rows as f64);
        let mut out = vec![];
        for row in 0..self.rows {
            let mut start = None;
            for column in 0..=self.columns {
                let solid = column < self.columns && self.solid(column, row);
                match (solid, start) {
                    (true, None) => start = Some(column),
                    (false, Some(from)) => {
                        out.push(Rect {
                            x: (from as f64 - 1.0) * w,
                            y: (row as f64 - 1.0) * h,
                            width: (column - from + 2) as f64 * w,
                            height: 3.0 * h,
                        });
                        start = None;
                    }
                    _ => {}
                }
            }
        }
        out
    }
}

#[derive(Default)]
pub struct Shape {
    /// The user asked for every click to pass through.
    pub ghost: bool,
    /// The page wants clicks beside her to pass through.
    pub follow: bool,
    /// A drag is under way.
    pub busy: bool,
    /// A menu or box is open in the page.
    pub blocked: bool,
    pub controls: Vec<Rect>,
    pub mask: Option<Mask>,
}

impl Shape {
    /// The parts that take the mouse, or `None` for the whole window.
    pub fn parts(&self) -> Option<Vec<Rect>> {
        if self.ghost {
            return Some(vec![]);
        }
        let drawn = self.mask.as_ref().map(Mask::boxes).unwrap_or_default();
        // She is not here yet: an empty window must not block the desktop. The tray menu still works.
        if drawn.is_empty() {
            return Some(self.controls.clone());
        }
        if !self.follow || self.busy || self.blocked {
            return None;
        }
        Some(drawn.into_iter().chain(self.controls.iter().copied()).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shape() -> Shape {
        // 8 x 2 cells of 10 x 10. Solid: cells 2 and 3 of the first row.
        let mask = Mask { columns: 8, rows: 2, window: (80.0, 20.0), bits: vec![0b1100, 0] };
        assert!(mask.ok());
        Shape { follow: true, mask: Some(mask), ..Default::default() }
    }

    #[test]
    fn only_her_outline_and_the_controls_take_the_mouse() {
        let mut s = shape();
        let bar = Rect { x: 0.0, y: 15.0, width: 80.0, height: 5.0 };
        s.controls.push(bar);
        assert_eq!(s.parts(), Some(vec![Rect { x: 10.0, y: -10.0, width: 40.0, height: 30.0 }, bar]));
    }

    #[test]
    fn a_drag_or_an_open_menu_takes_the_whole_window() {
        assert_eq!(Shape { busy: true, ..shape() }.parts(), None);
        assert_eq!(Shape { blocked: true, ..shape() }.parts(), None);
    }

    #[test]
    fn an_empty_window_does_not_block_the_desktop() {
        assert_eq!(Shape::default().parts(), Some(vec![]));
        assert_eq!(Shape { blocked: true, ..Default::default() }.parts(), Some(vec![]));
    }

    #[test]
    fn click_through_beats_everything() {
        assert_eq!(Shape { ghost: true, busy: true, ..shape() }.parts(), Some(vec![]));
    }

    #[test]
    fn a_mask_that_is_too_short_is_refused() {
        assert!(!Mask { columns: 100, rows: 100, window: (1.0, 1.0), bits: vec![0; 10] }.ok());
        assert!(!Mask { columns: usize::MAX, rows: 2, window: (1.0, 1.0), bits: vec![] }.ok());
    }
}
