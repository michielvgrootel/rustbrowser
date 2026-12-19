//! Layout: styled DOM to a layout tree.
//!
//! Three layers, in the order the code uses them:
//!
//! * `text` — `cosmic-text` font handling and text measurement. One
//!   [`TextMeasurer`] is built per engine and reused; loading fonts is far too
//!   expensive to do per pass.
//! * `glyphs` — the glyph atlas: the same shaping, rasterised once per glyph, and
//!   the quads a display list paints text from. It belongs to the measurer, which
//!   is the one place in the engine allowed to talk to a font.
//! * `tree` — box-tree construction: which boxes the DOM and its styles
//!   generate, including anonymous boxes.
//! * `flow` — the CSS formatting model: block stacking, inline line breaking,
//!   floats and positioning.
//! * `taffy` — flex and grid containers, delegated to the taffy engine.
//! * `subgrid` — §Grid §9's adoption of the parent grid's tracks, answered in
//!   the flow walk where the parent is in scope.
//!
//! The engine above (`frits-engine`'s `LayoutEngine`) owns the whole pipeline.
//! Layout is pure: a styled document goes in, an
//! [`frits_core::layout::LayoutTree`] comes out, and nothing is cached across
//! passes except the text measurer's font and width caches.

mod flow;
mod glyphs;
mod hyphen;
mod linebreak;
mod subgrid;
mod taffy;
mod text;
mod tree;

pub use flow::{layout_flow, layout_flow_with_images, FlowStats, Images};
pub use glyphs::{Glyphs, Rule};
pub use text::{FragMetrics, TextMeasurer};
pub use tree::{control_of, control_text, BoxTree, Control, FlowNode};
