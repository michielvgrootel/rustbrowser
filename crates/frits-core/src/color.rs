//! sRGBA colour, 8 bits per channel. Parsing lives in `frits-css`; this crate
//! only needs storage plus the conversions the rasteriser and GPU want.

use std::fmt;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

macro_rules! rgb {
    ($r:expr, $g:expr, $b:expr) => {
        Color {
            r: $r,
            g: $g,
            b: $b,
            a: 255,
        }
    };
}

impl Color {
    pub const TRANSPARENT: Color = Color {
        r: 0,
        g: 0,
        b: 0,
        a: 0,
    };
    pub const BLACK: Color = rgb!(0, 0, 0);
    pub const WHITE: Color = rgb!(255, 255, 255);
    pub const LINK: Color = rgb!(0, 0, 238);
    pub const VISITED: Color = rgb!(85, 26, 139);

    #[inline]
    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }
    #[inline]
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }
    #[inline]
    pub const fn is_transparent(&self) -> bool {
        self.a == 0
    }
    #[inline]
    pub const fn to_argb(&self) -> u32 {
        ((self.a as u32) << 24) | ((self.r as u32) << 16) | ((self.g as u32) << 8) | self.b as u32
    }

    pub fn with_alpha(&self, a: f32) -> Color {
        Color::rgba(self.r, self.g, self.b, (a.clamp(0.0, 1.0) * 255.0) as u8)
    }

    /// Non-premultiplied floats in 0..1.
    #[inline]
    pub fn to_f32(&self) -> [f32; 4] {
        [
            self.r as f32 / 255.0,
            self.g as f32 / 255.0,
            self.b as f32 / 255.0,
            self.a as f32 / 255.0,
        ]
    }

    /// Premultiplied floats — what the rasteriser blends against.
    #[inline]
    pub fn to_premul_f32(&self) -> [f32; 4] {
        let a = self.a as f32 / 255.0;
        [
            self.r as f32 / 255.0 * a,
            self.g as f32 / 255.0 * a,
            self.b as f32 / 255.0 * a,
            a,
        ]
    }

    /// Apply an ancestor's opacity while flattening a stacking context.
    pub fn multiply_alpha(&self, alpha: f32) -> Color {
        Color::rgba(
            self.r,
            self.g,
            self.b,
            ((self.a as f32 / 255.0) * alpha.clamp(0.0, 1.0) * 255.0) as u8,
        )
    }

    /// Source-over blend of `self` on top of `dst`.
    pub fn blend_over(&self, dst: &Color) -> Color {
        let sa = self.a as f32 / 255.0;
        let da = dst.a as f32 / 255.0;
        let oa = sa + da * (1.0 - sa);
        if oa <= 0.0 {
            return Color::TRANSPARENT;
        }
        let ch = |s: u8, d: u8| (sa * s as f32 + da * d as f32 * (1.0 - sa)) / oa;
        Color::rgba(
            ch(self.r, dst.r) as u8,
            ch(self.g, dst.g) as u8,
            ch(self.b, dst.b) as u8,
            (oa * 255.0) as u8,
        )
    }
}

impl fmt::Debug for Color {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.a == 255 {
            write!(f, "#{:02X}{:02X}{:02X}", self.r, self.g, self.b)
        } else {
            write!(
                f,
                "rgba({},{},{},{:.2})",
                self.r,
                self.g,
                self.b,
                self.a as f32 / 255.0
            )
        }
    }
}

impl fmt::Display for Color {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self, f)
    }
}

