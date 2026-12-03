//! The HTML5 parser: bytes in, `Document` out.
//!
//! The stages mirror the spec so each can be tested on its own: [`stream`]
//! picks the encoding, [`tokenizer`] cuts the text into tokens, [`tree`] builds
//! the DOM (implied tags, mis-nested markup, the adoption agency) and
//! [`serialize`] writes it back out — which is also what `innerHTML`,
//! `view-source` and the devtools inspector need.

pub mod entities;
pub mod serialize;
pub mod stream;
pub mod tokenizer;
pub mod tree;

pub use serialize::{serialize, serialize_fragment};
pub use stream::{decode_html, Charset, HtmlStream};
pub use tokenizer::{Attribute, Doctype, RawTag, Token, Tokenizer};
pub use tree::{parse, parse_with, ParseError, ParseOptions, ParseResult, Parser};

