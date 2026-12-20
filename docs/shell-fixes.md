# Shell fixes — tab title, cursor, addresses

Four fixes to a GUI shell, found by driving the running app (headless smoke runs plus
`orb-cdp` DOM inspection against it). **The shell they were found in is not this one.** They
belong to `crates/orb-shell/src/main.rs` (~3.2k lines), a window built on `orb_window` and
`wry` — a crate this repository has never contained. The four are recorded below so the work
can be re-applied wherever that shell lives.

The shell that *does* live here is a different program: `crates/frits-browser/src/main.rs`,
2676 lines of AppKit driving one window and several tabs, with no devtools and no cursor of its own.
None of the four transfers to it:

1. **Tab title** — there is no tab label, and nothing to overwrite. The window title is the
   document's own title and nothing else: `sync_chrome` rewrites it from `page_info()` on every
   paint, and the address lives somewhere else entirely — the subtitle and the address bar.
   `NavEvent::Title` is matched in `pump` and discarded, keeping only `dirty`, because the title
   reaches the window on the next paint instead. A page that names itself nothing reads
   `(no title)` while its address stays on show.
2. **Pointer invisible** — the defect was `orb_window` hiding the OS cursor and never restoring
   it. This shell holds no cursor code at all, so the one-line fix has nothing to attach to.
3. **Link bubble** — the engine half is applied (below); the shell half is not needed. The
   event already carries a resolved address and `pump` stores it unchanged, so there is no
   second resolution left to disagree with a click.
4. **Devtools Resources column** — there is no devtools. `sync_viewport` says so itself: a
   window drag is "the only thing that changes a page's viewport in a browser with no
   devtools".

The engine-side half of item 3 **is** applied and tested here: `Engine::pointer_move` emits a
resolved address, and `cargo test -p frits-engine` is green (146 tests).

Contract the shell can rely on, from `frits_core::engine::NavEvent`:

> `LinkHover(Option<String>)` — the absolute URL of the link under the pointer … when it is
> `Some`, the address bar should show this URL instead of the page URL.

and `frits_engine::input::Hit::href(&self, doc) -> Option<&str>` returns the **raw** `href`
attribute — resolution is the caller's job.

---

## 1. Tab title survives the first paint — `about:blank` showed `(blank)`

`render_page()` ran on every tick and called `tab.set_title(page.title)`; the page's title is
empty unless the document sets one, so ~100 ms after typing an address the label the Activate
arm had just set was replaced by the fallback. Typing `about:blank` and hitting Enter left the
tab saying `(blank)` while the status row said `about:blank`.

Fix: the tab label is set in exactly two places — typing an address, and a document that names
itself — and `render_page` only records the title.

```rust
struct AppState {
    // …
    status: String,
    /// The document `<title>` of the page on screen, kept apart from the tab label so a
    /// navigation that gives the tab a name of its own — a typed address — is not overwritten
    /// the next time the page repaints.
    pending_title: Option<String>,
}
```

`render_page()`, in place of the old `max_inline_title()` + `set_title(&title)` tail (leave the
`set_inline_title_width` / `set_subtitle` / `set_progress` / `set_page_stats` / `set_devtools_*`
lines and `sync_link_bubble()` where they are):

```rust
        view.finish_frame();
        // The document's own name, held until something asks for a label. The tab title is
        // set from here rather than from the page itself so that a tab named by what you
        // typed keeps that name after its first paint.
        self.pending_title = Some(
            self.engine
                .page()
                .title
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" "),
        );
        self.sync_link_bubble();
```

The `NavEvent::Title` arm stops writing the label too (`set_custom_title` renames must survive):

```rust
            NavEvent::Title(new_title) => {
                // The document named itself. The tab shows it only if nothing has claimed the
                // label — a typed address, or a user rename in the context menu.
                if !tab.has_custom_title() {
                    tab.set_title(new_title);
                }
                self.status = new_title.clone();
                self.pending_title =
                    Some(new_title.split_whitespace().collect::<Vec<_>>().join(" "));
            }
```

and `on_tab_action::Activate` stays the only place a load names the tab — keep its
`view.tab_mut().set_title(&shorten_url(&address));` and add the reason:

