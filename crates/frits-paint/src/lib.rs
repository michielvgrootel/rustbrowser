//! Paint: the layout tree flattened into a display list, and that list turned into
//! pixels.
//!
//! * [`list`] — the producer. Walks the layout tree in CSS paint order and emits
//!   `PaintItem`s into a `DisplayList`: no GPU, no fonts, no state.
//! * [`raster`] — the reference CPU consumer. Walks the list in order and blends
//!   it into an RGBA frame, which makes the ordering testable without a GPU.
//! * [`gpu`] — the accelerated consumer for flat fills, gradients, glyphs and
//!   images, with direct Metal presentation and the same CPU fallback contract.
//!
//! The list is the hand-off the renderer hangs on, so its one promise matters more
//! than anything else in the crate: an item appears after another item *if and only
//! if* it paints over it. A backend can then draw `items` in order without knowing
//! what a box is, and `DisplayList::visible` can cull against the viewport on its
//! own. That ordering is the one `LayoutBox` works out for hit testing —
//! [`frits_core::layout::LayoutBox::paint_key`] for the sequence,
//! [`frits_core::layout::LayoutBox::negative_layer`] for what sinks under a
//! background — which is what keeps the box a click lands on and the box drawn last
//! over that spot the same box.

pub mod gpu;
pub mod list;
pub mod raster;

pub use list::{display_list, display_list_with_glyphs};
pub use raster::{render, render_device, render_scaled, Frame};