/// The CSS named colours used by `<color>` parsing in `frits-css`. Callers pass
/// an already-lowercased keyword.
pub const NAMED: &[(&str, Color)] = &[
    ("black", rgb!(0, 0, 0)),
    ("silver", rgb!(192, 192, 192)),
    ("gray", rgb!(128, 128, 128)),
    ("grey", rgb!(128, 128, 128)),
    ("white", rgb!(255, 255, 255)),
    ("maroon", rgb!(128, 0, 0)),
    ("red", rgb!(255, 0, 0)),
    ("purple", rgb!(128, 0, 128)),
    ("fuchsia", rgb!(255, 0, 255)),
    ("magenta", rgb!(255, 0, 255)),
    ("green", rgb!(0, 128, 0)),
    ("lime", rgb!(0, 255, 0)),
    ("olive", rgb!(128, 128, 0)),
    ("yellow", rgb!(255, 255, 0)),
    ("navy", rgb!(0, 0, 128)),
    ("blue", rgb!(0, 0, 255)),
    ("teal", rgb!(0, 128, 128)),
    ("aqua", rgb!(0, 255, 255)),
    ("cyan", rgb!(0, 255, 255)),
    ("orange", rgb!(255, 165, 0)),
    ("orangered", rgb!(255, 69, 0)),
    ("darkorange", rgb!(255, 140, 0)),
    ("gold", rgb!(255, 215, 0)),
    ("indianred", rgb!(205, 92, 92)),
    ("chocolate", rgb!(210, 105, 30)),
    ("crimson", rgb!(220, 20, 60)),
    ("tomato", rgb!(255, 99, 71)),
    ("coral", rgb!(255, 127, 80)),
    ("salmon", rgb!(250, 128, 114)),
    ("khaki", rgb!(240, 230, 140)),
    ("darkkhaki", rgb!(189, 183, 107)),
    ("beige", rgb!(245, 245, 220)),
    ("ivory", rgb!(255, 255, 240)),
    ("seashell", rgb!(255, 245, 238)),
    ("snow", rgb!(255, 250, 250)),
    ("tan", rgb!(210, 180, 140)),
    ("wheat", rgb!(245, 222, 179)),
    ("violet", rgb!(238, 130, 238)),
    ("plum", rgb!(221, 160, 221)),
    ("orchid", rgb!(218, 112, 214)),
    ("pink", rgb!(255, 192, 203)),
    ("hotpink", rgb!(255, 105, 180)),
    ("lavender", rgb!(230, 230, 250)),
    ("skyblue", rgb!(135, 206, 235)),
    ("deepskyblue", rgb!(0, 191, 255)),
    ("dodgerblue", rgb!(30, 144, 255)),
    ("royalblue", rgb!(65, 105, 225)),
    ("steelblue", rgb!(70, 130, 180)),
    ("cornflowerblue", rgb!(100, 149, 237)),
    ("lightblue", rgb!(173, 216, 230)),
    ("powderblue", rgb!(176, 224, 230)),
    ("mediumblue", rgb!(0, 0, 205)),
    ("darkblue", rgb!(0, 0, 139)),
    ("midnightblue", rgb!(25, 25, 112)),
    ("darkcyan", rgb!(0, 139, 139)),
    ("forestgreen", rgb!(34, 139, 34)),
    ("darkgreen", rgb!(0, 100, 0)),
    ("seagreen", rgb!(46, 139, 87)),
    ("limegreen", rgb!(50, 205, 50)),
    ("lawngreen", rgb!(124, 252, 0)),
    ("brown", rgb!(165, 42, 42)),
    ("firebrick", rgb!(178, 34, 34)),
    ("darkred", rgb!(139, 0, 0)),
    ("darkgray", rgb!(169, 169, 169)),
    ("darkgrey", rgb!(169, 169, 169)),
    ("dimgray", rgb!(105, 105, 105)),
    ("dimgrey", rgb!(105, 105, 105)),
    ("slategray", rgb!(112, 128, 144)),
    ("lightslategray", rgb!(119, 136, 153)),
    ("gainsboro", rgb!(220, 220, 220)),
    ("lightgray", rgb!(211, 211, 211)),
    ("lightgrey", rgb!(211, 211, 211)),
    ("whitesmoke", rgb!(245, 245, 245)),
    ("aliceblue", rgb!(240, 248, 255)),
    ("azure", rgb!(240, 255, 255)),
    ("honeydew", rgb!(240, 255, 240)),
    ("mintcream", rgb!(245, 255, 250)),
    ("ghostwhite", rgb!(248, 248, 255)),
    ("rebeccapurple", rgb!(102, 51, 153)),
    ("transparent", Color::TRANSPARENT),
];

/// Look up a CSS named colour (expects lowercase).
pub fn from_name(lower: &str) -> Option<Color> {
    NAMED.iter().find(|(n, _)| *n == lower).map(|(_, c)| *c)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn premultiply() {
        let p = Color::rgba(255, 0, 0, 128).to_premul_f32();
        assert!((p[0] - 0.502).abs() < 0.01);
        assert_eq!(p[1], 0.0);
    }

    #[test]
    fn named_lookup_and_blend() {
        assert_eq!(from_name("red"), Some(Color::rgb(255, 0, 0)));
        assert_eq!(from_name("nope"), None);
        let over = Color::rgba(0, 0, 0, 128).blend_over(&Color::WHITE);
        assert!(over.r < 200 && over.r > 100);
        assert_eq!(Color::TRANSPARENT.to_argb(), 0);
    }
}