```rust
                engine.load(address.clone());
                // Typing an address is how you name a tab here. `render_page` will not
                // overwrite it, because the label is set here and nowhere else on load.
                view.tab_mut().set_title(&shorten_url(&address));
```

If `TabView` has no `has_custom_title()`, add a getter for the flag `set_custom_title` already
sets (`inline_tab.rs` keeps `custom_title: bool` alongside `custom_title_override`).

Verified in the running app: tab label `about:blank`, status row `about:blank`, devtools
`Title  (none)`; an ordinary page still shows its `<title>` (the engine still emits
`NavEvent::Title` for it), and `<title>  padded\n   title </title>` still collapses to
`padded title`.


---

## 2. Pointer invisible — one line in `main()`

`orb_window` hides the OS cursor itself (`app.rs`: `set_cursor_visible(false)` on every
`CursorEntered`/`CursorMoved`, plus `Window::set_cursor_visible(false)` on `CursorLeft`) and
nothing ever turns it back on; the shell draws no cursor of its own either. The result was a
fully invisible pointer over the window — no arrow, and no I-beam over `<input>` either, because
the caret shape is a *platform* cursor and the platform cursor was hidden.

`crates/orb-shell/src/main.rs`:

```rust
fn main() {
    init_logging();
    let _guard = log_panics::init();
    orb_window::run(App, Rect2::new((1280., 800.)));
    // orb_window hides the OS cursor on every mouse crossing and on `CursorLeft` and never
    // restores it, while this shell draws no cursor of its own. One call per launch is enough:
    // the platform cursor is what shows the caret shape, so it has to stay visible.
    if let Some(cx) = orb_window::current_app() {
        cx.show_native_cursor(true);
    }
}
```

`show_native_cursor` lives on `AppContext` (`orb_window/src/api/app.rs`) and only needs
`current_app()`, which `run()` makes available before `initialized()`. The shape over content was
already right: `ViewEvent::PointerMoved -> TabView::on_pointer_moved` maps
`CursorShape::Text -> SetCursor(IText)` and `PointingHand -> SetCursor(Pointer)`.

If the pointer still disappears after leaving and re-entering the window, re-assert the call from
the view's resized/first-draw handler, or patch `orb_window`'s crossing handler to re-apply the
app's preference instead of forcing `false`.

Verified against the running app through `wry`'s own trace, which names the widget and the shape
being applied: `run_on_main_thread [id=WebViewId(1)] … SetCursor(PointingHand)` over a link and
`SetCursor(IText)` inside a form field, with `hide`/`show` never firing.

---

## 3. Link bubble showed the raw attribute: `two.html` instead of the address

**Engine half — applied here, in `crates/frits-engine/src/engine.rs`, `pointer_move`.** It used to
forward whatever `href` the attribute held, so the bubble read `two.html` while the click that
followed went to `file:///…/two.html`.

```rust
    fn pointer_move(&mut self, x: f32, y: f32) -> InputOutcome {
        let hit = self.hit(x, y);
        // What goes into the status bubble is an address, not an attribute. `two.html` on its
        // own tells a reader nothing about where they are about to land, and
        // [`NavEvent::LinkHover`] promises the resolved one — the same resolution a click uses,
        // so the bubble and the navigation cannot disagree.
        let link = hit
            .as_ref()
            .and_then(|h| h.href(&self.page.doc))
            .and_then(|raw| self.resolve(raw))
            .map(|url| url.serialize());
        if link != self.hover_link {
            self.hover_link = link;
            let href = self.hover_link.clone();
            self.emit(NavEvent::LinkHover(href));
        }
```

Locked by `cargo test -p frits-engine`: `a_click_on_a_link_moves_the_tab_and_says_where` asserts the
bubble equals `address(dir, "two.html")`, and `a_link_that_wants_another_tab_asks_for_one` asserts
bubble, `OpenTab` request and click outcome all agree on `two.html#blank`. Unresolvable hrefs still
yield `None`, so a bare `<a id=x>` does not flash the whole page address.

**Shell half — not applied; needs the shell crate.** Resolve once more against the live page so the
bubble cannot disagree with what a click would do, and so `about:blank` gives an empty bubble rather
than a joined nonsense address:

