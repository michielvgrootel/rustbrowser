//! # frits-css — the styling stage
//!
//! Takes an `frits-html` DOM and a set of stylesheets and produces
//! [`frits_core::style::ComputedStyle`] for every element, which is what
//! [`frits_core::dom::Document::computed`] holds.
//!
//! Three layers, each usable on its own:
//!
//! * [`values`] — the CSS value grammar: lengths with `em`/`%`/`calc()`,
//!   colours, angles, URLs. Values stay *unresolved* here; `1.5em` cannot be
//!   turned into pixels until the element's own font size is known, which is a
//!   cascade-time fact.
//! * [`selector`] — selector parsing, specificity, and the right-to-left matcher.
//! * [`parser`] — stylesheet parsing: rules, declarations, at-rules.
//! * [`properties`] — declaration → `ComputedStyle`, including shorthands and
//!   the CSS-wide keywords.
//! * [`hints`] — the HTML attributes that mean CSS, and the declarations they become.
//! * [`cascade`] — the `StyleEngine`: origin, order, specificity, inheritance,
//!   custom properties, and the UA stylesheet.

pub mod cascade;
pub mod hints;
pub mod parser;
pub mod properties;
pub mod selector;
pub mod values;

pub use cascade::{computed as computed_style, CustomVars, StyleEngine, StyleStats, UA_SHEET};
pub use frits_core::style::{Intrinsic, Length};
pub use parser::{
    media_matches, parse_declarations, supports, AtRule, CssRule, Declaration, Keyframe, MediaCtx,
    Origin, StyleRule, Stylesheet,
};
pub use properties::{
    apply as apply_declaration, copy_known, copy_property, is_inherited, supports_declaration,
    ValueCtx,
};
pub use selector::{
    attr, key_of, matches, Combinator, Compound, Key, MatchCtx, Nth, Pseudo, Selector, Simple,
    Specificity,
};
pub use values::{
    parse_angle, parse_color, parse_length, parse_length_at, parse_url, Calc, LengthRef,
};
