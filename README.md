# Frits

A browser engine written from scratch in Rust, one crate per stage of the pipeline.

Frits is not a wrapper around WebKit, Gecko or Blink. Every stage — networking, HTML parsing,
the CSS cascade, scripting, layout, text shaping and rasterisation — is implemented here and
can be driven on its own. The result renders real pages to a real window on macOS, and is
honest about the parts of the web it does not do yet.

## Status

The engine renders real pages today. `frits-cli caps` reports **13 of 23** capabilities:

| Works | Not yet |
| --- | --- |
| HTML5 parser, CSS cascade | GPU raster |
| Flexbox, Grid | Video, MSE, EME / DRM |
| Text shaping, Images | WebGL, WebGPU, WebAudio |
| JavaScript, DOM writes, DOM events | WASM |
| Forms, Cookies, HTTP cache | Service workers |
| Compressed HTTP, DevTools | Accessibility |

A page can build its own document: `createElement`, `appendChild` and the rest of the tree, plus
`textContent`, `setAttribute`, `classList` and `innerHTML` fragment writes. Custom elements can
upgrade matching tags and run their connection and attribute callbacks. A page built out of nothing
by a script lays out and paints exactly as though it had been written into the page.

`frits-cli caps` prints the full detail, including what a script *can* and *cannot* reach —
which is worth reading before drawing conclusions from a blank page.

## Layout

The stages each know their own job and nothing else. No stage depends on another stage's
internals, only on the types in `frits-core`.

| Crate | What it does |
| --- | --- |
| `frits-core` | Shared vocabulary: the types every stage speaks, plus `EngineBackend` |
| `frits-net` | URL handling, HTTP fetching, caching, cookies |
| `frits-html` | The HTML5 parser: bytes in, `Document` out |
| `frits-css` | Stylesheets plus DOM to computed style |
| `frits-js` | A Boa realm the engine answers for |
| `frits-layout` | Styled DOM to a layout tree, via Taffy and `cosmic-text` |
| `frits-paint` | Layout tree flattened to a display list, then to pixels |
| `frits-engine` | The pipeline, wired: owns the page, decides what is dirty |
| `frits-gates` | The consent gates that stand between, and the way past them |
| `frits-browser` | One window, one tab — the native macOS shell (binary: `frits`) |
| `frits-cli` | Drives one tab headlessly and reports what it saw |
| `frits-webkit` | A stub, reserved for a future backend |

## Building

Requires Rust **1.91** or newer, on macOS.

```sh
cargo build --workspace
cargo test --workspace
```

The `frits-browser` window and parts of `frits-cli` link AppKit through `objc2`, so a Linux or
Windows build is not supported.

## Using it

Open a page in a window:

```sh
cargo run -p frits-browser -- https://example.com
```

Or drive one headlessly and print what happened:

```sh
cargo run -p frits-cli -- load  https://example.com   # events, timings, counters
cargo run -p frits-cli -- text  https://example.com   # the document as text
cargo run -p frits-cli -- links https://example.com   # every link and where it goes
cargo run -p frits-cli -- render https://example.com -o page.png
```

`render` paints one frame once the page has come to rest and writes it as a PNG — the same
frame the window would show. Run `--help` on either binary for the full option set, including
viewport size, scale, zoom and `--stop-at-gates` for seeing a consent gate rather than
stepping past it.

## License

Licensed under the MIT License. See [LICENSE](LICENSE).