```rust
            NavEvent::LinkHover(href) => {
                if let Some(raw) = href {
                    // The engine resolved this against the page it was looking at. Joining again
                    // is a no-op for an absolute address and keeps the bubble honest if the event
                    // raced a navigation.
                    let base = self.engine.page().url.clone();
                    let address = frits_net::url::parse(raw)
                        .ok()
                        .map(|link| base.join(link).serialize());
                    tab.set_link(address.as_deref());
                } else {
                    tab.set_link(None);
                }
            }
```

`sync_link_bubble()` — which runs after every navigation and every tick — should read
`self.engine.page().link_at()` and clear the bubble when the page changed under a still pointer.

---

## 4. Devtools Resources column said `link` for every subresource

`subresource_rows()` built its rows from the element name that made the request — `<img>`,
`<link>` — instead of the address, so the table read `images: 2/2` next to rows labelled `link`.

```rust
/// The subresource table: the URL each request was made for, and where it got to. The element
/// that asked says nothing a reader wants — `link` does not say which stylesheet, `img` not
/// which picture — so the address is the row.
fn subresource_rows(engine: &Engine) -> Vec<(String, String)> {
    engine
        .page()
        .requests
        .iter()
        .map(|r| (r.url.clone(), r.status_label().to_string()))
        .collect()
}
```

Display the first field through the address shortener the tab label already uses:

```rust
    for (request, label) in subresource_rows(engine) {
        // An address that will not fit the column loses its middle, so the host and the file
        // name both stay readable.
        let address = shorten_url(&request);
        rows.push(/* the row format this file already uses, with `address` as the first field */);
    }
```

`shorten_url(url: &str) -> String` drops the scheme and a leading `www.` (so `https://example.com`
reads `example.com`), then middle-elides anything still too long. Two things to watch when
re-applying:

* take the column widths from the row formatter as it stands — the table is one `format!` whose
  field widths line the status, size and timing columns up, so only the *source* of the first
  field changes;
* the over-long fallback must return the elided form. The old branch returned the unshortened
  remainder verbatim, which overflowed the column on a long path.

Verified against the running app on `examples/tabs/index.html`: the 32 request rows read
`…/examples/tabs/index.html`, `…/examples/tabs/panels.css`, `orb.css`, `orb.js`, `…/cat.jpg`
instead of `link` / `img`, and the header's `subresources  29/32` matches the three `pending`
rows — which are real: `curl` against the same address answers `404` for `crisp-emoji.png` and
`missing-bookmark-icon.png`.

---

## Re-verifying all four

These commands drive `orb-shell`, not the binary in this workspace — the switches below belong
to that shell and none of them exist here.

The headless switch in the shell's `on_tick` (`ORB_SMOKE_TICKS` ticks, then
`cx.app_control().exit(0)`, with `ORB_SMOKE_URL` loading a page first) makes the whole thing
scriptable:

```sh
cargo build
ORB_SMOKE_URL="file://$PWD/examples/tabs/index.html" ORB_SMOKE_TICKS=40 \
  ORB_WINDOW_HEADLESS=1 ORB_LOG=trace ./target/debug/orb >/tmp/orb.log 2>&1 &
```

Then, against the DevTools listener it prints (`ws://127.0.0.1:<port>/devtools/page/<n>`), with
`npx -y orb-cdp@0.10`:

* `evaluate "document.querySelectorAll('.tab-label')[0].textContent"` → the tab label. Fix 1: an
  `about:blank` tab reads `about:blank`, not `(blank)`.
* `evaluate "document.querySelectorAll('.status-link')[0].textContent"` → the link bubble. Fix 3:
  hovering a link reads the absolute address, not `two.html`.
* `evaluate "document.querySelectorAll('.devtools-row')[N].textContent"` → devtools rows. Fix 4:
  an address, not `link`.
* `backendNodeId` of the content view + `dispatchMouseEvent mouseMoved/mousePressed` at the link's
  centre, and `mouseMoved` with no buttons over the form input to check `cursor` values.
* `search "SetCursor"` over `/tmp/orb.log` for the `wry` trace — `SetCursor(IText)` /
  `SetCursor(PointingHand)` reaching the window is how fix 2 was confirmed.

Engine side, unchanged by any of this: `cargo test -p frits-engine` and
`cargo test --workspace`.

