//! Layout: styled DOM to a layout tree.
//!
//! Three layers, in the order the code uses them:
//!
//! * `text` — `cosmic-text` font handling and text measurement. One
//!   [`TextMeasurer`] is built per engine and reused; loading fonts is far too
//!   expensive to do per pass.
//! * `tree` — box-tree construction: which boxes the DOM and its styles
//!   generate, including anonymous boxes.
//! * `flow` — the CSS formatting model: block stacking, inline line breaking,
//!   floats and positioning.
//! * `taffy` — flex and grid containers, delegated to the taffy engine.
//!
//! The engine above (`orb-engine`'s `LayoutEngine`) owns the whole pipeline.
//! Layout is pure: a styled document goes in, an
//! [`orb_core::layout::LayoutTree`] comes out, and nothing is cached across
//! passes except the text measurer's font and width caches.

mod flow;
mod text;
mod tree;

pub use flow::{layout_flow, FlowStats};
pub use text::{FragMetrics, TextMeasurer};
pub use tree::{BoxTree, FlowNode};

