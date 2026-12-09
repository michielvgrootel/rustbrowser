//! Geometry primitives. Layout and paint work in CSS pixels (f32); conversion
//! to device pixels happens once, in `FrameTarget`.

use std::fmt;

/// A 2D point in CSS pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Pt {
    pub x: f32,
    pub y: f32,
}

impl Pt {
    pub const ZERO: Pt = Pt { x: 0.0, y: 0.0 };
    #[inline]
    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }
}

/// A width/height pair in CSS pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Sz {
    pub w: f32,
    pub h: f32,
}

impl Sz {
    pub const ZERO: Sz = Sz { w: 0.0, h: 0.0 };
    #[inline]
    pub const fn new(w: f32, h: f32) -> Self {
        Self { w, h }
    }
    #[inline]
    pub const fn is_empty(&self) -> bool {
        self.w <= 0.0 || self.h <= 0.0
    }
}

/// An axis-aligned rectangle. `w`/`h` may be negative while layout is running;
/// consumers normalise with [`Rect::norm`].
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub const ZERO: Rect = Rect {
        x: 0.0,
        y: 0.0,
        w: 0.0,
        h: 0.0,
    };

    #[inline]
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }
    #[inline]
    pub const fn from_size(size: Sz) -> Self {
        Self {
            x: 0.0,
            y: 0.0,
            w: size.w,
            h: size.h,
        }
    }
    #[inline]
    pub const fn from_ltrb(l: f32, t: f32, r: f32, b: f32) -> Self {
        Self {
            x: l,
            y: t,
            w: r - l,
            h: b - t,
        }
    }
    #[inline]
    pub const fn left(&self) -> f32 {
        self.x
    }
    #[inline]
    pub const fn top(&self) -> f32 {
        self.y
    }
    #[inline]
    pub const fn right(&self) -> f32 {
        self.x + self.w
    }
    #[inline]
    pub const fn bottom(&self) -> f32 {
        self.y + self.h
    }

    /// Flip negative width/height into a canonical positive-area rect.
    #[inline]
    pub fn norm(&self) -> Self {
        let mut r = *self;
        if r.w < 0.0 {
            r.x += r.w;
            r.w = -r.w;
        }
        if r.h < 0.0 {
            r.y += r.h;
            r.h = -r.h;
        }
        r
    }

    #[inline]
    pub const fn is_empty(&self) -> bool {
        self.w <= 0.0 || self.h <= 0.0
    }

    #[inline]
    pub fn contains(&self, px: f32, py: f32) -> bool {
        px >= self.x && py >= self.y && px < self.right() && py < self.bottom()
    }

    #[inline]
    pub fn translate(&self, dx: f32, dy: f32) -> Rect {
        Rect::new(self.x + dx, self.y + dy, self.w, self.h)
    }

    /// Shrink every edge by the given amounts (negative grows).
    #[inline]
    pub fn shrink(&self, e: &Edges) -> Rect {
        Rect::from_ltrb(
            self.x + e.left,
            self.y + e.top,
            self.right() - e.right,
            self.bottom() - e.bottom,
        )
    }

    /// Grow every edge by the same amount — where an outline sits, `width + offset`
    /// outside the border box it belongs to. The reverse of [`Rect::shrink`].
    #[inline]
    pub fn outset(&self, by: f32) -> Rect {
        Rect::from_ltrb(
            self.x - by,
            self.y - by,
            self.right() + by,
            self.bottom() + by,
        )
    }

    /// Largest rectangle contained in both, or `None` when disjoint.
    pub fn intersect(&self, other: &Rect) -> Option<Rect> {
        let l = self.x.max(other.x);
        let t = self.y.max(other.y);
        let r = self.right().min(other.right());
        let b = self.bottom().min(other.bottom());
        if r > l && b > t {
            Some(Rect::from_ltrb(l, t, r, b))
        } else {
            None
        }
    }

    /// Smallest rectangle containing both.
    pub fn union(&self, other: &Rect) -> Rect {
        if self.is_empty() {
            return *other;
        }
        if other.is_empty() {
            return *self;
        }
        Rect::from_ltrb(
            self.x.min(other.x),
            self.y.min(other.y),
            self.right().max(other.right()),
            self.bottom().max(other.bottom()),
        )
    }

    /// Snap to the device pixel grid so 1px rules do not blur.
    #[inline]
    pub fn snap(&self, scale: f32) -> Rect {
        let s = |v: f32| (v * scale).round() / scale;
        Rect::from_ltrb(s(self.x), s(self.y), s(self.right()), s(self.bottom()))
    }
}

