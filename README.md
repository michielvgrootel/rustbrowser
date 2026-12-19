# Orb

A browser engine written from scratch in Rust, one crate per stage of the pipeline.

Orb is not a wrapper around WebKit, Gecko or Blink. Every stage — networking, HTML parsing,
the CSS cascade, scripting, layout, text shaping and rasterisation — is implemented here and
can be driven on its own. The result renders real pages to a real window on macOS, and is
honest about the parts of the web it does not do yet.

## Status

The engine renders real pages today. `orb-cli caps` reports **13 of 23** capabilities:

| Works | Not yet |
| --- | --- |
| HTML5 parser, CSS cascade | GPU raster |
| Flexbox, Grid | Video, MSE, EME / DRM |
| Text shaping, Images | WebGL, WebGPU, WebAudio |
| JavaScript, DOM events | WASM |
| Forms, Cookies, HTTP cache | Service workers |
| Compressed HTTP, DevTools | Accessibility |

`orb-cli caps` prints the full detail, including what a script *can* and *cannot* reach —
which is worth reading before drawing conclusions from a blank page.

## Layout

The stages each know their own job and nothing else. No stage depends on another stage's
internals, only on the types in `orb-core`.

| Crate | What it does |
| --- | --- |
| `orb-core` | Shared vocabulary: the types every stage speaks, plus `EngineBackend` |
| `orb-net` | URL handling, HTTP fetching, caching, cookies |
| `orb-html` | The HTML5 parser: bytes in, `Document` out |
| `orb-css` | Stylesheets plus DOM to computed style |
| `orb-js` | A Boa realm the engine answers for |
| `orb-layout` | Styled DOM to a layout tree, via Taffy and `cosmic-text` |
| `orb-paint` | Layout tree flattened to a display list, then to pixels |
| `orb-engine` | The pipeline, wired: owns the page, decides what is dirty |
| `orb-gates` | The consent gates that stand between, and the way past them |
| `orb-chrome` | One window, one tab — the native macOS shell (binary: `orb`) |
| `orb-cli` | Drives one tab headlessly and reports what it saw |
| `orb-webkit` | A stub, reserved for a future backend |

## Building

Requires Rust **1.91** or newer, on macOS.

```sh
cargo build --workspace
cargo test --workspace
```

The `orb-chrome` window and parts of `orb-cli` link AppKit through `objc2`, so a Linux or
Windows build is not supported.

## Using it

Open a page in a window:

```sh
cargo run -p orb-chrome -- https://example.com
```

Or drive one headlessly and print what happened:

```sh
cargo run -p orb-cli -- load  https://example.com   # events, timings, counters
cargo run -p orb-cli -- text  https://example.com   # the document as text
cargo run -p orb-cli -- links https://example.com   # every link and where it goes
cargo run -p orb-cli -- render https://example.com -o page.png
```

`render` paints one frame once the page has come to rest and writes it as a PNG — the same
frame the window would show. Run `--help` on either binary for the full option set, including
viewport size, scale, zoom and `--stop-at-gates` for seeing a consent gate rather than
stepping past it.

## License

Licensed under the MIT License. See [LICENSE](LICENSE).