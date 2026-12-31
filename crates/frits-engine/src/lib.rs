//! `frits-engine` — the pipeline, wired.
//!
//! Every crate before this one is a stage: [`frits_net`] gets bytes, [`frits_html`]
//! gets a tree, [`frits_css`] gets styles, [`frits_layout`] gets boxes, [`frits_paint`]
//! gets pixels. Each can be, and is, tested on its own. None of them knows the
//! others exist. This crate is the part that knows: it owns the page, decides
//! what to fetch and when, decides what is dirty and what that dirt costs, and
//! answers for all of it through [`frits_core::engine::EngineBackend`] — the one
//! contract the shell is allowed to see.
//!
//! # The pipeline
//!
//! ```text
//!   navigate(url)
//!        |  frits_net::Client::fetch           async; generation-checked on return
//!        v
//!   bytes -> decode_html -> frits_html::parse -> Document
//!                                  |
//!                 extract: title, <base>, sheets, images, tab stops
//!        |  every sheet the page names is fetched the same way, and each
//!        |  arrival re-runs the tail below -- CSS arriving late is normal
//!        v
//!   StyleEngine::cascade -> StyleMap -> layout_flow -> BoxTree
//!                                                       |
//!                                     display_list <----+
//!                                        |
//!                                     raster -> Frame -> Event::Painted
//! ```
//!
//! # What a page costs to keep
//!
//! Two decisions carry most of the design. Nothing **blocks**: a navigation
//! resolves on a task the pump drains, so a slow server is a spinner and not a
//! frozen window. And nothing is redone: a stylesheet that arrives late restyles
//! instead of refetching, an image that arrives late repaints from the generation
//! it belongs to, and dirt is classified by what it actually costs -- a link
//! turning `:hover` repaints, it does not relayout, and a scroll offset does
//! neither.
//!
//! # Modules
//!
//! [`engine`] holds the state and the pipeline; [`input`] is the hit test and the
//! focus order, which are DOM questions the shell asks an engine; [`form`] is which
//! form a control belongs to and what sending it writes into an address;
//! [`resource`] is the subresource store and the image budget; [`style`] is the
//! computed-style cache and the `dom -> box tree` mapping layout eats; [`history`]
//! and [`timers`] are the two lists a browser tab is obliged to carry.

pub mod engine;
pub mod extract;
pub mod form;
mod gpu_worker;
pub mod history;
pub mod input;
pub mod resource;
pub mod style;
mod svg;
pub mod timers;
mod websocket;

pub use engine::{Engine, LoadState, Page};
pub use extract::{extract, Extracted, SheetLink};
pub use history::{Entry, History};
pub use input::{box_of, hit_test, FocusDirection, Hit};
pub use resource::{decode_image, Resources, DEFAULT_IMAGE_BUDGET};
pub use style::{SheetRef, StyleCache};
pub use timers::{Task, Timers};