impl fmt::Display for Rect {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:.1},{:.1} {:.1}x{:.1}", self.x, self.y, self.w, self.h)
    }
}

/// Four-sided quantities: margins, paddings, borders, radii.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Edges {
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
    pub left: f32,
}

impl Edges {
    pub const ZERO: Edges = Edges {
        top: 0.0,
        right: 0.0,
        bottom: 0.0,
        left: 0.0,
    };

    #[inline]
    pub const fn all(v: f32) -> Self {
        Self {
            top: v,
            right: v,
            bottom: v,
            left: v,
        }
    }

    /// CSS `margin: a` / `a b` / `a b c` / `a b c d` shorthand.
    pub fn from_1_4(vals: &[f32]) -> Self {
        match vals.len() {
            1 => Self::all(vals[0]),
            2 => Self {
                top: vals[0],
                right: vals[1],
                bottom: vals[0],
                left: vals[1],
            },
            3 => Self {
                top: vals[0],
                right: vals[1],
                bottom: vals[2],
                left: vals[1],
            },
            4 => Self {
                top: vals[0],
                right: vals[1],
                bottom: vals[2],
                left: vals[3],
            },
            _ => Self::ZERO,
        }
    }

    #[inline]
    pub const fn horizontal(&self) -> f32 {
        self.left + self.right
    }
    #[inline]
    pub const fn vertical(&self) -> f32 {
        self.top + self.bottom
    }
    /// Per-axis maximum, used when summing border+padding+margin boxes.
    #[inline]
    pub fn add(&self, o: &Edges) -> Edges {
        Edges {
            top: self.top + o.top,
            right: self.right + o.right,
            bottom: self.bottom + o.bottom,
            left: self.left + o.left,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn intersect_and_union() {
        let a = Rect::new(0.0, 0.0, 10.0, 10.0);
        let b = Rect::new(5.0, 5.0, 10.0, 10.0);
        assert_eq!(a.intersect(&b), Some(Rect::new(5.0, 5.0, 5.0, 5.0)));
        assert_eq!(a.union(&b), Rect::new(0.0, 0.0, 15.0, 15.0));
        assert_eq!(a.intersect(&Rect::new(20.0, 20.0, 1.0, 1.0)), None);
    }

    #[test]
    fn edges_shorthand() {
        assert_eq!(Edges::from_1_4(&[1.0, 2.0]).top, 1.0);
        assert_eq!(Edges::from_1_4(&[1.0, 2.0]).left, 2.0);
        assert_eq!(Edges::from_1_4(&[1.0, 2.0, 3.0, 4.0]).bottom, 3.0);
        assert_eq!(Edges::from_1_4(&[4.0]).horizontal(), 8.0);
    }

    #[test]
    fn negative_rect_normalises() {
        let r = Rect::new(10.0, 10.0, -5.0, -5.0).norm();
        assert_eq!(r, Rect::new(5.0, 5.0, 5.0, 5.0));
    }

    #[test]
    fn shrink_and_snap() {
        let pad = Edges {
            top: 4.0,
            right: 8.0,
            bottom: 4.0,
            left: 8.0,
        };
        assert_eq!(
            Rect::new(0.0, 0.0, 100.0, 40.0).shrink(&pad),
            Rect::new(8.0, 4.0, 84.0, 32.0)
        );
        assert_eq!(Rect::new(1.2, 1.2, 3.3, 3.3).snap(2.0).x, 1.0);
    }
}
